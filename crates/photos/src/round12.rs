//! Photos round 12: resource request scheduling.
//!
//! Round 8 selects one version for one request and
//! delivers it over caller ticks. A scrolling grid asks
//! for hundreds: the same asset is requested by several
//! cells at once, visible cells outrank prefetch,
//! network downloads share one bandwidth budget, a
//! request nobody waits for anymore should stop eating
//! that budget, and a version already downloaded should
//! not download again. `ResourceScheduler12` is that
//! layer over round 8's selection and delivery:
//!
//! * enqueue runs `select_resource_version8` and keys
//!   the job by asset plus chosen-version identity, so
//!   duplicate requests coalesce into one delivery with
//!   several subscribers;
//! * jobs start under separate local/network
//!   concurrency caps, ordered by priority with aging
//!   so prefetch cannot starve forever, and deadlines
//!   boost urgency;
//! * each tick distributes a byte budget across running
//!   network jobs by priority weight (water-filling:
//!   bytes a finished job cannot use flow to the rest);
//! * cancelling one subscriber leaves the delivery
//!   running for the others; cancelling the last one
//!   cancels the delivery and frees its slot;
//! * revoking the network stalls network jobs in place
//!   while local jobs keep completing;
//! * finished versions enter a byte-capped LRU cache
//!   (`PHCachingImageManager`'s shape): re-requesting a
//!   cached version completes instantly, and eviction
//!   drops the least recently used entry.

use crate::round8::{
    select_resource_version8, DeliveryState8, ResourceDelivery8, ResourceRequest8,
    ResourceVersion8, Selection8, SelectionError8,
};

/// How urgently a request wants its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RequestPriority12 {
    Background = 0,
    Prefetch = 1,
    Visible = 2,
    UserInitiated = 3,
}

impl RequestPriority12 {
    /// Bandwidth weight: a user-initiated job draws
    /// eight times a background job's share.
    pub fn weight12(&self) -> f64 {
        match self {
            RequestPriority12::Background => 1.0,
            RequestPriority12::Prefetch => 2.0,
            RequestPriority12::Visible => 4.0,
            RequestPriority12::UserInitiated => 8.0,
        }
    }

    pub fn rank12(&self) -> u32 {
        *self as u32
    }
}

/// Scheduler knobs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SchedulerPolicy12 {
    /// Network deliveries running at once.
    pub max_concurrent_network: usize,
    /// Local deliveries started per tick.
    pub max_concurrent_local: usize,
    /// Shared network bandwidth, bytes per second.
    pub bandwidth_bytes_per_sec: f64,
    /// Seconds of waiting that add one priority rank
    /// of aging boost.
    pub aging_interval_secs: f64,
    /// Cache capacity in bytes; 0 disables caching.
    pub cache_max_bytes: usize,
}

impl SchedulerPolicy12 {
    pub fn standard12() -> Self {
        Self {
            max_concurrent_network: 4,
            max_concurrent_local: 8,
            bandwidth_bytes_per_sec: 5_000_000.0,
            aging_interval_secs: 10.0,
            cache_max_bytes: 64 * 1024 * 1024,
        }
    }
}

impl Default for SchedulerPolicy12 {
    fn default() -> Self {
        Self::standard12()
    }
}

/// Lifecycle of one scheduled job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState12 {
    Queued,
    Running,
    Stalled,
    Delivered,
    Cancelled,
    /// Answered from the cache without a delivery.
    Cached,
}

/// What an enqueue did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnqueueOutcome12 {
    pub job_id: u64,
    /// True when the request joined an existing job.
    pub coalesced: bool,
    /// True when the answer came from the cache.
    pub from_cache: bool,
    /// True when round 8's selection was degraded.
    pub degraded: bool,
}

/// One scheduler journal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchedulerEvent12 {
    Enqueued { job_id: u64, request_id: u64 },
    Coalesced { job_id: u64, request_id: u64 },
    CacheHit { job_id: u64, request_id: u64 },
    Started { job_id: u64 },
    PreviewDelivered { job_id: u64, bytes: usize },
    Completed { job_id: u64, bytes: usize, subscribers: usize },
    SubscriberCancelled { job_id: u64, request_id: u64 },
    JobCancelled { job_id: u64 },
    Stalled { job_id: u64 },
    Resumed { job_id: u64 },
    CacheEvicted { asset_id: u64, bytes: usize },
}

#[derive(Debug, Clone)]
struct Subscriber12 {
    request_id: u64,
    priority: RequestPriority12,
}

