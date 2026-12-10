//! launchd service registry, in-process only.
//!
//! Real launchd owns the service directory for the whole system
//! and starts services on demand. There is no launchd here, so
//! this is a registry of service records: register a service,
//! look it up by name, remove it. Nothing is started; the record
//! is what a guest would hand to launchd, and the lookup is what
//! a guest would ask launchd for.

use crate::DarwinError;
use std::collections::HashMap;

/// One launchd service record, as it would appear in a launchd
/// plist: the label, the program arguments, and the two flags
/// guests most often set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchdService {
    pub name: String,
    pub label: String,
    pub program_arguments: Vec<String>,
    pub on_demand: bool,
    pub keep_alive: bool,
}

impl LaunchdService {
    pub fn new(name: impl Into<String>, program: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            label: name.clone(),
            name,
            program_arguments: vec![program.into()],
            on_demand: false,
            keep_alive: false,
        }
    }
}

/// One job-state report delivered to a job monitor, through
/// the send-once right the monitor armed for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobReport {
    pub job: String,
    /// Opaque job-state code (1 = running, as launchd's own
    /// job replies carry).
    pub state: u32,
    /// The send-once right the report was delivered through;
    /// spent by the delivery.
    pub via_send_once: u32,
}

/// A job monitor subscription: one-shot. Each report spends
/// the armed send-once right; the monitor must re-arm with a
/// fresh right (launchd routine 1002) before the next report
/// can reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JobMonitor {
    monitor_port: u32,
    armed_send_once: Option<u32>,
}

#[derive(Debug, Default)]
pub struct LaunchdRegistry {
    services: HashMap<String, LaunchdService>,
    /// Successful lookups, in order; a guest asks launchd for a
    /// service by name and gets its record back.
    pub lookup_log: Vec<String>,
    /// Job monitors by job (service) name.
    monitors: HashMap<String, JobMonitor>,
    /// Job-state reports delivered, in order.
    pub job_reports: Vec<JobReport>,
}

