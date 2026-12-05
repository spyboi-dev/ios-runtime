//! Round 15: opaque result type layout and projection,
//! property wrapper storage and projection, actor isolation
//! checking with reentrancy, distributed actor identity and
//! remote-call serialization gates.

use std::collections::{HashMap, HashSet, VecDeque};

// ---------- Opaque result types ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnderlyingType15 {
    pub name: String,
    pub size: usize,
    pub stride: usize,
    pub alignment: usize,
    pub extra_inhabitants: u32,
    pub pod: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueLayout15 {
    pub size: usize,
    pub stride: usize,
    pub alignment: usize,
    pub pod: bool,
    /// Number of underlying types the opaque value can hold.
    pub underlying_count: usize,
    /// Bytes spent on the branch tag when more than one
    /// underlying type is possible and extra inhabitants
    /// cannot encode the choice.
    pub tag_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpaqueError15 {
    UnknownOpaque(String),
    UnknownProtocol { opaque: String, protocol: String },
    BranchOutOfRange { opaque: String, branch: usize },
    LayoutChanged { opaque: String, old: usize, new: usize },
}

#[derive(Debug, Clone)]
struct OpaqueType15 {
    branches: Vec<UnderlyingType15>,
    /// protocol name -> witness table id
    witnesses: HashMap<String, u64>,
    layout: OpaqueLayout15,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueValue15 {
    pub opaque: String,
    pub branch: usize,
    pub payload: u64,
}

/// Opaque result types (`some P`). The caller sees only the
/// protocol constraints; the value carries the fixed
/// underlying type's layout. With one underlying type the
/// layout is that type's layout. With conditional underlying
/// types the layout is the largest branch, plus a tag byte
/// unless every branch has enough extra inhabitants to encode
/// the branch choice. Projection to a protocol returns the
/// witness table registered for that constraint; projection
/// to a protocol outside the constraint set is refused.
/// Re-registering an opaque type with a different layout is
/// an ABI break and is refused unless the caller accepts the
/// change explicitly.
#[derive(Debug, Default)]
pub struct OpaqueRegistry15 {
    types: HashMap<String, OpaqueType15>,
}

impl OpaqueRegistry15 {
    pub fn new15() -> Self {
        Self::default()
    }

    fn compute_layout15(branches: &[UnderlyingType15]) -> OpaqueLayout15 {
        let size = branches.iter().map(|b| b.size).max().unwrap_or(0);
        let stride = branches.iter().map(|b| b.stride).max().unwrap_or(0);
        let alignment = branches.iter().map(|b| b.alignment).max().unwrap_or(1);
        let pod = branches.iter().all(|b| b.pod);
        let tag_bytes = if branches.len() > 1
            && branches
                .iter()
                .any(|b| (b.extra_inhabitants as usize) < branches.len())
        {
            1
        } else {
            0
        };
        let size = size + tag_bytes;
        let stride = stride.max(size).div_ceil(alignment) * alignment;
        OpaqueLayout15 {
            size,
            stride,
            alignment,
            pod,
            underlying_count: branches.len(),
            tag_bytes,
        }
    }

    pub fn register15(
        &mut self,
        name: &str,
        branches: Vec<UnderlyingType15>,
        witnesses: Vec<(String, u64)>,
    ) -> Result<OpaqueLayout15, OpaqueError15> {
        let layout = Self::compute_layout15(&branches);
        if let Some(existing) = self.types.get(name) {
            if existing.layout.size != layout.size {
                return Err(OpaqueError15::LayoutChanged {
                    opaque: name.to_string(),
                    old: existing.layout.size,
                    new: layout.size,
                });
            }
        }
        self.types.insert(
            name.to_string(),
            OpaqueType15 {
                branches,
                witnesses: witnesses.into_iter().collect(),
                layout: layout.clone(),
            },
        );
        Ok(layout)
    }

    pub fn layout15(&self, name: &str) -> Option<&OpaqueLayout15> {
        self.types.get(name).map(|t| &t.layout)
    }

    pub fn make_value15(
        &self,
        name: &str,
        branch: usize,
        payload: u64,
    ) -> Result<OpaqueValue15, OpaqueError15> {
        let ty = self
            .types
            .get(name)
            .ok_or_else(|| OpaqueError15::UnknownOpaque(name.to_string()))?;
        if branch >= ty.branches.len() {
            return Err(OpaqueError15::BranchOutOfRange {
                opaque: name.to_string(),
                branch,
            });
        }
        Ok(OpaqueValue15 {
            opaque: name.to_string(),
            branch,
            payload,
        })
    }

    /// Project an opaque value to one of its protocol
    /// constraints, returning the witness table id.
    pub fn project15(
        &self,
        value: &OpaqueValue15,
        protocol: &str,
    ) -> Result<u64, OpaqueError15> {
        let ty = self
            .types
            .get(&value.opaque)
            .ok_or_else(|| OpaqueError15::UnknownOpaque(value.opaque.clone()))?;
        ty.witnesses
            .get(protocol)
            .copied()
            .ok_or_else(|| OpaqueError15::UnknownProtocol {
                opaque: value.opaque.clone(),
                protocol: protocol.to_string(),
            })
    }

    pub fn underlying_name15(&self, value: &OpaqueValue15) -> Option<&str> {
        self.types
            .get(&value.opaque)
            .and_then(|t| t.branches.get(value.branch))
            .map(|b| b.name.as_str())
    }

    /// Whether two opaque values have the same underlying
    /// type, which is what `==` on opaque values can rely on
    /// only through a protocol witness.
    pub fn same_underlying15(&self, a: &OpaqueValue15, b: &OpaqueValue15) -> bool {
        a.opaque == b.opaque && a.branch == b.branch
    }
}

// ---------- Property wrapper storage ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrapperField15 {
    pub name: String,
    pub size: usize,
    pub alignment: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrapperLayout15 {
    pub offsets: Vec<(String, usize)>,
    pub size: usize,
    pub stride: usize,
    pub alignment: usize,
    pub reference_backed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WrapperError15 {
    UnknownWrapper(String),
    ReadOnly(String),
    NoProjectedValue(String),
    WrapperOnComputed(String),
}

#[derive(Debug, Clone)]
struct WrapperDef15 {
    fields: Vec<WrapperField15>,
    wrapped_settable: bool,
    has_projected: bool,
    reference_backed: bool,
    layout: WrapperLayout15,
}

/// Property wrapper storage. A wrapper's backing storage
/// (`_foo`) holds the wrapped value plus the wrapper's own
/// state fields; the layout places fields in declaration
/// order at their alignments. A reference-backed wrapper
/// stores one pointer and shares state across copies, while
/// a value wrapper copies its fields. Access through the
/// wrapped value runs the wrapper's get and set; a wrapper
/// whose wrapped value is get-only refuses sets. The
/// projected value (`$foo`) exists only when the wrapper
/// declares one. Wrappers cannot apply to computed
/// properties.
#[derive(Debug, Default)]
pub struct WrapperStorage15 {
    wrappers: HashMap<String, WrapperDef15>,
    /// instance id -> (wrapper name, wrapped value, projected
    /// emissions)
    instances: HashMap<u64, (String, u64, u64)>,
    next_instance: u64,
}

impl WrapperStorage15 {
    pub fn new15() -> Self {
        Self::default()
    }

    fn compute_layout15(fields: &[WrapperField15], reference_backed: bool) -> WrapperLayout15 {
        if reference_backed {
            return WrapperLayout15 {
                offsets: vec![("storage".to_string(), 0)],
                size: 8,
                stride: 8,
                alignment: 8,
                reference_backed: true,
            };
        }
        let mut offsets = Vec::new();
        let mut cursor = 0usize;
        let mut alignment = 1usize;
        for field in fields {
            alignment = alignment.max(field.alignment);
            cursor = cursor.div_ceil(field.alignment) * field.alignment;
            offsets.push((field.name.clone(), cursor));
            cursor += field.size;
        }
        let stride = cursor.div_ceil(alignment) * alignment;
        WrapperLayout15 {
            offsets,
            size: cursor,
            stride,
            alignment,
            reference_backed: false,
        }
    }

    pub fn define_wrapper15(
        &mut self,
        name: &str,
        fields: Vec<WrapperField15>,
        wrapped_settable: bool,
        has_projected: bool,
        reference_backed: bool,
    ) -> WrapperLayout15 {
        let layout = Self::compute_layout15(&fields, reference_backed);
        self.wrappers.insert(
            name.to_string(),
            WrapperDef15 {
                fields,
                wrapped_settable,
                has_projected,
                reference_backed,
                layout: layout.clone(),
            },
        );
        layout
    }

    pub fn layout15(&self, name: &str) -> Option<&WrapperLayout15> {
        self.wrappers.get(name).map(|w| &w.layout)
    }

    pub fn field_count15(&self, name: &str) -> Option<usize> {
        self.wrappers.get(name).map(|w| w.fields.len())
    }

    /// Initialize backing storage from a wrapped value, the
    /// `init(wrappedValue:)` path.
    pub fn init_wrapped15(
        &mut self,
        wrapper: &str,
        wrapped_value: u64,
        on_computed: bool,
    ) -> Result<u64, WrapperError15> {
        if on_computed {
            return Err(WrapperError15::WrapperOnComputed(wrapper.to_string()));
        }
        if !self.wrappers.contains_key(wrapper) {
            return Err(WrapperError15::UnknownWrapper(wrapper.to_string()));
        }
        self.next_instance += 1;
        let id = self.next_instance;
        self.instances
            .insert(id, (wrapper.to_string(), wrapped_value, 0));
        Ok(id)
    }

    pub fn get_wrapped15(&self, instance: u64) -> Option<u64> {
        self.instances.get(&instance).map(|(_, value, _)| *value)
    }

    /// Set through the wrapped value. A get-only wrapper
    /// refuses; a settable one stores and, when it has a
    /// projected publisher, emits.
    pub fn set_wrapped15(
        &mut self,
        instance: u64,
        value: u64,
    ) -> Result<(), WrapperError15> {
        let (wrapper, _, _) = self
            .instances
            .get(&instance)
            .cloned()
            .ok_or_else(|| WrapperError15::UnknownWrapper(instance.to_string()))?;
        let def = self
            .wrappers
            .get(&wrapper)
            .ok_or_else(|| WrapperError15::UnknownWrapper(wrapper.clone()))?;
        if !def.wrapped_settable {
            return Err(WrapperError15::ReadOnly(wrapper));
        }
        let has_projected = def.has_projected;
        let entry = self.instances.get_mut(&instance).expect("instance checked");
        entry.1 = value;
        if has_projected {
            entry.2 += 1;
        }
        Ok(())
    }

    /// Access the projected value (`$foo`): returns the
    /// number of emissions so far for publisher wrappers.
    pub fn projected_emissions15(&self, instance: u64) -> Result<u64, WrapperError15> {
        let (wrapper, _, emissions) = self
            .instances
            .get(&instance)
            .cloned()
            .ok_or_else(|| WrapperError15::UnknownWrapper(instance.to_string()))?;
        let def = self
            .wrappers
            .get(&wrapper)
            .ok_or_else(|| WrapperError15::UnknownWrapper(wrapper.clone()))?;
        if !def.has_projected {
            return Err(WrapperError15::NoProjectedValue(wrapper));
        }
        Ok(emissions)
    }

    /// Copy an instance: value wrappers copy their storage,
    /// reference-backed wrappers share it (same instance id
    /// semantics modeled by returning the same id).
    pub fn copy_instance15(&mut self, instance: u64) -> Result<u64, WrapperError15> {
        let (wrapper, value, emissions) = self
            .instances
            .get(&instance)
            .cloned()
            .ok_or_else(|| WrapperError15::UnknownWrapper(instance.to_string()))?;
        let reference_backed = self
            .wrappers
            .get(&wrapper)
            .map(|w| w.reference_backed)
            .unwrap_or(false);
        if reference_backed {
            return Ok(instance);
        }
        self.next_instance += 1;
        let id = self.next_instance;
        self.instances.insert(id, (wrapper, value, emissions));
        Ok(id)
    }
}

// ---------- Actor isolation checking ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation15 {
    /// Isolated to a specific actor instance.
    Actor(u32),
    /// Isolated to a global actor (MainActor and friends).
    GlobalActor(u32),
    Nonisolated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessVerdict15 {
    /// The access runs on the right executor.
    Allowed,
    /// The access must hop to the actor first (async).
    NeedsHop { to: Isolation15 },
    /// A synchronous access from the wrong executor.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendableVerdict15 {
    Sendable,
    /// A non-Sendable value created in the caller's region
    /// and not used after the send may cross.
    RegionIsolated,
    Refused,
}

#[derive(Debug, Clone)]
struct ActorState15 {
    executor: u64,
    fields: HashMap<String, u64>,
    version: u64,
    jobs: VecDeque<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActorStats15 {
    pub jobs_run: u64,
    pub hops: u64,
    pub refused_accesses: u64,
    pub reentrant_interleavings: u64,
    pub stale_resumptions: u64,
}

/// Actor isolation checking. Isolated state may be touched
/// synchronously only on the actor's executor; from
/// elsewhere the access needs an asynchronous hop, and a
/// synchronous attempt is refused. `assume_isolated15`
/// checks the executor token at runtime and refuses when it
/// does not match. Jobs run one at a time on the executor,
/// but a job that suspends lets the next job run
/// (reentrancy): a resumed job sees a bumped state version
/// when another job mutated state during its suspension.
/// Values crossing into an actor must be Sendable, or
/// region-isolated: created by the caller and unused after
/// the send.
#[derive(Debug, Default)]
pub struct ActorChecker15 {
    actors: HashMap<u32, ActorState15>,
    global_actors: HashMap<u32, u64>,
    next_job: u64,
    pub stats: ActorStats15,
}

impl ActorChecker15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn add_actor15(&mut self, actor: u32, executor: u64) {
        self.actors.insert(
            actor,
            ActorState15 {
                executor,
                fields: HashMap::new(),
                version: 0,
                jobs: VecDeque::new(),
            },
        );
    }

    pub fn add_global_actor15(&mut self, global: u32, executor: u64) {
        self.global_actors.insert(global, executor);
    }

    fn executor_for15(&self, isolation: Isolation15) -> Option<u64> {
        match isolation {
            Isolation15::Actor(id) => self.actors.get(&id).map(|a| a.executor),
            Isolation15::GlobalActor(id) => self.global_actors.get(&id).copied(),
            Isolation15::Nonisolated => None,
        }
    }

    /// Check an access to isolated state from `current`
    /// executor. Synchronous access requires already being
    /// on the right executor; asynchronous access may hop.
    pub fn check_access15(
        &mut self,
        isolation: Isolation15,
        current_executor: u64,
        synchronous: bool,
    ) -> AccessVerdict15 {
        match isolation {
            Isolation15::Nonisolated => AccessVerdict15::Allowed,
            _ => match self.executor_for15(isolation) {
                Some(executor) if executor == current_executor => AccessVerdict15::Allowed,
                Some(_) if synchronous => {
                    self.stats.refused_accesses += 1;
                    AccessVerdict15::Refused
                }
                Some(_) => {
                    self.stats.hops += 1;
                    AccessVerdict15::NeedsHop { to: isolation }
                }
                None => {
                    self.stats.refused_accesses += 1;
                    AccessVerdict15::Refused
                }
            },
        }
    }

    /// `assumeIsolated`: the caller claims to be on the
    /// actor's executor; the token check decides.
    pub fn assume_isolated15(&mut self, actor: u32, executor_token: u64) -> bool {
        let ok = self
            .actors
            .get(&actor)
            .map(|a| a.executor == executor_token)
            .unwrap_or(false);
        if !ok {
            self.stats.refused_accesses += 1;
        }
        ok
    }

    pub fn check_sendable15(
        &self,
        sendable: bool,
        created_in_caller_region: bool,
        used_after_send: bool,
    ) -> SendableVerdict15 {
        if sendable {
            SendableVerdict15::Sendable
        } else if created_in_caller_region && !used_after_send {
            SendableVerdict15::RegionIsolated
        } else {
            SendableVerdict15::Refused
        }
    }

    /// Enqueue a job on an actor; returns the job id and the
    /// state version the job will observe at its first
    /// suspension point.
    pub fn enqueue_job15(&mut self, actor: u32) -> Option<(u64, u64)> {
        self.next_job += 1;
        let job = self.next_job;
        let state = self.actors.get_mut(&actor)?;
        state.jobs.push_back(job);
        Some((job, state.version))
    }

    /// Run the head job until it suspends or finishes. A
    /// suspending job leaves the executor so the next job
    /// runs; the suspended job resumes later and observes
    /// whether the state version moved under it.
    pub fn run_job15(
        &mut self,
        actor: u32,
        suspends: bool,
        mutation: Option<(&str, u64)>,
    ) -> Option<JobOutcome15> {
        let state = self.actors.get_mut(&actor)?;
        let job = state.jobs.pop_front()?;
        let observed_version = state.version;
        if let Some((field, value)) = mutation {
            state.fields.insert(field.to_string(), value);
            state.version += 1;
        }
        self.stats.jobs_run += 1;
        if suspends {
            state.jobs.push_back(job);
            Some(JobOutcome15::Suspended {
                job,
                observed_version,
            })
        } else {
            Some(JobOutcome15::Finished { job })
        }
    }

    /// Resume a suspended job: reports whether the state
    /// version changed while it was suspended (reentrancy
    /// made visible).
    pub fn resume_job15(
        &mut self,
        actor: u32,
        job: u64,
        observed_version: u64,
    ) -> Option<JobOutcome15> {
        let state = self.actors.get_mut(&actor)?;
        let position = state.jobs.iter().position(|j| *j == job)?;
        state.jobs.remove(position);
        let stale = state.version != observed_version;
        if stale {
            self.stats.stale_resumptions += 1;
            self.stats.reentrant_interleavings += 1;
        }
        self.stats.jobs_run += 1;
        Some(JobOutcome15::Resumed { job, stale })
    }

    pub fn field15(&self, actor: u32, field: &str) -> Option<u64> {
        self.actors.get(&actor).and_then(|a| a.fields.get(field).copied())
    }

    pub fn version15(&self, actor: u32) -> Option<u64> {
        self.actors.get(&actor).map(|a| a.version)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobOutcome15 {
    Finished { job: u64 },
    Suspended { job: u64, observed_version: u64 },
    Resumed { job: u64, stale: bool },
}

// ---------- Distributed actor identity ----------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DistributedId15 {
    pub system: u32,
    pub actor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DistributedError15 {
    UnknownSystem(u32),
    DuplicateId(DistributedId15),
    UnknownActor(DistributedId15),
    Resigned(DistributedId15),
    NonCodableArgument(String),
    RemoteFailure,
}

#[derive(Debug, Clone)]
struct DistributedActor15 {
    local: bool,
    resigned: bool,
    calls: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DistributedStats15 {
    pub local_calls: u64,
    pub remote_calls: u64,
    pub serialization_refusals: u64,
    pub resigned_refusals: u64,
}

/// Distributed actor identity. An actor is identified by
/// its actor system plus a system-assigned id; identity
/// equality is by that pair, never by object identity. Ids
/// are monotonic per system and are never reused, even
/// after an actor resigns. Remote calls serialize their
/// arguments, so every argument type must be registered
/// Codable; a non-Codable argument refuses the call before
/// anything is sent. Calls to a resigned actor fail.
/// `when_local15` runs its body only for local actors.
#[derive(Debug, Default)]
pub struct DistributedActors15 {
    systems: HashSet<u32>,
    actors: HashMap<DistributedId15, DistributedActor15>,
    next_id: HashMap<u32, u64>,
    codable_types: HashSet<String>,
    fail_next_remote: bool,
    pub stats: DistributedStats15,
}

impl DistributedActors15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn add_system15(&mut self, system: u32) {
        self.systems.insert(system);
    }

    pub fn register_codable15(&mut self, type_name: &str) {
        self.codable_types.insert(type_name.to_string());
    }

    pub fn create_actor15(
        &mut self,
        system: u32,
        local: bool,
    ) -> Result<DistributedId15, DistributedError15> {
        if !self.systems.contains(&system) {
            return Err(DistributedError15::UnknownSystem(system));
        }
        let next = self.next_id.entry(system).or_insert(0);
        *next += 1;
        let id = DistributedId15 {
            system,
            actor: *next,
        };
        self.actors.insert(
            id.clone(),
            DistributedActor15 {
                local,
                resigned: false,
                calls: 0,
            },
        );
        Ok(id)
    }

    /// Register an actor under a caller-chosen id, as a
    /// remote system announcing an existing actor would.
    /// Duplicate ids and ids of resigned actors are refused.
    pub fn register_actor15(
        &mut self,
        id: DistributedId15,
        local: bool,
    ) -> Result<(), DistributedError15> {
        if !self.systems.contains(&id.system) {
            return Err(DistributedError15::UnknownSystem(id.system));
        }
        if self.actors.contains_key(&id) {
            return Err(DistributedError15::DuplicateId(id));
        }
        self.actors.insert(
            id,
            DistributedActor15 {
                local,
                resigned: false,
                calls: 0,
            },
        );
        Ok(())
    }

    pub fn resign15(&mut self, id: &DistributedId15) -> Result<(), DistributedError15> {
        let actor = self
            .actors
            .get_mut(id)
            .ok_or_else(|| DistributedError15::UnknownActor(id.clone()))?;
        actor.resigned = true;
        Ok(())
    }

    pub fn is_local15(&self, id: &DistributedId15) -> Option<bool> {
        self.actors.get(id).map(|a| a.local)
    }

    pub fn call_count15(&self, id: &DistributedId15) -> Option<u64> {
        self.actors.get(id).map(|a| a.calls)
    }

    pub fn fail_next_remote15(&mut self) {
        self.fail_next_remote = true;
    }

    /// Call a distributed method. Local actors run directly;
    /// remote actors serialize, so argument types must be
    /// Codable and an injected transport failure surfaces as
    /// `RemoteFailure`.
    pub fn call15(
        &mut self,
        id: &DistributedId15,
        arg_types: &[&str],
    ) -> Result<u64, DistributedError15> {
        let (local, resigned) = {
            let actor = self
                .actors
                .get(id)
                .ok_or_else(|| DistributedError15::UnknownActor(id.clone()))?;
            (actor.local, actor.resigned)
        };
        if resigned {
            self.stats.resigned_refusals += 1;
            return Err(DistributedError15::Resigned(id.clone()));
        }
        if !local {
            for arg in arg_types {
                if !self.codable_types.contains(*arg) {
                    self.stats.serialization_refusals += 1;
                    return Err(DistributedError15::NonCodableArgument(
                        arg.to_string(),
                    ));
                }
            }
            if self.fail_next_remote {
                self.fail_next_remote = false;
                return Err(DistributedError15::RemoteFailure);
            }
            self.stats.remote_calls += 1;
        } else {
            self.stats.local_calls += 1;
        }
        let actor = self.actors.get_mut(id).expect("actor checked");
        actor.calls += 1;
        Ok(actor.calls)
    }

    /// `whenLocal`: run the body only when the actor is
    /// local; remote actors skip it.
    pub fn when_local15<T>(
        &self,
        id: &DistributedId15,
        body: impl FnOnce() -> T,
    ) -> Option<T> {
        match self.actors.get(id) {
            Some(actor) if actor.local && !actor.resigned => Some(body()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn underlying15(name: &str, size: usize, xi: u32) -> UnderlyingType15 {
        UnderlyingType15 {
            name: name.to_string(),
            size,
            stride: size,
            alignment: 8,
            extra_inhabitants: xi,
            pod: true,
        }
    }

    #[test]
    fn single_branch_opaque_layout_is_underlying_layout() {
        let mut registry = OpaqueRegistry15::new15();
        let layout = registry
            .register15(
                "SomeView",
                vec![underlying15("Text", 16, 0)],
                vec![("View".into(), 7)],
            )
            .unwrap();
        assert_eq!(layout.size, 16);
        assert_eq!(layout.stride, 16);
        assert_eq!(layout.tag_bytes, 0);
        assert_eq!(layout.underlying_count, 1);
        assert!(layout.pod);
    }

    #[test]
    fn conditional_opaque_spends_tag_without_extra_inhabitants() {
        let mut registry = OpaqueRegistry15::new15();
        let layout = registry
            .register15(
                "Conditional",
                vec![underlying15("A", 8, 0), underlying15("B", 24, 0)],
                vec![("View".into(), 7)],
            )
            .unwrap();
        assert_eq!(layout.size, 25);
        assert_eq!(layout.tag_bytes, 1);
        assert_eq!(layout.stride, 32);
        // With enough extra inhabitants the tag is free.
        let layout = registry
            .register15(
                "ConditionalXi",
                vec![underlying15("A", 8, 4), underlying15("B", 24, 4)],
                vec![("View".into(), 7)],
            )
            .unwrap();
        assert_eq!(layout.tag_bytes, 0);
        assert_eq!(layout.size, 24);
    }

    #[test]
    fn opaque_projection_uses_constraint_witnesses() {
        let mut registry = OpaqueRegistry15::new15();
        registry
            .register15(
                "SomeView",
                vec![underlying15("Text", 16, 0), underlying15("Image", 16, 0)],
                vec![("View".into(), 7), ("Equatable".into(), 9)],
            )
            .unwrap();
        let value = registry.make_value15("SomeView", 1, 55).unwrap();
        assert_eq!(registry.project15(&value, "View").unwrap(), 7);
        assert_eq!(registry.project15(&value, "Equatable").unwrap(), 9);
        assert!(matches!(
            registry.project15(&value, "Sendable"),
            Err(OpaqueError15::UnknownProtocol { .. })
        ));
        assert_eq!(registry.underlying_name15(&value), Some("Image"));
        let other = registry.make_value15("SomeView", 0, 55).unwrap();
        assert!(!registry.same_underlying15(&value, &other));
        assert!(matches!(
            registry.make_value15("SomeView", 2, 0),
            Err(OpaqueError15::BranchOutOfRange { .. })
        ));
    }

    #[test]
    fn opaque_layout_change_is_abi_break() {
        let mut registry = OpaqueRegistry15::new15();
        registry
            .register15("SomeView", vec![underlying15("Text", 16, 0)], vec![])
            .unwrap();
        assert!(matches!(
            registry.register15("SomeView", vec![underlying15("Text", 24, 0)], vec![]),
            Err(OpaqueError15::LayoutChanged { old: 16, new: 24, .. })
        ));
        // Same size re-registration is fine.
        assert!(registry
            .register15("SomeView", vec![underlying15("Label", 16, 0)], vec![])
            .is_ok());
        assert!(matches!(
            registry.make_value15("Nope", 0, 0),
            Err(OpaqueError15::UnknownOpaque(_))
        ));
    }

    fn field15(name: &str, size: usize, alignment: usize) -> WrapperField15 {
        WrapperField15 {
            name: name.to_string(),
            size,
            alignment,
        }
    }

    #[test]
    fn wrapper_layout_places_fields_with_padding() {
        let mut storage = WrapperStorage15::new15();
        let layout = storage.define_wrapper15(
            "Clamped",
            vec![
                field15("wrappedValue", 8, 8),
                field15("lower", 8, 8),
                field15("upper", 8, 8),
                field15("tag", 1, 1),
            ],
            true,
            false,
            false,
        );
        assert_eq!(layout.offsets[0], ("wrappedValue".to_string(), 0));
        assert_eq!(layout.offsets[3], ("tag".to_string(), 24));
        assert_eq!(layout.size, 25);
        assert_eq!(layout.stride, 32);
        assert_eq!(storage.field_count15("Clamped"), Some(4));
        assert_eq!(storage.layout15("Clamped").unwrap().alignment, 8);
    }

    #[test]
    fn reference_backed_wrapper_is_one_pointer() {
        let mut storage = WrapperStorage15::new15();
        let layout = storage.define_wrapper15(
            "Boxed",
            vec![field15("wrappedValue", 8, 8), field15("state", 64, 8)],
            true,
            false,
            true,
        );
        assert_eq!(layout.size, 8);
        assert!(layout.reference_backed);
        let instance = storage.init_wrapped15("Boxed", 5, false).unwrap();
        let copy = storage.copy_instance15(instance).unwrap();
        assert_eq!(copy, instance);
    }

    #[test]
    fn wrapped_access_and_projected_emissions() {
        let mut storage = WrapperStorage15::new15();
        storage.define_wrapper15(
            "Published",
            vec![field15("wrappedValue", 8, 8)],
            true,
            true,
            false,
        );
        let instance = storage.init_wrapped15("Published", 1, false).unwrap();
        assert_eq!(storage.get_wrapped15(instance), Some(1));
        storage.set_wrapped15(instance, 2).unwrap();
        storage.set_wrapped15(instance, 3).unwrap();
        assert_eq!(storage.get_wrapped15(instance), Some(3));
        assert_eq!(storage.projected_emissions15(instance).unwrap(), 2);
        // A value-wrapper copy is independent.
        let copy = storage.copy_instance15(instance).unwrap();
        assert_ne!(copy, instance);
        storage.set_wrapped15(copy, 9).unwrap();
        assert_eq!(storage.get_wrapped15(instance), Some(3));
    }

    #[test]
    fn readonly_wrapper_and_computed_refusals() {
        let mut storage = WrapperStorage15::new15();
        storage.define_wrapper15(
            "ReadOnly",
            vec![field15("wrappedValue", 8, 8)],
            false,
            false,
            false,
        );
        let instance = storage.init_wrapped15("ReadOnly", 1, false).unwrap();
        assert!(matches!(
            storage.set_wrapped15(instance, 2),
            Err(WrapperError15::ReadOnly(_))
        ));
        assert!(matches!(
            storage.projected_emissions15(instance),
            Err(WrapperError15::NoProjectedValue(_))
        ));
        assert!(matches!(
            storage.init_wrapped15("ReadOnly", 1, true),
            Err(WrapperError15::WrapperOnComputed(_))
        ));
        assert!(matches!(
            storage.init_wrapped15("Nope", 1, false),
            Err(WrapperError15::UnknownWrapper(_))
        ));
    }

    #[test]
    fn isolation_check_allows_hops_and_refuses() {
        let mut checker = ActorChecker15::new15();
        checker.add_actor15(1, 100);
        checker.add_global_actor15(2, 200);
        assert_eq!(
            checker.check_access15(Isolation15::Actor(1), 100, true),
            AccessVerdict15::Allowed
        );
        assert_eq!(
            checker.check_access15(Isolation15::Actor(1), 999, true),
            AccessVerdict15::Refused
        );
        assert_eq!(
            checker.check_access15(Isolation15::Actor(1), 999, false),
            AccessVerdict15::NeedsHop {
                to: Isolation15::Actor(1)
            }
        );
        assert_eq!(
            checker.check_access15(Isolation15::GlobalActor(2), 200, true),
            AccessVerdict15::Allowed
        );
        assert_eq!(
            checker.check_access15(Isolation15::Nonisolated, 999, true),
            AccessVerdict15::Allowed
        );
        assert_eq!(checker.stats.hops, 1);
        assert_eq!(checker.stats.refused_accesses, 1);
    }

    #[test]
    fn assume_isolated_checks_executor_token() {
        let mut checker = ActorChecker15::new15();
        checker.add_actor15(1, 100);
        assert!(checker.assume_isolated15(1, 100));
        assert!(!checker.assume_isolated15(1, 999));
        assert!(!checker.assume_isolated15(77, 100));
        assert_eq!(checker.stats.refused_accesses, 2);
    }

    #[test]
    fn sendable_and_region_isolation_verdicts() {
        let checker = ActorChecker15::new15();
        assert_eq!(checker.check_sendable15(true, false, true), SendableVerdict15::Sendable);
        assert_eq!(
            checker.check_sendable15(false, true, false),
            SendableVerdict15::RegionIsolated
        );
        assert_eq!(checker.check_sendable15(false, true, true), SendableVerdict15::Refused);
        assert_eq!(checker.check_sendable15(false, false, false), SendableVerdict15::Refused);
    }

    #[test]
    fn reentrancy_makes_resumption_stale() {
        let mut checker = ActorChecker15::new15();
        checker.add_actor15(1, 100);
        let (job_a, version_a) = checker.enqueue_job15(1).unwrap();
        let (job_b, _) = checker.enqueue_job15(1).unwrap();
        // Job A suspends; job B runs and mutates state.
        assert_eq!(
            checker.run_job15(1, true, None),
            Some(JobOutcome15::Suspended {
                job: job_a,
                observed_version: version_a
            })
        );
        assert_eq!(
            checker.run_job15(1, false, Some(("count", 1))),
            Some(JobOutcome15::Finished { job: job_b })
        );
        assert_eq!(checker.field15(1, "count"), Some(1));
        assert_eq!(checker.version15(1), Some(1));
        assert_eq!(
            checker.resume_job15(1, job_a, version_a),
            Some(JobOutcome15::Resumed {
                job: job_a,
                stale: true
            })
        );
        assert_eq!(checker.stats.stale_resumptions, 1);
        assert_eq!(checker.stats.reentrant_interleavings, 1);
    }

    #[test]
    fn jobs_run_in_enqueue_order_without_suspension() {
        let mut checker = ActorChecker15::new15();
        checker.add_actor15(1, 100);
        let (job_a, _) = checker.enqueue_job15(1).unwrap();
        let (job_b, _) = checker.enqueue_job15(1).unwrap();
        assert_eq!(checker.run_job15(1, false, None), Some(JobOutcome15::Finished { job: job_a }));
        assert_eq!(checker.run_job15(1, false, None), Some(JobOutcome15::Finished { job: job_b }));
        assert_eq!(checker.run_job15(1, false, None), None);
        assert_eq!(checker.stats.jobs_run, 2);
    }

    #[test]
    fn distributed_identity_is_system_plus_id() {
        let mut actors = DistributedActors15::new15();
        actors.add_system15(1);
        actors.add_system15(2);
        let a = actors.create_actor15(1, true).unwrap();
        let b = actors.create_actor15(2, true).unwrap();
        assert_eq!(a.actor, 1);
        assert_eq!(b.actor, 1);
        assert_ne!(a, b);
        assert_eq!(actors.is_local15(&a), Some(true));
        assert!(matches!(
            actors.create_actor15(99, true),
            Err(DistributedError15::UnknownSystem(99))
        ));
        assert!(matches!(
            actors.register_actor15(a.clone(), true),
            Err(DistributedError15::DuplicateId(_))
        ));
    }

    #[test]
    fn remote_calls_require_codable_arguments() {
        let mut actors = DistributedActors15::new15();
        actors.add_system15(1);
        actors.register_codable15("Int");
        let remote = actors.create_actor15(1, false).unwrap();
        assert_eq!(actors.call15(&remote, &["Int"]).unwrap(), 1);
        assert!(matches!(
            actors.call15(&remote, &["Closure"]),
            Err(DistributedError15::NonCodableArgument(_))
        ));
        assert_eq!(actors.stats.serialization_refusals, 1);
        assert_eq!(actors.stats.remote_calls, 1);
        // Local calls skip serialization entirely.
        let local = actors.create_actor15(1, true).unwrap();
        assert_eq!(actors.call15(&local, &["Closure"]).unwrap(), 1);
        assert_eq!(actors.stats.local_calls, 1);
        assert_eq!(actors.call_count15(&remote), Some(1));
    }

    #[test]
    fn resigned_actor_refuses_calls_and_id_is_not_reused() {
        let mut actors = DistributedActors15::new15();
        actors.add_system15(1);
        let actor = actors.create_actor15(1, false).unwrap();
        actors.resign15(&actor).unwrap();
        assert!(matches!(
            actors.call15(&actor, &[]),
            Err(DistributedError15::Resigned(_))
        ));
        assert!(matches!(
            actors.register_actor15(actor.clone(), false),
            Err(DistributedError15::DuplicateId(_))
        ));
        let next = actors.create_actor15(1, false).unwrap();
        assert_eq!(next.actor, actor.actor + 1);
        assert_eq!(actors.stats.resigned_refusals, 1);
        assert!(matches!(
            actors.call15(
                &DistributedId15 {
                    system: 1,
                    actor: 999
                },
                &[]
            ),
            Err(DistributedError15::UnknownActor(_))
        ));
    }

    #[test]
    fn remote_failure_and_when_local() {
        let mut actors = DistributedActors15::new15();
        actors.add_system15(1);
        let remote = actors.create_actor15(1, false).unwrap();
        let local = actors.create_actor15(1, true).unwrap();
        actors.fail_next_remote15();
        assert!(matches!(
            actors.call15(&remote, &[]),
            Err(DistributedError15::RemoteFailure)
        ));
        assert_eq!(actors.call15(&remote, &[]).unwrap(), 1);
        assert_eq!(actors.when_local15(&local, || 42), Some(42));
        assert_eq!(actors.when_local15(&remote, || 42), None);
    }
}