#[derive(Debug)]
struct Job12 {
    id: u64,
    asset_id: u64,
    key: String,
    selection: Selection8,
    delivery: ResourceDelivery8,
    subscribers: Vec<Subscriber12>,
    enqueued_at: f64,
    deadline: Option<f64>,
    state: JobState12,
    bytes_done: usize,
    preview_reported: bool,
}

impl Job12 {
    fn total_bytes(&self) -> usize {
        self.selection.chosen.byte_size
    }

    fn needs_network(&self) -> bool {
        self.selection.chosen.requires_network8()
    }

    fn base_priority(&self) -> RequestPriority12 {
        self.subscribers
            .iter()
            .map(|s| s.priority)
            .max()
            .unwrap_or(RequestPriority12::Background)
    }

    /// Ordering score: priority rank, plus aging for
    /// time queued, plus a deadline boost as the
    /// deadline approaches.
    fn score(&self, now: f64, aging_interval: f64) -> f64 {
        let mut score = self.base_priority().rank12() as f64 * 100.0;
        if aging_interval > 0.0 {
            score += ((now - self.enqueued_at).max(0.0) / aging_interval) * 10.0;
        }
        if let Some(deadline) = self.deadline {
            let slack = deadline - now;
            if slack <= 0.0 {
                score += 500.0;
            } else if slack < 60.0 {
                score += (60.0 - slack) * 2.0;
            }
        }
        score
    }
}

#[derive(Debug, Clone)]
struct CacheEntry12 {
    key: String,
    asset_id: u64,
    bytes: usize,
    last_used_tick: u64,
}

/// Aggregate progress over every job the scheduler
/// holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AggregateProgress12 {
    /// Byte-weighted completion, 0.0..=1.0.
    pub fraction: f64,
    pub delivered_bytes: usize,
    pub total_bytes: usize,
    pub delivered_jobs: usize,
    pub active_jobs: usize,
    pub queued_jobs: usize,
}

/// The resource request scheduler.
#[derive(Debug)]
pub struct ResourceScheduler12 {
    policy: SchedulerPolicy12,
    jobs: Vec<Job12>,
    next_job_id: u64,
    network_allowed: bool,
    cache: Vec<CacheEntry12>,
    tick_count: u64,
    journal: Vec<SchedulerEvent12>,
    refused: usize,
}

impl ResourceScheduler12 {
    pub fn new12(policy: SchedulerPolicy12) -> Self {
        Self {
            policy,
            jobs: Vec::new(),
            next_job_id: 1,
            network_allowed: true,
            cache: Vec::new(),
            tick_count: 0,
            journal: Vec::new(),
            refused: 0,
        }
    }

    pub fn journal12(&self) -> &[SchedulerEvent12] {
        &self.journal
    }

    /// Enqueues round 8 refused outright.
    pub fn refused_count12(&self) -> usize {
        self.refused
    }

    pub fn job_state12(&self, job_id: u64) -> Option<JobState12> {
        self.jobs.iter().find(|j| j.id == job_id).map(|j| j.state)
    }

    pub fn job_for_request12(&self, request_id: u64) -> Option<u64> {
        self.jobs
            .iter()
            .find(|j| j.subscribers.iter().any(|s| s.request_id == request_id))
            .map(|j| j.id)
    }

    pub fn subscriber_count12(&self, job_id: u64) -> usize {
        self.jobs
            .iter()
            .find(|j| j.id == job_id)
            .map(|j| j.subscribers.len())
            .unwrap_or(0)
    }

    pub fn delivered_bytes12(&self, job_id: u64) -> Option<usize> {
        self.jobs
            .iter()
            .find(|j| j.id == job_id)
            .and_then(|j| j.delivery.delivered_bytes8())
    }

    pub fn cache_bytes12(&self) -> usize {
        self.cache.iter().map(|e| e.bytes).sum()
    }

    pub fn cached_assets12(&self) -> Vec<u64> {
        let mut assets: Vec<u64> = self.cache.iter().map(|e| e.asset_id).collect();
        assets.sort();
        assets.dedup();
        assets
    }

    fn version_key12(asset_id: u64, version: &ResourceVersion8) -> String {
        format!(
            "{asset_id}:{:?}:{}:{}:{}:{}:{}",
            version.resource_type,
            version.uti,
            version.byte_size,
            version.pixel_width,
            version.pixel_height,
            version.edited
        )
    }