impl LaunchdRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, service: LaunchdService) -> Result<(), DarwinError> {
        if self.services.contains_key(&service.name) {
            return Err(DarwinError::ServiceAlreadyRegistered(service.name));
        }
        self.services.insert(service.name.clone(), service);
        Ok(())
    }

    pub fn lookup(&mut self, name: &str) -> Result<&LaunchdService, DarwinError> {
        let service = self
            .services
            .get(name)
            .ok_or_else(|| DarwinError::UnknownService(name.to_string()))?;
        self.lookup_log.push(name.to_string());
        Ok(service)
    }

    pub fn remove(&mut self, name: &str) -> Result<LaunchdService, DarwinError> {
        self.services
            .remove(name)
            .ok_or_else(|| DarwinError::UnknownService(name.to_string()))
    }

    pub fn service_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.services.keys().map(|s| s.as_str()).collect();
        names.sort_unstable();
        names
    }

    pub fn service_count(&self) -> usize {
        self.services.len()
    }

    /// Subscribe a monitor to a job (launchd routine 1001
    /// shape): the monitor hands over its port and a send-once
    /// right for the first job-state report. The job must be a
    /// registered service; one monitor per job.
    pub fn subscribe_job_monitor(
        &mut self,
        job: &str,
        monitor_port: u32,
        send_once: u32,
    ) -> Result<(), DarwinError> {
        if !self.services.contains_key(job) {
            return Err(DarwinError::UnknownService(job.to_string()));
        }
        if self.monitors.contains_key(job) {
            return Err(DarwinError::InvalidArgument {
                call: "launchd job monitor already subscribed",
                value: monitor_port as u64,
            });
        }
        self.monitors.insert(
            job.to_string(),
            JobMonitor {
                monitor_port,
                armed_send_once: Some(send_once),
            },
        );
        Ok(())
    }

    /// Re-arm a job monitor (launchd routine 1002): after each
    /// report, the monitor asks to be told once more, handing
    /// over a fresh send-once right. launchd answers by
    /// nothing except keeping the right for the next report —
    /// an unanswered re-arm breaks the monitor's connection
    /// from the first job that ends. Re-arming a job with no
    /// subscription is refused.
    pub fn rearm_job_monitor(
        &mut self,
        job: &str,
        monitor_port: u32,
        send_once: u32,
    ) -> Result<(), DarwinError> {
        let monitor = self
            .monitors
            .get_mut(job)
            .ok_or(DarwinError::InvalidArgument {
                call: "launchd job monitor rearm without subscription",
                value: monitor_port as u64,
            })?;
        monitor.monitor_port = monitor_port;
        monitor.armed_send_once = Some(send_once);
        Ok(())
    }

    /// Report a job-state change to its monitor. Delivers only
    /// when a send-once right is armed, and spends it: a second
    /// state change before re-arm reaches nobody. Returns
    /// whether a report was delivered. Jobs with no monitor
    /// are a quiet no-op, as launchd has nobody to tell.
    pub fn report_job_state(&mut self, job: &str, state: u32) -> bool {
        let Some(monitor) = self.monitors.get_mut(job) else {
            return false;
        };
        let Some(via) = monitor.armed_send_once.take() else {
            return false;
        };
        self.job_reports.push(JobReport {
            job: job.to_string(),
            state,
            via_send_once: via,
        });
        true
    }

    /// Whether a job's monitor currently holds an armed
    /// send-once right.
    pub fn job_monitor_armed(&self, job: &str) -> bool {
        self.monitors
            .get(job)
            .is_some_and(|m| m.armed_send_once.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launchd_register_lookup_remove_round_trip() {
        let mut registry = LaunchdRegistry::new();
        let mut service = LaunchdService::new("com.spyboy.helper", "/usr/libexec/helper");
        service.on_demand = true;
        service.keep_alive = true;
        registry.register(service).unwrap();
        assert_eq!(registry.service_count(), 1);
        let found = registry.lookup("com.spyboy.helper").unwrap();
        assert_eq!(found.label, "com.spyboy.helper");
        assert_eq!(found.program_arguments, vec!["/usr/libexec/helper"]);
        assert!(found.on_demand);
        assert!(found.keep_alive);
        assert_eq!(registry.lookup_log, vec!["com.spyboy.helper"]);
        let removed = registry.remove("com.spyboy.helper").unwrap();
        assert_eq!(removed.name, "com.spyboy.helper");
        assert_eq!(registry.service_count(), 0);
    }

    #[test]
    fn launchd_unknown_service_and_double_register() {
        let mut registry = LaunchdRegistry::new();
        assert!(matches!(
            registry.lookup("com.spyboy.missing"),
            Err(DarwinError::UnknownService(_))
        ));
        assert!(matches!(
            registry.remove("com.spyboy.missing"),
            Err(DarwinError::UnknownService(_))
        ));
        registry
            .register(LaunchdService::new("com.spyboy.once", "/bin/once"))
            .unwrap();
        assert!(matches!(
            registry.register(LaunchdService::new("com.spyboy.once", "/bin/once")),
            Err(DarwinError::ServiceAlreadyRegistered(_))
        ));
    }

    #[test]
    fn probe_job_monitor_rearm_cycle() {
        // Probe gate (verify/mach-portset-rotation): monitor
        // subscriptions are one-shot. A report spends the
        // armed send-once right; the next state change reaches
        // nobody until the monitor re-arms (routine 1002), and
        // the re-armed right carries the next report.
        let mut registry = LaunchdRegistry::new();
        registry
            .register(LaunchdService::new("com.spyboy.job", "/bin/job"))
            .unwrap();
        // Unknown job and unsubscribed re-arm are refused.
        assert!(matches!(
            registry.subscribe_job_monitor("com.spyboy.missing", 10, 11),
            Err(DarwinError::UnknownService(_))
        ));
        assert!(matches!(
            registry.rearm_job_monitor("com.spyboy.job", 10, 11),
            Err(DarwinError::InvalidArgument { .. })
        ));
        registry
            .subscribe_job_monitor("com.spyboy.job", 10, 11)
            .unwrap();
        assert!(registry.job_monitor_armed("com.spyboy.job"));
        // Double subscribe is refused.
        assert!(registry
            .subscribe_job_monitor("com.spyboy.job", 10, 12)
            .is_err());
        // First report delivered through right 11, spent.
        assert!(registry.report_job_state("com.spyboy.job", 1));
        assert_eq!(registry.job_reports.len(), 1);
        assert_eq!(registry.job_reports[0].via_send_once, 11);
        assert!(!registry.job_monitor_armed("com.spyboy.job"));
        // Second state change without re-arm reaches nobody.
        assert!(!registry.report_job_state("com.spyboy.job", 0));
        assert_eq!(registry.job_reports.len(), 1);
        // Re-arm with a fresh right; next report uses it.
        registry.rearm_job_monitor("com.spyboy.job", 10, 13).unwrap();
        assert!(registry.job_monitor_armed("com.spyboy.job"));
        assert!(registry.report_job_state("com.spyboy.job", 0));
        assert_eq!(registry.job_reports.len(), 2);
        assert_eq!(registry.job_reports[1].via_send_once, 13);
        assert_eq!(registry.job_reports[1].state, 0);
        // A job with no monitor reports quietly.
        assert!(!registry.report_job_state("com.spyboy.other", 1));
    }

    #[test]
    fn launchd_service_names_are_sorted() {
        let mut registry = LaunchdRegistry::new();
        registry
            .register(LaunchdService::new("com.spyboy.zed", "/bin/zed"))
            .unwrap();
        registry
            .register(LaunchdService::new("com.spyboy.alpha", "/bin/alpha"))
            .unwrap();
        assert_eq!(
            registry.service_names(),
            vec!["com.spyboy.alpha", "com.spyboy.zed"]
        );
    }
}
