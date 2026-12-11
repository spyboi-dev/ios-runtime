//! launchd service registry, in-process only.
//!
//! Real launchd owns the service directory for the whole system
//! and starts services on demand. There is no launchd here, so
//! this is a registry of service records: register a service,
//! look it up by name, remove it. Nothing is started; the record
//! is what a guest would hand to launchd, and the lookup is what
//! a guest would ask launchd for.
//!
//! Extension jobs carry named endpoints (their MachServices,
//! plus one entry per event stream the target asked for). A
//! job-attributes answer lists every endpoint with its flags,
//! but a send right to an endpoint goes only to the extension's
//! manager (the asker whose
//! `com.apple.private.xpc.launchd.job-manager` entitlement
//! names the job's managed-by manager): runningboardd builds
//! its launch answer from the endpoints that carry a port, so
//! a portless answer to the manager reads as "no endpoint"
//! even while the extension runs. Oracle:
//! `docs/reference/ipswrun.md`, round 25 update.

use crate::mach_ports::{MachPortRegistry, MachRight};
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

/// Entitlement whose value names the manager a process acts
/// as for launchd jobs (`com.apple.private.xpc.launchd.
/// job-manager`). An asker is an extension's manager when
/// this value equals the job's managed-by name.
pub const JOB_MANAGER_ENTITLEMENT: &str = "com.apple.private.xpc.launchd.job-manager";

/// The managed-by name extensions carry unless their job
/// says otherwise: runningboardd manages every extension.
pub const DEFAULT_MANAGED_BY: &str = "com.apple.runningboard";

/// Who is asking launchd for a job's attributes (routine
/// 712 carries the asker; routine 1009 does not).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JobAsker {
    pub pid: i32,
    /// The asker's `com.apple.private.xpc.launchd.
    /// job-manager` entitlement value, when it holds one.
    pub job_manager: Option<String>,
}

impl JobAsker {
    pub fn new(pid: i32, job_manager: Option<impl Into<String>>) -> Self {
        Self {
            pid,
            job_manager: job_manager.map(Into::into),
        }
    }

    /// An asker acting as the named manager.
    pub fn manager(pid: i32, manager: impl Into<String>) -> Self {
        Self::new(pid, Some(manager.into()))
    }

    /// An asker with no job-manager entitlement.
    pub fn plain(pid: i32) -> Self {
        Self::new(pid, None::<String>)
    }
}

/// One MachServices entry of an extension job, as declared.
/// The defaults are the ones launchd reports for a plain
/// service: it needs activation, asking for it may launch
/// the provider, and it is active while its provider (the
/// extension job itself) is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionService {
    pub name: String,
    /// The service's provider is the target job and active.
    pub active: bool,
    pub needs_activation: bool,
    pub non_launching: bool,
}

impl ExtensionService {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            active: true,
            needs_activation: true,
            non_launching: false,
        }
    }

    /// The same service with its provider inactive: still
    /// listed as an endpoint, reported not active.
    pub fn inactive(mut self) -> Self {
        self.active = false;
        self
    }
}

/// An extension job as registered with launchd: its label,
/// pid and job handle, the manager that owns it, its
/// MachServices, and the event streams the target asked for
/// (each becomes its own endpoint entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionJob {
    pub label: String,
    pub pid: i32,
    pub handle: u64,
    pub managed_by: String,
    pub services: Vec<ExtensionService>,
    pub event_streams: Vec<String>,
}

impl ExtensionJob {
    pub fn new(label: impl Into<String>, pid: i32, handle: u64) -> Self {
        Self {
            label: label.into(),
            pid,
            handle,
            managed_by: DEFAULT_MANAGED_BY.to_string(),
            services: Vec::new(),
            event_streams: Vec::new(),
        }
    }

    pub fn managed_by(mut self, manager: impl Into<String>) -> Self {
        self.managed_by = manager.into();
        self
    }

    pub fn service(mut self, service: ExtensionService) -> Self {
        self.services.push(service);
        self
    }

    pub fn event_stream(mut self, name: impl Into<String>) -> Self {
        self.event_streams.push(name.into());
        self
    }
}