    /// Enqueue one request: select its version through
    /// round 8, coalesce onto an identical in-flight
    /// job, answer from cache when possible, else queue
    /// a new job.
    pub fn enqueue12(
        &mut self,
        request_id: u64,
        asset_id: u64,
        versions: &[ResourceVersion8],
        request: &ResourceRequest8,
        priority: RequestPriority12,
        now: f64,
        deadline: Option<f64>,
    ) -> Result<EnqueueOutcome12, SelectionError8> {
        let selection = match select_resource_version8(versions, request) {
            Ok(selection) => selection,
            Err(error) => {
                self.refused += 1;
                return Err(error);
            }
        };
        let key = Self::version_key12(asset_id, &selection.chosen);
        let degraded = selection.degraded;
        // Coalesce onto a live job for the same version.
        if let Some(job) = self
            .jobs
            .iter_mut()
            .find(|j| j.key == key && matches!(j.state, JobState12::Queued | JobState12::Running | JobState12::Stalled))
        {
            job.subscribers.push(Subscriber12 {
                request_id,
                priority,
            });
            if deadline.is_some() && job.deadline.map_or(true, |d| deadline.unwrap() < d) {
                job.deadline = deadline;
            }
            let job_id = job.id;
            self.journal.push(SchedulerEvent12::Coalesced { job_id, request_id });
            return Ok(EnqueueOutcome12 {
                job_id,
                coalesced: true,
                from_cache: false,
                degraded,
            });
        }
        // Answer from cache when the version already landed.
        if self.policy.cache_max_bytes > 0 {
            if let Some(entry) = self.cache.iter_mut().find(|e| e.key == key) {
                entry.last_used_tick = self.tick_count;
                let bytes = entry.bytes;
                let job_id = self.next_job_id;
                self.next_job_id += 1;
                let mut delivery =
                    ResourceDelivery8::from_selection8(&selection, versions, request);
                delivery.start8();
                delivery.progress_to8(1.0);
                debug_assert_eq!(delivery.delivered_bytes8(), Some(bytes));
                self.jobs.push(Job12 {
                    id: job_id,
                    asset_id,
                    key,
                    selection,
                    delivery,
                    subscribers: vec![Subscriber12 {
                        request_id,
                        priority,
                    }],
                    enqueued_at: now,
                    deadline,
                    state: JobState12::Cached,
                    bytes_done: bytes,
                    preview_reported: false,
                });
                self.journal.push(SchedulerEvent12::CacheHit { job_id, request_id });
                return Ok(EnqueueOutcome12 {
                    job_id,
                    coalesced: false,
                    from_cache: true,
                    degraded,
                });
            }
        }
        let job_id = self.next_job_id;
        self.next_job_id += 1;
        let delivery = ResourceDelivery8::from_selection8(&selection, versions, request);
        self.jobs.push(Job12 {
            id: job_id,
            asset_id,
            key,
            selection,
            delivery,
            subscribers: vec![Subscriber12 {
                request_id,
                priority,
            }],
            enqueued_at: now,
            deadline,
            state: JobState12::Queued,
            bytes_done: 0,
            preview_reported: false,
        });
        self.journal.push(SchedulerEvent12::Enqueued { job_id, request_id });
        Ok(EnqueueOutcome12 {
            job_id,
            coalesced: false,
            from_cache: false,
            degraded,
        })
    }