/// One endpoint in a job-attributes answer. `port` is a send
/// right to the endpoint, present only when the asker is
/// the job's manager (routine 712); a by-handle answer
/// (routine 1009) and a non-manager answer carry none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointAttributes {
    pub name: String,
    pub active: bool,
    pub needs_activation: bool,
    pub non_launching: bool,
    pub event: bool,
    pub port: Option<u32>,
}

/// A job-attributes answer: the job's identity and its
/// endpoints, in declaration order (services first, then
/// event streams).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobAttributes {
    pub label: String,
    pub pid: i32,
    pub handle: u64,
    pub managed_by: String,
    pub endpoints: Vec<EndpointAttributes>,
}

/// One endpoint as launchd holds it. The port is minted
/// lazily on the first manager ask and then reused, so the
/// endpoint keeps one stable port identity per service.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EndpointRecord {
    name: String,
    active: bool,
    needs_activation: bool,
    non_launching: bool,
    event: bool,
    port: Option<u32>,
}

impl EndpointRecord {
    fn attributes(&self, port: Option<u32>) -> EndpointAttributes {
        EndpointAttributes {
            name: self.name.clone(),
            active: self.active,
            needs_activation: self.needs_activation,
            non_launching: self.non_launching,
            event: self.event,
            port,
        }
    }
}

/// An extension job as launchd holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExtensionJobRecord {
    label: String,
    pid: i32,
    handle: u64,
    managed_by: String,
    endpoints: Vec<EndpointRecord>,
}

impl ExtensionJobRecord {
    fn attributes(&self, ports: Vec<Option<u32>>) -> JobAttributes {
        JobAttributes {
            label: self.label.clone(),
            pid: self.pid,
            handle: self.handle,
            managed_by: self.managed_by.clone(),
            endpoints: self
                .endpoints
                .iter()
                .zip(ports)
                .map(|(endpoint, port)| endpoint.attributes(port))
                .collect(),
        }
    }

    fn portless_attributes(&self) -> JobAttributes {
        self.attributes(vec![None; self.endpoints.len()])
    }

    /// The public job shape this record was registered from.
    fn job(&self) -> ExtensionJob {
        ExtensionJob {
            label: self.label.clone(),
            pid: self.pid,
            handle: self.handle,
            managed_by: self.managed_by.clone(),
            services: self
                .endpoints
                .iter()
                .filter(|e| !e.event)
                .map(|e| ExtensionService {
                    name: e.name.clone(),
                    active: e.active,
                    needs_activation: e.needs_activation,
                    non_launching: e.non_launching,
                })
                .collect(),
            event_streams: self
                .endpoints
                .iter()
                .filter(|e| e.event)
                .map(|e| e.name.clone())
                .collect(),
        }
    }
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
    /// Extension jobs by label.
    extensions: HashMap<String, ExtensionJobRecord>,
    /// Extension label by job pid (routine 712 asks by pid).
    extension_pids: HashMap<i32, String>,
    /// Extension label by job handle (routine 1009 asks by
    /// handle).
    extension_handles: HashMap<u64, String>,
}