    fn running_network12(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| j.state == JobState12::Running && j.needs_network())
            .count()
    }

    fn start_job12(&mut self, index: usize) {
        let job = &mut self.jobs[index];
        job.delivery.start8();
        job.state = JobState12::Running;
        let job_id = job.id;
        self.journal.push(SchedulerEvent12::Started { job_id });
        if job.delivery.preview_delivered8() && !job.preview_reported {
            job.preview_reported = true;
            let bytes = job
                .delivery
                .events8()
                .iter()
                .find(|e| e.kind == crate::round8::DeliveryEventKind8::DegradedPreview)
                .map(|e| e.bytes)
                .unwrap_or(0);
            self.journal.push(SchedulerEvent12::PreviewDelivered { job_id, bytes });
        }
    }

    fn complete_job12(&mut self, index: usize) {
        let job = &mut self.jobs[index];
        job.state = JobState12::Delivered;
        job.bytes_done = job.total_bytes();
        let job_id = job.id;
        let bytes = job.total_bytes();
        let subscribers = job.subscribers.len();
        let key = job.key.clone();
        let asset_id = job.asset_id;
        self.journal.push(SchedulerEvent12::Completed {
            job_id,
            bytes,
            subscribers,
        });
        if self.policy.cache_max_bytes > 0 {
            self.cache.retain(|e| e.key != key);
            self.cache.push(CacheEntry12 {
                key,
                asset_id,
                bytes,
                last_used_tick: self.tick_count,
            });
            while self.cache_bytes12() > self.policy.cache_max_bytes && self.cache.len() > 1 {
                let lru = self
                    .cache
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, e)| e.last_used_tick)
                    .map(|(i, _)| i)
                    .unwrap();
                let evicted = self.cache.remove(lru);
                self.journal.push(SchedulerEvent12::CacheEvicted {
                    asset_id: evicted.asset_id,
                    bytes: evicted.bytes,
                });
            }
        }
    }

    /// Advance the scheduler by `elapsed_secs` of
    /// caller time at clock `now`: start queued jobs
    /// under the concurrency caps, complete local jobs,
    /// and distribute the tick's byte budget across
    /// running network jobs.
    pub fn tick12(&mut self, now: f64, elapsed_secs: f64) {
        self.tick_count += 1;
        // Start local jobs first: they cost no bandwidth.
        let mut local_started = 0usize;
        loop {
            if local_started >= self.policy.max_concurrent_local.max(1) {
                break;
            }
            let candidate = self
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, j)| j.state == JobState12::Queued && !j.needs_network())
                .max_by(|a, b| {
                    a.1.score(now, self.policy.aging_interval_secs)
                        .partial_cmp(&b.1.score(now, self.policy.aging_interval_secs))
                        .unwrap()
                        .then(b.1.id.cmp(&a.1.id))
                })
                .map(|(i, _)| i);
            let Some(index) = candidate else { break };
            self.start_job12(index);
            self.jobs[index].delivery.progress_to8(1.0);
            self.complete_job12(index);
            local_started += 1;
        }
        // Start network jobs under the cap.
        while self.running_network12() < self.policy.max_concurrent_network.max(1) {
            let candidate = self
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, j)| j.state == JobState12::Queued && j.needs_network())
                .max_by(|a, b| {
                    a.1.score(now, self.policy.aging_interval_secs)
                        .partial_cmp(&b.1.score(now, self.policy.aging_interval_secs))
                        .unwrap()
                        .then(b.1.id.cmp(&a.1.id))
                })
                .map(|(i, _)| i);
            let Some(index) = candidate else { break };
            self.start_job12(index);
            if !self.network_allowed {
                self.jobs[index].delivery.set_network_allowed8(false);
                self.jobs[index].delivery.progress_to8(0.0);
                self.jobs[index].state = JobState12::Stalled;
                let job_id = self.jobs[index].id;
                self.journal.push(SchedulerEvent12::Stalled { job_id });
            }
        }
        if !self.network_allowed || elapsed_secs <= 0.0 {
            return;
        }
        // Water-filling byte allocation across running
        // network jobs.
        let mut budget = (self.policy.bandwidth_bytes_per_sec * elapsed_secs) as usize;
        let mut active: Vec<usize> = self
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| j.state == JobState12::Running && j.needs_network())
            .map(|(i, _)| i)
            .collect();
        while budget > 0 && !active.is_empty() {
            let total_weight: f64 = active
                .iter()
                .map(|&i| self.jobs[i].base_priority().weight12())
                .sum();
            let mut spent = 0usize;
            let mut finished: Vec<usize> = Vec::new();
            for &index in &active {
                let job = &self.jobs[index];
                let share = ((budget as f64) * job.base_priority().weight12() / total_weight)
                    as usize;
                let remaining = job.total_bytes().saturating_sub(job.bytes_done);
                let grant = share.min(remaining);
                if grant == 0 && remaining > 0 && budget > 0 {
                    // Guarantee forward progress for the
                    // highest-priority job when shares round
                    // to zero.
                    continue;
                }
                spent += grant;
                if grant >= remaining {
                    finished.push(index);
                }
                let job = &mut self.jobs[index];
                job.bytes_done += grant;
                let fraction = if job.total_bytes() == 0 {
                    1.0
                } else {
                    job.bytes_done as f64 / job.total_bytes() as f64
                };
                job.delivery.progress_to8(fraction);
            }
            if spent == 0 {
                // All shares rounded to zero: give the
                // whole budget to the top job.
                let top = *active
                    .iter()
                    .max_by(|a, b| {
                        self.jobs[**a]
                            .score(now, self.policy.aging_interval_secs)
                            .partial_cmp(&self.jobs[**b].score(now, self.policy.aging_interval_secs))
                            .unwrap()
                    })
                    .unwrap();
                let job = &mut self.jobs[top];
                let remaining = job.total_bytes().saturating_sub(job.bytes_done);
                let grant = budget.min(remaining);
                job.bytes_done += grant;
                let fraction = if job.total_bytes() == 0 {
                    1.0
                } else {
                    job.bytes_done as f64 / job.total_bytes() as f64
                };
                job.delivery.progress_to8(fraction);
                if grant >= remaining {
                    finished.push(top);
                }
                spent = grant;
            }
            budget -= spent;
            for index in finished {
                if self.jobs[index].delivery.state8() == DeliveryState8::Delivered {
                    self.complete_job12(index);
                }
            }
            active.retain(|&i| self.jobs[i].state == JobState12::Running);
        }
    }

    /// Grant or revoke network access. Revoking stalls
    /// running network jobs in place; granting resumes
    /// them.
    pub fn set_network_allowed12(&mut self, allowed: bool) {
        self.network_allowed = allowed;
        for index in 0..self.jobs.len() {
            let job = &mut self.jobs[index];
            if !job.needs_network() {
                continue;
            }
            job.delivery.set_network_allowed8(allowed);
            if !allowed && job.state == JobState12::Running {
                job.delivery.progress_to8(job.delivery.progress8());
                job.state = JobState12::Stalled;
                let job_id = job.id;
                self.journal.push(SchedulerEvent12::Stalled { job_id });
            } else if allowed && job.state == JobState12::Stalled {
                job.state = JobState12::Running;
                let job_id = job.id;
                self.journal.push(SchedulerEvent12::Resumed { job_id });
            }
        }
    }

    /// Cancel one subscriber. The delivery continues
    /// while other subscribers remain; the last
    /// cancellation cancels the job and frees its slot.
    /// Returns false for an unknown request.
    pub fn cancel_request12(&mut self, request_id: u64) -> bool {
        let Some(index) = self
            .jobs
            .iter()
            .position(|j| j.subscribers.iter().any(|s| s.request_id == request_id))
        else {
            return false;
        };
        let job = &mut self.jobs[index];
        job.subscribers.retain(|s| s.request_id != request_id);
        let job_id = job.id;
        self.journal.push(SchedulerEvent12::SubscriberCancelled { job_id, request_id });
        if job.subscribers.is_empty()
            && matches!(job.state, JobState12::Queued | JobState12::Running | JobState12::Stalled)
        {
            job.delivery.cancel8();
            job.state = JobState12::Cancelled;
            self.journal.push(SchedulerEvent12::JobCancelled { job_id });
        }
        true
    }

    /// Cancel every live job for one asset.
    pub fn cancel_asset12(&mut self, asset_id: u64) -> usize {
        let mut cancelled = 0;
        for index in 0..self.jobs.len() {
            let job = &mut self.jobs[index];
            if job.asset_id == asset_id
                && matches!(job.state, JobState12::Queued | JobState12::Running | JobState12::Stalled)
            {
                job.delivery.cancel8();
                job.state = JobState12::Cancelled;
                job.subscribers.clear();
                cancelled += 1;
                let job_id = job.id;
                self.journal.push(SchedulerEvent12::JobCancelled { job_id });
            }
        }
        cancelled
    }

    /// Drop cached versions for one asset
    /// (`stopCachingImages`).
    pub fn stop_caching12(&mut self, asset_id: u64) -> usize {
        let before = self.cache.len();
        self.cache.retain(|e| e.asset_id != asset_id);
        before - self.cache.len()
    }

    /// Byte-weighted progress over live and finished
    /// jobs (cancelled jobs leave the totals).
    pub fn aggregate_progress12(&self) -> AggregateProgress12 {
        let mut delivered_bytes = 0usize;
        let mut total_bytes = 0usize;
        let mut delivered_jobs = 0usize;
        let mut active_jobs = 0usize;
        let mut queued_jobs = 0usize;
        for job in &self.jobs {
            match job.state {
                JobState12::Delivered | JobState12::Cached => {
                    delivered_jobs += 1;
                    delivered_bytes += job.total_bytes();
                    total_bytes += job.total_bytes();
                }
                JobState12::Running | JobState12::Stalled => {
                    active_jobs += 1;
                    delivered_bytes += job.bytes_done;
                    total_bytes += job.total_bytes();
                }
                JobState12::Queued => {
                    queued_jobs += 1;
                    total_bytes += job.total_bytes();
                }
                JobState12::Cancelled => {}
            }
        }
        AggregateProgress12 {
            fraction: if total_bytes == 0 {
                1.0
            } else {
                delivered_bytes as f64 / total_bytes as f64
            },
            delivered_bytes,
            total_bytes,
            delivered_jobs,
            active_jobs,
            queued_jobs,
        }
    }

    /// Jobs delivered or answered from cache.
    pub fn completed_count12(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| matches!(j.state, JobState12::Delivered | JobState12::Cached))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round5::ResourceType5;

    fn version12(bytes: usize, local: bool) -> ResourceVersion8 {
        ResourceVersion8::new8(
            ResourceType5::Photo,
            "public.jpeg",
            bytes,
            100,
            100,
            local,
            false,
            None,
        )
    }

    fn scheduler12() -> ResourceScheduler12 {
        let mut policy = SchedulerPolicy12::standard12();
        policy.bandwidth_bytes_per_sec = 1000.0;
        policy.max_concurrent_network = 2;
        ResourceScheduler12::new12(policy)
    }

    fn enqueue12(
        scheduler: &mut ResourceScheduler12,
        request: u64,
        asset: u64,
        bytes: usize,
        local: bool,
        priority: RequestPriority12,
        now: f64,
    ) -> EnqueueOutcome12 {
        scheduler
            .enqueue12(
                request,
                asset,
                &[version12(bytes, local)],
                &ResourceRequest8::display8(),
                priority,
                now,
                None,
            )
            .unwrap()
    }

    #[test]
    fn duplicate_requests_coalesce_into_one_delivery() {
        let mut scheduler = scheduler12();
        let first = enqueue12(&mut scheduler, 1, 7, 500, false, RequestPriority12::Visible, 0.0);
        let second = enqueue12(
            &mut scheduler,
            2,
            7,
            500,
            false,
            RequestPriority12::UserInitiated,
            0.0,
        );
        assert!(!first.coalesced);
        assert!(second.coalesced);
        assert_eq!(first.job_id, second.job_id);
        assert_eq!(scheduler.subscriber_count12(first.job_id), 2);
        scheduler.tick12(0.0, 1.0);
        assert_eq!(scheduler.job_state12(first.job_id), Some(JobState12::Delivered));
        assert_eq!(scheduler.delivered_bytes12(first.job_id), Some(500));
        assert_eq!(scheduler.completed_count12(), 1);
        assert!(scheduler.journal12().iter().any(|e| matches!(
            e,
            SchedulerEvent12::Completed { subscribers: 2, .. }
        )));
    }

    #[test]
    fn local_jobs_complete_without_bandwidth() {
        let mut scheduler = scheduler12();
        let local = enqueue12(&mut scheduler, 1, 1, 10_000, true, RequestPriority12::Prefetch, 0.0);
        let network = enqueue12(&mut scheduler, 2, 2, 10_000, false, RequestPriority12::Prefetch, 0.0);
        scheduler.tick12(0.0, 1.0);
        assert_eq!(scheduler.job_state12(local.job_id), Some(JobState12::Delivered));
        assert_eq!(scheduler.job_state12(network.job_id), Some(JobState12::Running));
        let progress = scheduler.aggregate_progress12();
        assert_eq!(progress.delivered_jobs, 1);
        assert_eq!(progress.active_jobs, 1);
        assert!(progress.fraction > 0.5 && progress.fraction < 0.6);
    }

    #[test]
    fn bandwidth_splits_by_priority_weight() {
        let mut scheduler = scheduler12();
        let user = enqueue12(
            &mut scheduler,
            1,
            1,
            10_000,
            false,
            RequestPriority12::UserInitiated,
            0.0,
        );
        let background = enqueue12(
            &mut scheduler,
            2,
            2,
            10_000,
            false,
            RequestPriority12::Background,
            0.0,
        );
        scheduler.tick12(0.0, 1.0); // 1000 bytes: 8:1 split
        let user_progress = scheduler
            .jobs
            .iter()
            .find(|j| j.id == user.job_id)
            .unwrap()
            .bytes_done;
        let background_progress = scheduler
            .jobs
            .iter()
            .find(|j| j.id == background.job_id)
            .unwrap()
            .bytes_done;
        assert!(user_progress > background_progress * 4, "{user_progress} vs {background_progress}");
        assert!(user_progress + background_progress <= 1000);
    }

    #[test]
    fn concurrency_cap_queues_the_rest() {
        let mut scheduler = scheduler12();
        let mut ids = Vec::new();
        for i in 0..4 {
            ids.push(enqueue12(
                &mut scheduler,
                i + 1,
                i + 1,
                100_000,
                false,
                RequestPriority12::Visible,
                0.0,
            ));
        }
        scheduler.tick12(0.0, 1.0);
        let running = ids
            .iter()
            .filter(|o| scheduler.job_state12(o.job_id) == Some(JobState12::Running))
            .count();
        let queued = ids
            .iter()
            .filter(|o| scheduler.job_state12(o.job_id) == Some(JobState12::Queued))
            .count();
        assert_eq!(running, 2);
        assert_eq!(queued, 2);
    }

    #[test]
    fn aging_lets_old_prefetch_outrank_new_visible() {
        let mut policy = SchedulerPolicy12::standard12();
        policy.max_concurrent_network = 1;
        policy.bandwidth_bytes_per_sec = 10.0;
        policy.aging_interval_secs = 10.0;
        let mut scheduler = ResourceScheduler12::new12(policy);
        let blocker = enqueue12(
            &mut scheduler,
            1,
            1,
            100_000,
            false,
            RequestPriority12::UserInitiated,
            0.0,
        );
        let prefetch = enqueue12(
            &mut scheduler,
            2,
            2,
            100_000,
            false,
            RequestPriority12::Prefetch,
            0.0,
        );
        scheduler.tick12(0.0, 1.0);
        assert_eq!(scheduler.job_state12(blocker.job_id), Some(JobState12::Running));
        // A visible request arrives at t=100; the
        // prefetch job has aged 100 points by then.
        let visible = enqueue12(
            &mut scheduler,
            3,
            3,
            100_000,
            false,
            RequestPriority12::Visible,
            100.0,
        );
        scheduler.cancel_request12(1);
        scheduler.tick12(100.0, 1.0);
        assert_eq!(scheduler.job_state12(prefetch.job_id), Some(JobState12::Running));
        assert_eq!(scheduler.job_state12(visible.job_id), Some(JobState12::Queued));
    }

    #[test]
    fn cancelling_one_subscriber_keeps_the_delivery() {
        let mut scheduler = scheduler12();
        let first = enqueue12(&mut scheduler, 1, 7, 100_000, false, RequestPriority12::Visible, 0.0);
        enqueue12(&mut scheduler, 2, 7, 100_000, false, RequestPriority12::Visible, 0.0);
        scheduler.tick12(0.0, 1.0);
        assert!(scheduler.cancel_request12(1));
        assert_eq!(scheduler.job_state12(first.job_id), Some(JobState12::Running));
        assert_eq!(scheduler.subscriber_count12(first.job_id), 1);
        assert!(scheduler.cancel_request12(2));
        assert_eq!(scheduler.job_state12(first.job_id), Some(JobState12::Cancelled));
        assert_eq!(scheduler.delivered_bytes12(first.job_id), None);
        assert!(!scheduler.cancel_request12(99));
    }

    #[test]
    fn network_revocation_stalls_and_resumes() {
        let mut scheduler = scheduler12();
        let network = enqueue12(&mut scheduler, 1, 1, 10_000, false, RequestPriority12::Visible, 0.0);
        let local = enqueue12(&mut scheduler, 2, 2, 10_000, true, RequestPriority12::Visible, 0.0);
        scheduler.tick12(0.0, 1.0);
        scheduler.set_network_allowed12(false);
        assert_eq!(scheduler.job_state12(network.job_id), Some(JobState12::Stalled));
        scheduler.tick12(1.0, 5.0);
        let stalled_bytes = scheduler
            .jobs
            .iter()
            .find(|j| j.id == network.job_id)
            .unwrap()
            .bytes_done;
        assert_eq!(stalled_bytes, 1000);
        assert_eq!(scheduler.job_state12(local.job_id), Some(JobState12::Delivered));
        scheduler.set_network_allowed12(true);
        assert_eq!(scheduler.job_state12(network.job_id), Some(JobState12::Running));
        scheduler.tick12(6.0, 20.0);
        assert_eq!(scheduler.job_state12(network.job_id), Some(JobState12::Delivered));
    }

    #[test]
    fn cache_answers_repeats_and_evicts_lru() {
        let mut policy = SchedulerPolicy12::standard12();
        policy.cache_max_bytes = 1000;
        let mut scheduler = ResourceScheduler12::new12(policy);
        let first = enqueue12(&mut scheduler, 1, 1, 600, true, RequestPriority12::Visible, 0.0);
        scheduler.tick12(0.0, 1.0);
        assert_eq!(scheduler.cache_bytes12(), 600);
        let repeat = enqueue12(&mut scheduler, 2, 1, 600, true, RequestPriority12::Visible, 1.0);
        assert!(repeat.from_cache);
        assert_eq!(scheduler.job_state12(repeat.job_id), Some(JobState12::Cached));
        // A second asset pushes the cache over capacity;
        // asset 1 is now the least recently used and goes.
        enqueue12(&mut scheduler, 3, 2, 600, true, RequestPriority12::Visible, 2.0);
        scheduler.tick12(2.0, 1.0);
        assert_eq!(scheduler.cache_bytes12(), 600);
        assert_eq!(scheduler.cached_assets12(), vec![2]);
        assert_eq!(scheduler.stop_caching12(2), 1);
        assert!(scheduler.cached_assets12().is_empty());
        let _ = first;
    }

    #[test]
    fn refused_selections_are_counted_not_queued() {
        let mut scheduler = scheduler12();
        let result = scheduler.enqueue12(
            1,
            1,
            &[],
            &ResourceRequest8::display8(),
            RequestPriority12::Visible,
            0.0,
            None,
        );
        assert!(matches!(result, Err(SelectionError8::NoVersions)));
        assert_eq!(scheduler.refused_count12(), 1);
        assert_eq!(scheduler.aggregate_progress12().total_bytes, 0);
    }

    #[test]
    fn display_preview_journals_before_completion() {
        let mut scheduler = scheduler12();
        let versions = vec![
            ResourceVersion8::new8(ResourceType5::Photo, "public.jpeg", 200, 50, 50, true, false, None),
            ResourceVersion8::new8(
                ResourceType5::FullSizePhoto,
                "public.jpeg",
                50_000,
                4000,
                3000,
                false,
                false,
                None,
            ),
        ];
        // Display prefers the rendered Photo tier; use
        // export to force the network full-size pick and
        // a preview from the local photo... display with
        // the full-size as the only Photo-tier version:
        let versions = vec![
            versions[0].clone(),
            ResourceVersion8::new8(ResourceType5::Photo, "public.jpeg", 50_000, 4000, 3000, false, false, None),
        ];
        let outcome = scheduler
            .enqueue12(
                1,
                9,
                &versions,
                &ResourceRequest8::display8(),
                RequestPriority12::Visible,
                0.0,
                None,
            )
            .unwrap();
        scheduler.tick12(0.0, 1.0);
        assert!(scheduler.journal12().iter().any(|e| matches!(
            e,
            SchedulerEvent12::PreviewDelivered { bytes: 200, .. }
        )));
        assert_eq!(scheduler.job_state12(outcome.job_id), Some(JobState12::Running));
    }

    #[test]
    fn deadlines_boost_urgency() {
        let mut policy = SchedulerPolicy12::standard12();
        policy.max_concurrent_network = 1;
        policy.bandwidth_bytes_per_sec = 10.0;
        let mut scheduler = ResourceScheduler12::new12(policy);
        let blocker = enqueue12(
            &mut scheduler,
            1,
            1,
            100_000,
            false,
            RequestPriority12::UserInitiated,
            0.0,
        );
        scheduler.tick12(0.0, 1.0);
        let plain = enqueue12(&mut scheduler, 2, 2, 100_000, false, RequestPriority12::Visible, 0.0);
        let urgent = scheduler
            .enqueue12(
                3,
                3,
                &[version12(100_000, false)],
                &ResourceRequest8::display8(),
                RequestPriority12::Visible,
                0.0,
                Some(30.0),
            )
            .unwrap();
        scheduler.cancel_request12(1);
        scheduler.tick12(0.0, 1.0);
        assert_eq!(scheduler.job_state12(urgent.job_id), Some(JobState12::Running));
        assert_eq!(scheduler.job_state12(plain.job_id), Some(JobState12::Queued));
        let _ = blocker;
    }

    #[test]
    fn cancel_asset_frees_slots() {
        let mut scheduler = scheduler12();
        let a = enqueue12(&mut scheduler, 1, 5, 100_000, false, RequestPriority12::Visible, 0.0);
        let b = enqueue12(&mut scheduler, 2, 6, 100_000, false, RequestPriority12::Visible, 0.0);
        scheduler.tick12(0.0, 1.0);
        assert_eq!(scheduler.cancel_asset12(5), 1);
        assert_eq!(scheduler.job_state12(a.job_id), Some(JobState12::Cancelled));
        assert_eq!(scheduler.job_state12(b.job_id), Some(JobState12::Running));
        let progress = scheduler.aggregate_progress12();
        assert_eq!(progress.total_bytes, 100_000);
    }
}