impl LaunchdRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, service: LaunchdService) -> Result<(), DarwinError> {
        if self.services.contains_key(&service.name) || self.extensions.contains_key(&service.name)
        {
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
        if !self.services.contains_key(job) && !self.extensions.contains_key(job) {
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

    /// Register an extension job with its endpoints. The
    /// label shares the one job namespace with plain
    /// services; pid and handle must be unique among
    /// extension jobs, and endpoint names unique within the
    /// job (an event stream may not reuse a service name).
    /// No endpoint port exists yet: ports are minted lazily
    /// on the first manager ask.
    pub fn register_extension(&mut self, job: ExtensionJob) -> Result<(), DarwinError> {
        if self.services.contains_key(&job.label) || self.extensions.contains_key(&job.label) {
            return Err(DarwinError::ServiceAlreadyRegistered(job.label));
        }
        if self.extension_pids.contains_key(&job.pid) {
            return Err(DarwinError::InvalidArgument {
                call: "launchd extension job pid already registered",
                value: job.pid as u64,
            });
        }
        if self.extension_handles.contains_key(&job.handle) {
            return Err(DarwinError::InvalidArgument {
                call: "launchd extension job handle already registered",
                value: job.handle,
            });
        }
        let mut endpoints: Vec<EndpointRecord> = Vec::new();
        for service in &job.services {
            if service.name.is_empty() {
                return Err(DarwinError::InvalidArgument {
                    call: "launchd extension service name empty",
                    value: 0,
                });
            }
            if endpoints.iter().any(|e| e.name == service.name) {
                return Err(DarwinError::InvalidArgument {
                    call: "launchd extension endpoint name repeated",
                    value: 0,
                });
            }
            endpoints.push(EndpointRecord {
                name: service.name.clone(),
                active: service.active,
                needs_activation: service.needs_activation,
                non_launching: service.non_launching,
                event: false,
                port: None,
            });
        }
        for stream in &job.event_streams {
            if stream.is_empty() {
                return Err(DarwinError::InvalidArgument {
                    call: "launchd extension event stream name empty",
                    value: 0,
                });
            }
            if endpoints.iter().any(|e| &e.name == stream) {
                return Err(DarwinError::InvalidArgument {
                    call: "launchd extension endpoint name repeated",
                    value: 0,
                });
            }
            // An event stream the target asked for is its
            // own endpoint entry: the target is its provider
            // and it is already subscribed, so it needs no
            // activation and asking never launches anything.
            endpoints.push(EndpointRecord {
                name: stream.clone(),
                active: true,
                needs_activation: false,
                non_launching: true,
                event: true,
                port: None,
            });
        }
        self.extension_pids.insert(job.pid, job.label.clone());
        self.extension_handles.insert(job.handle, job.label.clone());
        self.extensions.insert(
            job.label.clone(),
            ExtensionJobRecord {
                label: job.label,
                pid: job.pid,
                handle: job.handle,
                managed_by: job.managed_by,
                endpoints,
            },
        );
        Ok(())
    }

    /// Remove an extension job, deallocating any endpoint
    /// ports minted for it. Returns the job as registered.
    pub fn remove_extension(
        &mut self,
        label: &str,
        ports: &mut MachPortRegistry,
    ) -> Result<ExtensionJob, DarwinError> {
        let record = self
            .extensions
            .remove(label)
            .ok_or_else(|| DarwinError::UnknownService(label.to_string()))?;
        self.extension_pids.remove(&record.pid);
        self.extension_handles.remove(&record.handle);
        for endpoint in &record.endpoints {
            if let Some(port) = endpoint.port {
                let _ = ports.deallocate(port);
            }
        }
        Ok(record.job())
    }

    /// Mark one of an extension's services active or
    /// inactive (its provider started or stopped serving
    /// it). The endpoint stays listed either way; only its
    /// reported Active flag moves.
    pub fn set_service_active(
        &mut self,
        label: &str,
        service: &str,
        active: bool,
    ) -> Result<(), DarwinError> {
        let record = self
            .extensions
            .get_mut(label)
            .ok_or_else(|| DarwinError::UnknownService(label.to_string()))?;
        let endpoint = record
            .endpoints
            .iter_mut()
            .find(|e| !e.event && e.name == service)
            .ok_or(DarwinError::InvalidArgument {
                call: "launchd extension endpoint unknown",
                value: 0,
            })?;
        endpoint.active = active;
        Ok(())
    }

    /// Whether an extension job is registered under `label`.
    pub fn has_extension(&self, label: &str) -> bool {
        self.extensions.contains_key(label)
    }

    /// The port minted for one endpoint so far, if any.
    /// Peeking never mints: a port exists only after a
    /// manager ask created it.
    pub fn endpoint_port(&self, label: &str, endpoint: &str) -> Option<u32> {
        self.extensions
            .get(label)?
            .endpoints
            .iter()
            .find(|e| e.name == endpoint)?
            .port
    }

    /// A job's attributes by pid (launchd routine 712
    /// shape): the answer lists every endpoint with its
    /// flags, and carries a send right to each endpoint
    /// only when the asker is the job's manager (its
    /// job-manager entitlement equals the job's managed-by
    /// name). A non-manager asker gets the same endpoints
    /// with no ports, and no port is minted for it. Each
    /// manager ask hands the asker a fresh send right to
    /// the endpoint's one stable port, minted on the first
    /// manager ask.
    pub fn job_attributes_by_pid(
        &mut self,
        pid: i32,
        asker: &JobAsker,
        ports: &mut MachPortRegistry,
    ) -> Result<JobAttributes, DarwinError> {
        let label = self
            .extension_pids
            .get(&pid)
            .cloned()
            .ok_or(DarwinError::InvalidArgument {
                call: "launchd job attributes unknown pid",
                value: pid as u64,
            })?;
        let record = self
            .extensions
            .get_mut(&label)
            .expect("pid index points at a registered extension");
        let is_manager = asker.job_manager.as_deref() == Some(record.managed_by.as_str());
        if !is_manager {
            return Ok(record.portless_attributes());
        }
        let mut granted = Vec::with_capacity(record.endpoints.len());
        for endpoint in &mut record.endpoints {
            let port = match endpoint.port {
                Some(port) if ports.is_allocated(port) => port,
                _ => {
                    let port = ports.allocate();
                    endpoint.port = Some(port);
                    port
                }
            };
            // The asker receives a send right to the port.
            ports.mod_refs(port, MachRight::Send, 1)?;
            granted.push(Some(port));
        }
        Ok(record.attributes(granted))
    }

    /// A job's attributes by handle (launchd routine 1009
    /// shape): no asker is carried, so the answer never
    /// includes endpoint ports and never mints one, even
    /// after a manager ask minted ports for the job.
    pub fn job_attributes_by_handle(&self, handle: u64) -> Result<JobAttributes, DarwinError> {
        let label = self
            .extension_handles
            .get(&handle)
            .ok_or(DarwinError::InvalidArgument {
                call: "launchd job attributes unknown handle",
                value: handle,
            })?;
        let record = self
            .extensions
            .get(label)
            .expect("handle index points at a registered extension");
        Ok(record.portless_attributes())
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

    fn wallpaper_extension() -> ExtensionJob {
        ExtensionJob::new("com.spyboy.wallpaper", 4242, 77)
            .service(ExtensionService::new("com.spyboy.wallpaper.service"))
            .service(ExtensionService::new("com.spyboy.wallpaper.legacy").inactive())
            .event_stream("com.spyboy.wallpaper.events")
    }

    #[test]
    fn probe_extension_endpoints_manager_gating() {
        // Probe gate (verify/extension-endpoints): routine
        // 712 lists an extension's endpoints with flags to
        // anyone, but endpoint send rights go only to the
        // job's manager; routine 1009 never carries ports.
        let mut registry = LaunchdRegistry::new();
        let mut ports = MachPortRegistry::new();
        registry.register_extension(wallpaper_extension()).unwrap();

        // Non-manager ask: same endpoints, no ports, and
        // nothing minted for it.
        let answer = registry
            .job_attributes_by_pid(4242, &JobAsker::plain(200), &mut ports)
            .unwrap();
        assert_eq!(answer.label, "com.spyboy.wallpaper");
        assert_eq!(answer.pid, 4242);
        assert_eq!(answer.handle, 77);
        assert_eq!(answer.managed_by, DEFAULT_MANAGED_BY);
        assert_eq!(answer.endpoints.len(), 3);
        let service = &answer.endpoints[0];
        assert_eq!(service.name, "com.spyboy.wallpaper.service");
        assert!(service.active);
        assert!(service.needs_activation);
        assert!(!service.non_launching);
        assert!(!service.event);
        assert_eq!(service.port, None);
        // Inactive service: listed, Active false.
        let legacy = &answer.endpoints[1];
        assert_eq!(legacy.name, "com.spyboy.wallpaper.legacy");
        assert!(!legacy.active);
        assert!(legacy.needs_activation);
        assert_eq!(legacy.port, None);
        // Event stream: its own endpoint entry.
        let events = &answer.endpoints[2];
        assert_eq!(events.name, "com.spyboy.wallpaper.events");
        assert!(events.event);
        assert!(events.active);
        assert!(!events.needs_activation);
        assert!(events.non_launching);
        assert_eq!(events.port, None);
        assert_eq!(ports.port_count(), 0);
        assert_eq!(
            registry.endpoint_port("com.spyboy.wallpaper", "com.spyboy.wallpaper.service"),
            None
        );

        // Manager ask: every endpoint carries a send right.
        let manager = JobAsker::manager(100, DEFAULT_MANAGED_BY);
        let answer = registry
            .job_attributes_by_pid(4242, &manager, &mut ports)
            .unwrap();
        assert_eq!(answer.endpoints.len(), 3);
        for endpoint in &answer.endpoints {
            let port = endpoint.port.expect("manager answer carries ports");
            let rights = ports.rights(port).expect("minted port is registered");
            assert_eq!(rights.get(&MachRight::Receive), Some(&1));
            assert_eq!(rights.get(&MachRight::Send), Some(&1));
        }
        // Flags are the same as the portless answer.
        assert!(answer.endpoints[0].active);
        assert!(!answer.endpoints[1].active);
        assert!(answer.endpoints[2].event);
        assert_eq!(ports.port_count(), 3);

        // By-handle ask: portless even now that ports exist.
        let answer = registry.job_attributes_by_handle(77).unwrap();
        assert_eq!(answer.endpoints.len(), 3);
        assert!(answer.endpoints.iter().all(|e| e.port.is_none()));
        assert!(!answer.endpoints[1].active);
    }

    #[test]
    fn probe_extension_endpoint_port_stable_and_lazy() {
        // Ports are minted on the first manager ask and
        // reused: identity is stable per endpoint, each
        // manager ask adds one send right, and only the
        // job's own manager counts as manager.
        let mut registry = LaunchdRegistry::new();
        let mut ports = MachPortRegistry::new();
        registry.register_extension(wallpaper_extension()).unwrap();
        let manager = JobAsker::manager(100, DEFAULT_MANAGED_BY);

        let first = registry
            .job_attributes_by_pid(4242, &manager, &mut ports)
            .unwrap();
        let second = registry
            .job_attributes_by_pid(4242, &manager, &mut ports)
            .unwrap();
        for (a, b) in first.endpoints.iter().zip(&second.endpoints) {
            assert_eq!(a.port, b.port, "port identity is stable per endpoint");
        }
        assert_ne!(first.endpoints[0].port, first.endpoints[1].port);
        assert_ne!(first.endpoints[0].port, first.endpoints[2].port);
        let service_port = first.endpoints[0].port.unwrap();
        let rights = ports.rights(service_port).unwrap();
        assert_eq!(rights.get(&MachRight::Send), Some(&2));
        assert_eq!(
            registry.endpoint_port("com.spyboy.wallpaper", "com.spyboy.wallpaper.service"),
            Some(service_port)
        );

        // An asker managing some other name is not this
        // job's manager: portless, and no new send right.
        let other = JobAsker::manager(201, "com.apple.other");
        let answer = registry
            .job_attributes_by_pid(4242, &other, &mut ports)
            .unwrap();
        assert!(answer.endpoints.iter().all(|e| e.port.is_none()));
        let rights = ports.rights(service_port).unwrap();
        assert_eq!(rights.get(&MachRight::Send), Some(&2));

        // A job managed by someone else answers ports only
        // to that manager.
        registry
            .register_extension(
                ExtensionJob::new("com.spyboy.widget", 5151, 88)
                    .managed_by("com.spyboy.widgetmanager")
                    .service(ExtensionService::new("com.spyboy.widget.service")),
            )
            .unwrap();
        let answer = registry
            .job_attributes_by_pid(5151, &manager, &mut ports)
            .unwrap();
        assert!(answer.endpoints.iter().all(|e| e.port.is_none()));
        let widget_manager = JobAsker::manager(300, "com.spyboy.widgetmanager");
        let answer = registry
            .job_attributes_by_pid(5151, &widget_manager, &mut ports)
            .unwrap();
        assert!(answer.endpoints[0].port.is_some());

        // Activity flips show in later answers; the
        // endpoint stays listed.
        registry
            .set_service_active("com.spyboy.wallpaper", "com.spyboy.wallpaper.legacy", true)
            .unwrap();
        let answer = registry.job_attributes_by_handle(77).unwrap();
        assert!(answer.endpoints[1].active);
        registry
            .set_service_active(
                "com.spyboy.wallpaper",
                "com.spyboy.wallpaper.service",
                false,
            )
            .unwrap();
        let answer = registry
            .job_attributes_by_pid(4242, &manager, &mut ports)
            .unwrap();
        assert!(!answer.endpoints[0].active);
        assert_eq!(answer.endpoints[0].port, Some(service_port));
    }

    #[test]
    fn probe_extension_unknown_job_and_registration_refusals() {
        let mut registry = LaunchdRegistry::new();
        let mut ports = MachPortRegistry::new();
        // Unknown job refused typed on both query shapes.
        assert!(matches!(
            registry.job_attributes_by_pid(9999, &JobAsker::plain(1), &mut ports),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            registry.job_attributes_by_handle(9999),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            registry.set_service_active("com.spyboy.missing", "svc", true),
            Err(DarwinError::UnknownService(_))
        ));
        assert!(matches!(
            registry.remove_extension("com.spyboy.missing", &mut ports),
            Err(DarwinError::UnknownService(_))
        ));

        registry.register_extension(wallpaper_extension()).unwrap();
        // Unknown endpoint on a known job is refused typed.
        assert!(matches!(
            registry.set_service_active("com.spyboy.wallpaper", "com.spyboy.nope", true),
            Err(DarwinError::InvalidArgument { .. })
        ));
        // Event streams are not services for activity flips.
        assert!(matches!(
            registry.set_service_active(
                "com.spyboy.wallpaper",
                "com.spyboy.wallpaper.events",
                false
            ),
            Err(DarwinError::InvalidArgument { .. })
        ));
        // Duplicate label / pid / handle are refused.
        assert!(matches!(
            registry.register_extension(wallpaper_extension()),
            Err(DarwinError::ServiceAlreadyRegistered(_))
        ));
        assert!(matches!(
            registry.register_extension(ExtensionJob::new("com.spyboy.other", 4242, 99)),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            registry.register_extension(ExtensionJob::new("com.spyboy.other", 6000, 77)),
            Err(DarwinError::InvalidArgument { .. })
        ));
        // Repeated endpoint names are refused, including an
        // event stream reusing a service name.
        assert!(matches!(
            registry.register_extension(
                ExtensionJob::new("com.spyboy.dup", 6001, 100)
                    .service(ExtensionService::new("com.spyboy.dup.svc"))
                    .service(ExtensionService::new("com.spyboy.dup.svc")),
            ),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            registry.register_extension(
                ExtensionJob::new("com.spyboy.dup", 6001, 100)
                    .service(ExtensionService::new("com.spyboy.dup.svc"))
                    .event_stream("com.spyboy.dup.svc"),
            ),
            Err(DarwinError::InvalidArgument { .. })
        ));
        // The label namespace is shared with plain services.
        assert!(matches!(
            registry.register(LaunchdService::new(
                "com.spyboy.wallpaper",
                "/bin/wallpaper"
            )),
            Err(DarwinError::ServiceAlreadyRegistered(_))
        ));
        registry
            .register(LaunchdService::new("com.spyboy.plain", "/bin/plain"))
            .unwrap();
        assert!(matches!(
            registry.register_extension(ExtensionJob::new("com.spyboy.plain", 6002, 101)),
            Err(DarwinError::ServiceAlreadyRegistered(_))
        ));

        // Removal deallocates minted ports and frees the
        // pid/handle for a fresh registration.
        let manager = JobAsker::manager(100, DEFAULT_MANAGED_BY);
        let answer = registry
            .job_attributes_by_pid(4242, &manager, &mut ports)
            .unwrap();
        let minted: Vec<u32> = answer.endpoints.iter().filter_map(|e| e.port).collect();
        assert_eq!(minted.len(), 3);
        let removed = registry
            .remove_extension("com.spyboy.wallpaper", &mut ports)
            .unwrap();
        assert_eq!(removed.label, "com.spyboy.wallpaper");
        assert_eq!(removed.services.len(), 2);
        assert_eq!(removed.event_streams, vec!["com.spyboy.wallpaper.events"]);
        assert!(!registry.has_extension("com.spyboy.wallpaper"));
        for port in minted {
            assert!(!ports.is_allocated(port));
        }
        assert!(matches!(
            registry.job_attributes_by_pid(4242, &manager, &mut ports),
            Err(DarwinError::InvalidArgument { .. })
        ));
        registry.register_extension(wallpaper_extension()).unwrap();
        assert!(registry.has_extension("com.spyboy.wallpaper"));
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
