//! Mach port rights, sets, attributes, and notifications.
//!
//! Milestone 51. The trap numbers are the real ones from
//! `osfmk/kern/syscall_sw.c`, rel/xnu-8796: a Mach trap number
//! is the negative of its index in `mach_trap_table`. The new
//! traps in this round are mod_refs -19, move_member -20,
//! insert_right -21, insert_member -22, extract_member -23,
//! construct -24, destruct -25, get_attributes -40, and
//! request_notification -77. Allocate -16 and deallocate -18
//! were already in the table.
//!
//! Three operations the milestone names are NOT traps in real
//! XNU: `mach_port_extract_right`, `mach_port_destroy`, and
//! `mach_port_set_attributes` are MIG routines that run over
//! `mach_msg`, so they have no trap number. They are
//! implemented here as registry operations, and `mach_trap`
//! rejects them with `NotImplemented` instead of inventing a
//! number.
//!
//! The registry is the rights side of the ports
//! `DarwinLayer` already allocates for message queues: a port
//! holds a set of rights with refcounts, an optional port-set
//! membership, attributes, and a context value. Notification
//! requests are recorded and delivered (into a log the host
//! reads) when the port dies.

use std::collections::HashMap;
use std::fmt;

/// A Mach port right, from `mach/port.h`. The number is the
/// `mach_port_right_t` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MachRight {
    Send = 0,
    Receive = 1,
    SendOnce = 2,
    PortSet = 3,
    DeadName = 4,
}

impl MachRight {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Send),
            1 => Some(Self::Receive),
            2 => Some(Self::SendOnce),
            3 => Some(Self::PortSet),
            4 => Some(Self::DeadName),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Receive => "receive",
            Self::SendOnce => "send-once",
            Self::PortSet => "port-set",
            Self::DeadName => "dead-name",
        }
    }
}

/// `MACH_PORT_NULL` / `MACH_PORT_DEAD` (`mach/port.h`).
pub const MACH_PORT_NULL: u32 = 0;
pub const MACH_PORT_DEAD: u32 = u32::MAX;

/// Notification kinds (`mach/notify.h` msgids).
pub const MACH_NOTIFY_PORT_DELETED: u32 = 65;
pub const MACH_NOTIFY_SEND_POSSIBLE: u32 = 66;
pub const MACH_NOTIFY_PORT_DESTROYED: u32 = 69;
pub const MACH_NOTIFY_NO_SENDERS: u32 = 70;
pub const MACH_NOTIFY_SEND_ONCE: u32 = 71;
pub const MACH_NOTIFY_DEAD_NAME: u32 = 72;

/// `mach_port_type_t` bits (`mach/port.h`).
pub const MACH_PORT_TYPE_SEND: u32 = 0x0001_0000;
pub const MACH_PORT_TYPE_RECEIVE: u32 = 0x0002_0000;
pub const MACH_PORT_TYPE_SEND_ONCE: u32 = 0x0004_0000;
pub const MACH_PORT_TYPE_PORT_SET: u32 = 0x0008_0000;
pub const MACH_PORT_TYPE_DEAD_NAME: u32 = 0x0010_0000;

/// `mach_port_get_attributes` flavors, from `mach/port.h`.
pub const MACH_PORT_LIMITS_INFO: u32 = 0;
pub const MACH_PORT_RECEIVE_STATUS: u32 = 1;
pub const MACH_PORT_DNREQUESTS_INFO: u32 = 2;

/// `kern_return_t` values (`mach/kern_return.h`) for the
/// answers this registry produces. The XNU answers were
/// pinned by the round 19 ABI oracle
/// (`docs/reference/idroid.md`): inserting a set member
/// twice is `KERN_ALREADY_IN_SET`, inserting into a name
/// that is not a set is `KERN_INVALID_RIGHT`, a dead-name
/// request on a dead name is `KERN_INVALID_ARGUMENT`.
pub const KERN_SUCCESS: u32 = 0;
pub const KERN_INVALID_ARGUMENT: u32 = 4;
pub const KERN_ALREADY_IN_SET: u32 = 11;
pub const KERN_NOT_IN_SET: u32 = 12;
pub const KERN_NAME_EXISTS: u32 = 13;
pub const KERN_INVALID_NAME: u32 = 15;
pub const KERN_INVALID_RIGHT: u32 = 17;
pub const KERN_INVALID_CAPABILITY: u32 = 20;
pub const KERN_RIGHT_EXISTS: u32 = 21;
pub const KERN_NOT_WAITING: u32 = 48;
pub const KERN_OPERATION_TIMED_OUT: u32 = 49;

/// Attributes of one port. `qlimit` is the message queue limit
/// (receive status reports it too); `msgcount` is the queued
/// message count; `sorights` counts send-once rights outstanding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MachPortAttributes {
    pub qlimit: u32,
    pub msgcount: u32,
    pub sorights: u32,
    pub make_send_count: u32,
    pub make_send_once_count: u32,
}

impl Default for MachPortAttributes {
    fn default() -> Self {
        Self {
            qlimit: 5,
            msgcount: 0,
            sorights: 0,
            make_send_count: 0,
            make_send_once_count: 0,
        }
    }
}

/// One notification request: when `port` dies, `msgid` is
/// delivered to `sync_port`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationRequest {
    pub port: u32,
    pub msgid: i32,
    pub sync_port: u32,
    pub notify_type: u32,
    /// The `sync` value the request carried.
    pub sync: u32,
    /// Dead-name detection armed with this request (a
    /// send-possible request made with `sync == 0`): the
    /// port dying delivers dead-name to `sync_port`.
    pub dn_notify: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachPortError {
    UnknownPort(u32),
    RightNotHeld { port: u32, right: MachRight },
    RightAlreadyHeld { port: u32, right: MachRight },
    RefcountUnderflow { port: u32, right: MachRight },
    NotAPortSet(u32),
    InvalidRight(u32),
    PortAlreadyRegistered(u32),
    /// `mach_port_insert_member` on a port already in a
    /// set: membership is exclusive and insert never
    /// moves, so XNU answers `KERN_ALREADY_IN_SET`.
    AlreadyInSet { port: u32, set: u32 },
    /// `mach_port_extract_member` on a port that is not
    /// a member of the named set: `KERN_NOT_IN_SET`.
    NotInSet { port: u32, set: u32 },
    /// A request XNU refuses as `KERN_INVALID_ARGUMENT`,
    /// e.g. a dead-name notification on a dead name.
    InvalidArgument,
}

impl MachPortError {
    /// The `kern_return_t` XNU answers for this error.
    pub fn kern_return(&self) -> u32 {
        match self {
            Self::UnknownPort(_) => KERN_INVALID_NAME,
            Self::RightNotHeld { .. } => KERN_INVALID_RIGHT,
            Self::RightAlreadyHeld { .. } => KERN_RIGHT_EXISTS,
            Self::RefcountUnderflow { .. } => KERN_INVALID_RIGHT,
            // Inserting into a name that is not a set is
            // `KERN_INVALID_RIGHT` (round 19 oracle).
            Self::NotAPortSet(_) => KERN_INVALID_RIGHT,
            Self::InvalidRight(_) => KERN_INVALID_RIGHT,
            Self::PortAlreadyRegistered(_) => KERN_NAME_EXISTS,
            Self::AlreadyInSet { .. } => KERN_ALREADY_IN_SET,
            Self::NotInSet { .. } => KERN_NOT_IN_SET,
            Self::InvalidArgument => KERN_INVALID_ARGUMENT,
        }
    }
}

impl fmt::Display for MachPortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPort(p) => write!(f, "unknown Mach port {p}"),
            Self::RightNotHeld { port, right } => {
                write!(f, "port {port} does not hold a {} right", right.name())
            }
            Self::RightAlreadyHeld { port, right } => {
                write!(f, "port {port} already holds a {} right", right.name())
            }
            Self::RefcountUnderflow { port, right } => {
                write!(f, "port {port} {} right refcount underflow", right.name())
            }
            Self::NotAPortSet(p) => write!(f, "port {p} is not a port set"),
            Self::InvalidRight(r) => write!(f, "invalid Mach port right {r}"),
            Self::PortAlreadyRegistered(p) => {
                write!(f, "Mach port {p} is already registered")
            }
            Self::AlreadyInSet { port, set } => {
                write!(f, "port {port} is already in port set {set}")
            }
            Self::NotInSet { port, set } => {
                write!(f, "port {port} is not in port set {set}")
            }
            Self::InvalidArgument => write!(f, "invalid argument")
        }
    }
}

impl std::error::Error for MachPortError {}

/// What a port name holds, for the semaphore
/// signal/wait classification (see
/// `MachPortRegistry::classify_name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameKind {
    /// No such name, `MACH_PORT_NULL`, or a dead name:
    /// `KERN_INVALID_NAME`.
    DeadOrNone,
    /// A receive right alone, or a port set:
    /// `KERN_INVALID_RIGHT`.
    ReceiveOrSet,
    /// A send or send-once right to something that is
    /// not a semaphore: `KERN_INVALID_CAPABILITY`.
    SendToOther,
}

impl NameKind {
    /// The `kern_return_t` for signalling or waiting a
    /// name of this kind that holds no semaphore.
    pub fn kern_return(&self) -> u32 {
        match self {
            Self::DeadOrNone => KERN_INVALID_NAME,
            Self::ReceiveOrSet => KERN_INVALID_RIGHT,
            Self::SendToOther => KERN_INVALID_CAPABILITY,
        }
    }
}

#[derive(Debug)]
struct PortRecord {
    rights: HashMap<MachRight, u32>,
    attributes: MachPortAttributes,
    context: u64,
    /// The port set this port is a member of, if any.
    set: Option<u32>,
}

/// The rights side of the Mach port namespace: rights with
/// refcounts, port sets, attributes, contexts, and notification
/// requests. Message queues live in `DarwinLayer`; this table
/// tracks what the task is allowed to do with each port.
#[derive(Debug, Default)]
pub struct MachPortRegistry {
    next_port: u32,
    ports: HashMap<u32, PortRecord>,
    /// Port sets: set port name -> member port names.
    sets: HashMap<u32, Vec<u32>>,
    notifications: Vec<NotificationRequest>,
    /// Notifications fired when a port died, in order.
    delivered: Vec<NotificationRequest>,
    /// Human-readable log of operations, for tests and the host.
    log: Vec<String>,
}

impl MachPortRegistry {
    pub fn new() -> Self {
        Self {
            next_port: 1,
            ..Default::default()
        }
    }

    /// How many ports are registered.
    pub fn port_count(&self) -> usize {
        self.ports.len()
    }

    /// Whether the port is registered.
    pub fn is_allocated(&self, port: u32) -> bool {
        self.ports.contains_key(&port)
    }

    /// Operation log, in order.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    /// Notification requests still waiting for their port to die.
    pub fn notifications(&self) -> &[NotificationRequest] {
        &self.notifications
    }

    /// Notifications delivered when a port died, in order.
    pub fn delivered(&self) -> &[NotificationRequest] {
        &self.delivered
    }

    /// Rights a port holds, with refcounts.
    pub fn rights(&self, port: u32) -> Option<HashMap<MachRight, u32>> {
        self.ports.get(&port).map(|r| r.rights.clone())
    }

    /// The port set a port is a member of, if any.
    /// Membership is a yes/no fact (`mps_pset` reports
    /// membership, not a count): a port is in at most
    /// one set.
    pub fn member_of(&self, port: u32) -> Option<u32> {
        self.ports.get(&port).and_then(|r| r.set)
    }

    /// Whether `port` is a member of `set`.
    pub fn is_member(&self, port: u32, set: u32) -> bool {
        self.member_of(port) == Some(set)
    }

    /// Whether a name is a dead name: `MACH_PORT_DEAD`,
    /// or a registered name holding no rights.
    pub fn is_dead_name(&self, port: u32) -> bool {
        port == MACH_PORT_DEAD
            || self
                .ports
                .get(&port)
                .is_some_and(|r| r.rights.is_empty())
    }

    /// What a name holds, classified the way XNU
    /// classifies a name that holds no semaphore when
    /// it is signalled or waited (round 19 oracle):
    /// nothing or a dead name, a receive right alone
    /// or a port set, or a send right to something
    /// else. A send or send-once right dominates: a
    /// name holding one is a send right to something
    /// else even when it also holds receive.
    pub fn classify_name(&self, port: u32) -> NameKind {
        if port == MACH_PORT_NULL || self.is_dead_name(port) {
            return NameKind::DeadOrNone;
        }
        let Some(record) = self.ports.get(&port) else {
            return NameKind::DeadOrNone;
        };
        if record.rights.contains_key(&MachRight::Send)
            || record.rights.contains_key(&MachRight::SendOnce)
        {
            return NameKind::SendToOther;
        }
        if record.rights.contains_key(&MachRight::DeadName) {
            return NameKind::DeadOrNone;
        }
        // Receive alone, or a port set.
        NameKind::ReceiveOrSet
    }

    /// Members of a port set, in current service order.
    /// Receiving through the set rotates the served member to
    /// the back (see `rotate_to_back`), so this is not pure
    /// insertion order once receives happen.
    pub fn set_members(&self, set: u32) -> Option<Vec<u32>> {
        self.sets.get(&set).cloned()
    }

    /// Whether `port` names a port set.
    pub fn is_set(&self, port: u32) -> bool {
        self.sets.contains_key(&port)
    }

    /// Move a set member to the back of the set's service
    /// order. A receive through a port set serves the first
    /// member with a queued message, then that member goes to
    /// the back of the line: the kernel's machport filter
    /// receives by the same routine as a direct receive
    /// (`filt_machportprocess`), so a busy port cannot starve
    /// its set-mates. Oracle: docs/reference/ipswrun.md,
    /// round 10 update.
    pub fn rotate_to_back(&mut self, set: u32, port: u32) -> Result<(), MachPortError> {
        let members = self
            .sets
            .get_mut(&set)
            .ok_or(MachPortError::NotAPortSet(set))?;
        let pos = members
            .iter()
            .position(|m| *m == port)
            .ok_or(MachPortError::InvalidRight(set))?;
        let member = members.remove(pos);
        members.push(member);
        self.log.push(format!("rotate_to_back {port} in set {set}"));
        Ok(())
    }

    /// Context value stored on a port by `construct`.
    pub fn context(&self, port: u32) -> Option<u64> {
        self.ports.get(&port).map(|r| r.context)
    }

    fn record(&mut self, port: u32) -> Result<&mut PortRecord, MachPortError> {
        self.ports
            .get_mut(&port)
            .ok_or(MachPortError::UnknownPort(port))
    }

    /// Register a port allocated elsewhere (by `DarwinLayer`,
    /// which owns the message queues) with a receive right.
    pub fn register(&mut self, port: u32) -> Result<(), MachPortError> {
        if self.ports.contains_key(&port) {
            return Err(MachPortError::PortAlreadyRegistered(port));
        }
        let mut rights = HashMap::new();
        rights.insert(MachRight::Receive, 1);
        self.ports.insert(
            port,
            PortRecord {
                rights,
                attributes: MachPortAttributes::default(),
                context: 0,
                set: None,
            },
        );
        if port >= self.next_port {
            self.next_port = port + 1;
        }
        self.log.push(format!("register {port}"));
        Ok(())
    }

    /// Allocate a fresh port with a receive right.
    pub fn allocate(&mut self) -> u32 {
        let port = self.next_port;
        self.next_port += 1;
        // The number is fresh, so registration cannot fail.
        let _ = self.register(port);
        port
    }

    /// Allocate a fresh dead name: a port name with no rights.
    pub fn allocate_dead_name(&mut self) -> u32 {
        let port = self.next_port;
        self.next_port += 1;
        self.ports.insert(
            port,
            PortRecord {
                rights: HashMap::new(),
                attributes: MachPortAttributes::default(),
                context: 0,
                set: None,
            },
        );
        self.log.push(format!("allocate dead name {port}"));
        port
    }

    /// Deallocate a port: drop its rights, remove it from any
    /// set, and fire its dead-name notifications.
    pub fn deallocate(&mut self, port: u32) -> Result<(), MachPortError> {
        // `mach_port_deallocate` on `MACH_PORT_NULL` or
        // `MACH_PORT_DEAD` returns `KERN_SUCCESS`.
        if port == MACH_PORT_NULL || port == MACH_PORT_DEAD {
            return Ok(());
        }
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        self.remove_from_set(port);
        self.ports.remove(&port);
        self.sets.remove(&port);
        self.fire_notifications(port);
        self.log.push(format!("deallocate {port}"));
        Ok(())
    }

    /// Destroy a port: deallocate it and drop any queued state
    /// the caller held for it. Here that is the same as
    /// deallocate; the message queue itself lives in
    /// `DarwinLayer` and is dropped by its own deallocate.
    pub fn destroy(&mut self, port: u32) -> Result<(), MachPortError> {
        self.deallocate(port)
    }

    fn remove_from_set(&mut self, port: u32) {
        if let Some(set) = self.member_of(port) {
            if let Some(members) = self.sets.get_mut(&set) {
                members.retain(|m| *m != port);
            }
        }
        if let Some(record) = self.ports.get_mut(&port) {
            record.set = None;
        }
    }

    fn fire_notifications(&mut self, port: u32) {
        // Deallocating removes the name and kills the
        // port in this registry, so dead-name,
        // port-destroyed, and port-deleted requests all
        // fire; a send-possible request that armed
        // dead-name detection delivers dead-name; other
        // armed requests lapse. Requests armed through
        // the legacy `request_notification` (unknown
        // kind) fire as before.
        let mut i = 0;
        while i < self.notifications.len() {
            if self.notifications[i].port != port {
                i += 1;
                continue;
            }
            let mut req = self.notifications.remove(i);
            let fire = if req.dn_notify {
                req.msgid = MACH_NOTIFY_DEAD_NAME as i32;
                true
            } else {
                matches!(
                    req.notify_type,
                    MACH_NOTIFY_DEAD_NAME | MACH_NOTIFY_PORT_DESTROYED | MACH_NOTIFY_PORT_DELETED
                ) || !matches!(
                    req.notify_type,
                    MACH_NOTIFY_SEND_POSSIBLE | MACH_NOTIFY_NO_SENDERS | MACH_NOTIFY_SEND_ONCE
                )
            };
            // Guard: a notification addressed to an
            // already-dead notify port (a dead name, or
            // `MACH_PORT_DEAD`) is dropped — except a
            // dead-name notification: the name whose port
            // died receives the notification's reference
            // even when the notification's own port died
            // first (round 19 oracle), so the delivery
            // is recorded either way.
            let dead_name_delivery =
                req.dn_notify || req.notify_type == MACH_NOTIFY_DEAD_NAME;
            let notify_dead = !dead_name_delivery
                && (req.sync_port == MACH_PORT_DEAD
                    || self
                        .ports
                        .get(&req.sync_port)
                        .is_some_and(|r| r.rights.is_empty()));
            if fire && !notify_dead {
                self.delivered.push(req);
                self.log.push(format!(
                    "notify {} msgid {} to {}",
                    req.port, req.msgid, req.sync_port
                ));
            }
        }
    }

    /// Adjust a right's refcount by `delta`. Dropping the last
    /// receive right destroys the port, as the kernel does.
    pub fn mod_refs(
        &mut self,
        port: u32,
        right: MachRight,
        delta: i32,
    ) -> Result<u32, MachPortError> {
        // Send / send-once `mach_port_mod_refs` on
        // `MACH_PORT_NULL` or `MACH_PORT_DEAD` is a
        // no-op success.
        if port == MACH_PORT_NULL || port == MACH_PORT_DEAD {
            return match right {
                MachRight::Send | MachRight::SendOnce => Ok(0),
                _ => Err(MachPortError::InvalidRight(right as u32)),
            };
        }
        let record = self.record(port)?;
        let count = record.rights.get(&right).copied().unwrap_or(0);
        let new = count as i64 + delta as i64;
        if new < 0 {
            return Err(MachPortError::RefcountUnderflow { port, right });
        }
        let new = new as u32;
        if new == 0 {
            record.rights.remove(&right);
        } else {
            record.rights.insert(right, new);
        }
        self.log.push(format!(
            "mod_refs {port} {} {delta:+} -> {new}",
            right.name()
        ));
        if right == MachRight::Receive && new == 0 {
            // The last receive right is gone: the port dies.
            // Drop the borrow before deallocating.
            self.deallocate(port)?;
        }
        Ok(new)
    }

    /// Insert a right on a port that does not already hold it.
    pub fn insert_right(
        &mut self,
        port: u32,
        right: MachRight,
    ) -> Result<(), MachPortError> {
        let record = self.record(port)?;
        if record.rights.contains_key(&right) {
            return Err(MachPortError::RightAlreadyHeld { port, right });
        }
        record.rights.insert(right, 1);
        self.log
            .push(format!("insert_right {port} {}", right.name()));
        Ok(())
    }

    /// Extract a right from a port, returning it. The right must
    /// be held; extracting the last receive right destroys the
    /// port.
    pub fn extract_right(
        &mut self,
        port: u32,
        right: MachRight,
    ) -> Result<MachRight, MachPortError> {
        {
            let record = self.record(port)?;
            if !record.rights.contains_key(&right) {
                return Err(MachPortError::RightNotHeld { port, right });
            }
        }
        self.mod_refs(port, right, -1)?;
        self.log
            .push(format!("extract_right {port} {}", right.name()));
        Ok(right)
    }

    /// Create a port set. A set is a port in its own right,
    /// holding a `PortSet` right and no receive right.
    pub fn make_set(&mut self) -> u32 {
        let set = self.next_port;
        self.next_port += 1;
        // The number is fresh, so creation cannot fail.
        let _ = self.make_set_named(set);
        set
    }

    /// Create a port set with a caller-chosen number. Used by
    /// `DarwinLayer`, which owns the port namespace: the layer
    /// hands out the number so the registry and the layer never
    /// drift apart.
    pub fn make_set_named(&mut self, set: u32) -> Result<(), MachPortError> {
        if self.ports.contains_key(&set) {
            return Err(MachPortError::PortAlreadyRegistered(set));
        }
        let mut rights = HashMap::new();
        rights.insert(MachRight::PortSet, 1);
        self.ports.insert(
            set,
            PortRecord {
                rights,
                attributes: MachPortAttributes::default(),
                context: 0,
                set: None,
            },
        );
        self.sets.insert(set, Vec::new());
        if set >= self.next_port {
            self.next_port = set + 1;
        }
        self.log.push(format!("make_set {set}"));
        Ok(())
    }

    /// Move a port into a set, removing it from any set it was
    /// in. `set` 0 removes it from its set without joining one.
    /// The target is validated before anything moves: a
    /// failed move leaves membership unchanged.
    pub fn move_member(&mut self, port: u32, set: u32) -> Result<(), MachPortError> {
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        if set != 0 && !self.sets.contains_key(&set) {
            return Err(MachPortError::NotAPortSet(set));
        }
        self.remove_from_set(port);
        if set != 0 {
            self.sets.get_mut(&set).unwrap().push(port);
            if let Some(record) = self.ports.get_mut(&port) {
                record.set = Some(set);
            }
        }
        self.log.push(format!("move_member {port} -> set {set}"));
        Ok(())
    }

    /// Add a port to a set. Insert never moves: a port
    /// already in a set (this one or another) is
    /// `KERN_ALREADY_IN_SET`, and a target name that is
    /// not a set is `KERN_INVALID_RIGHT` (round 19
    /// oracle). `move_member` is the moving operation.
    pub fn insert_member(&mut self, port: u32, set: u32) -> Result<(), MachPortError> {
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        if !self.sets.contains_key(&set) {
            return Err(MachPortError::NotAPortSet(set));
        }
        if let Some(current) = self.member_of(port) {
            return Err(MachPortError::AlreadyInSet {
                port,
                set: current,
            });
        }
        self.sets.get_mut(&set).unwrap().push(port);
        if let Some(record) = self.ports.get_mut(&port) {
            record.set = Some(set);
        }
        self.log.push(format!("insert_member {port} -> set {set}"));
        Ok(())
    }

    /// Remove a port from a set.
    pub fn extract_member(&mut self, port: u32, set: u32) -> Result<(), MachPortError> {
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        if !self.sets.contains_key(&set) {
            return Err(MachPortError::NotAPortSet(set));
        }
        if self.member_of(port) != Some(set) {
            return Err(MachPortError::NotInSet { port, set });
        }
        self.remove_from_set(port);
        self.log
            .push(format!("extract_member {port} from set {set}"));
        Ok(())
    }

    /// Create a port with a context value, as
    /// `mach_port_construct` does.
    pub fn construct(&mut self, context: u64) -> u32 {
        let port = self.allocate();
        if let Some(record) = self.ports.get_mut(&port) {
            record.context = context;
        }
        self.log.push(format!("construct {port} ctx 0x{context:x}"));
        port
    }

    /// Destroy a port set: remove all its members, then
    /// deallocate the set itself.
    pub fn destruct(&mut self, set: u32) -> Result<(), MachPortError> {
        if !self.sets.contains_key(&set) {
            return Err(MachPortError::NotAPortSet(set));
        }
        let members = self.sets.get(&set).cloned().unwrap_or_default();
        for member in members {
            self.remove_from_set(member);
        }
        self.deallocate(set)
    }

    /// Read a port's attributes.
    pub fn get_attributes(
        &self,
        port: u32,
    ) -> Result<MachPortAttributes, MachPortError> {
        self.ports
            .get(&port)
            .map(|r| r.attributes)
            .ok_or(MachPortError::UnknownPort(port))
    }

    /// Replace a port's attributes.
    pub fn set_attributes(
        &mut self,
        port: u32,
        attributes: MachPortAttributes,
    ) -> Result<(), MachPortError> {
        let record = self.record(port)?;
        record.attributes = attributes;
        self.log.push(format!("set_attributes {port}"));
        Ok(())
    }

    /// Ask for a notification when `port` dies: `msgid` is
    /// delivered to `sync_port`. `notify_type` is
    /// `MACH_NOTIFY_*` (`mach/notify.h`).
    pub fn request_notification(
        &mut self,
        port: u32,
        msgid: i32,
        sync_port: u32,
        notify_type: u32,
    ) -> Result<(), MachPortError> {
        // A dead-name request on a name that is already
        // dead is `KERN_INVALID_ARGUMENT` (round 19
        // oracle), on this legacy path as on the sync
        // one.
        if notify_type == MACH_NOTIFY_DEAD_NAME && self.is_dead_name(port) {
            return Err(MachPortError::InvalidArgument);
        }
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        self.notifications.push(NotificationRequest {
            port,
            msgid,
            sync_port,
            notify_type,
            sync: 0,
            dn_notify: false,
        });
        self.log.push(format!(
            "request_notification {port} msgid {msgid} -> {sync_port}"
        ));
        Ok(())
    }

    /// `mach_port_request_notification` with its real
    /// arguments: `kind` is the `MACH_NOTIFY_*` msgid,
    /// `sync` the synchronization value, `notify_port`
    /// the port the notification is delivered to.
    /// Returns the replaced or cancelled request's
    /// notify port (the `*previous` send-once right),
    /// or `MACH_PORT_NULL` when there was none. A
    /// `notify_port` of `MACH_PORT_NULL` cancels the
    /// armed request. Send-possible with `sync != 0`
    /// fires immediately; with `sync == 0` it arms
    /// dead-name detection, so the port dying delivers
    /// dead-name to `notify_port`.
    pub fn request_notification_sync(
        &mut self,
        port: u32,
        kind: u32,
        sync: u32,
        notify_port: u32,
    ) -> Result<u32, MachPortError> {
        if !matches!(
            kind,
            MACH_NOTIFY_PORT_DELETED
                | MACH_NOTIFY_SEND_POSSIBLE
                | MACH_NOTIFY_PORT_DESTROYED
                | MACH_NOTIFY_NO_SENDERS
                | MACH_NOTIFY_SEND_ONCE
                | MACH_NOTIFY_DEAD_NAME
        ) {
            return Err(MachPortError::InvalidRight(kind));
        }
        if self.is_dead_name(port) {
            // The name is already dead (round 19
            // oracle): taking a request back is not an
            // error, a send-possible request is answered
            // at once, and any other request — dead-name
            // included — is `KERN_INVALID_ARGUMENT`.
            if notify_port == MACH_PORT_NULL {
                self.log.push(format!(
                    "request_notification {port} kind {kind} taken back from dead name"
                ));
                return Ok(MACH_PORT_NULL);
            }
            if kind == MACH_NOTIFY_SEND_POSSIBLE {
                self.delivered.push(NotificationRequest {
                    port,
                    msgid: kind as i32,
                    sync_port: notify_port,
                    notify_type: kind,
                    sync,
                    dn_notify: false,
                });
                self.log.push(format!(
                    "request_notification {port} kind {kind} answered at once -> {notify_port}"
                ));
                return Ok(MACH_PORT_NULL);
            }
            return Err(MachPortError::InvalidArgument);
        }
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        let mut previous = MACH_PORT_NULL;
        self.notifications.retain(|req| {
            if req.port == port && req.notify_type == kind {
                previous = req.sync_port;
                false
            } else {
                true
            }
        });
        if notify_port == MACH_PORT_NULL {
            self.log
                .push(format!("request_notification {port} kind {kind} cancelled"));
            return Ok(previous);
        }
        if kind == MACH_NOTIFY_SEND_POSSIBLE && sync != 0 {
            self.delivered.push(NotificationRequest {
                port,
                msgid: kind as i32,
                sync_port: notify_port,
                notify_type: kind,
                sync,
                dn_notify: false,
            });
            self.log.push(format!(
                "request_notification {port} kind {kind} sync {sync} fired -> {notify_port}"
            ));
            return Ok(previous);
        }
        self.notifications.push(NotificationRequest {
            port,
            msgid: kind as i32,
            sync_port: notify_port,
            notify_type: kind,
            sync,
            dn_notify: kind == MACH_NOTIFY_SEND_POSSIBLE && sync == 0,
        });
        self.log.push(format!(
            "request_notification {port} kind {kind} sync {sync} -> {notify_port}"
        ));
        Ok(previous)
    }

    /// `mach_port_type`: rights a name holds.
    /// `MACH_PORT_DEAD` reports the dead-name type with
    /// success, never an invalid-name error.
    pub fn port_type(&self, port: u32) -> Result<u32, MachPortError> {
        if port == MACH_PORT_DEAD {
            return Ok(MACH_PORT_TYPE_DEAD_NAME);
        }
        let record = self
            .ports
            .get(&port)
            .ok_or(MachPortError::UnknownPort(port))?;
        if record.rights.is_empty() {
            return Ok(MACH_PORT_TYPE_DEAD_NAME);
        }
        let mut ty = 0;
        for right in record.rights.keys() {
            ty |= match right {
                MachRight::Send => MACH_PORT_TYPE_SEND,
                MachRight::Receive => MACH_PORT_TYPE_RECEIVE,
                MachRight::SendOnce => MACH_PORT_TYPE_SEND_ONCE,
                MachRight::PortSet => MACH_PORT_TYPE_PORT_SET,
                MachRight::DeadName => MACH_PORT_TYPE_DEAD_NAME,
            };
        }
        Ok(ty)
    }

    /// `mach_port_get_refs`: urefs held for one right.
    /// `MACH_PORT_DEAD` answers zero with success.
    pub fn get_refs(&self, port: u32, right: MachRight) -> Result<u32, MachPortError> {
        if port == MACH_PORT_DEAD {
            return Ok(0);
        }
        let record = self
            .ports
            .get(&port)
            .ok_or(MachPortError::UnknownPort(port))?;
        Ok(record.rights.get(&right).copied().unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_mod_refs_and_destroy() {
        let mut reg = MachPortRegistry::new();
        let port = reg.allocate();
        assert_eq!(port, 1);
        assert_eq!(reg.rights(port).unwrap()[&MachRight::Receive], 1);
        // Two send rights, then take one away.
        reg.insert_right(port, MachRight::Send).unwrap();
        assert_eq!(reg.mod_refs(port, MachRight::Send, 1).unwrap(), 2);
        assert_eq!(reg.mod_refs(port, MachRight::Send, -1).unwrap(), 1);
        // Underflow is an error, and the right survives it.
        assert!(matches!(
            reg.mod_refs(port, MachRight::Send, -2),
            Err(MachPortError::RefcountUnderflow { .. })
        ));
        assert_eq!(reg.rights(port).unwrap()[&MachRight::Send], 1);
        // Extracting the send right leaves only receive.
        assert_eq!(
            reg.extract_right(port, MachRight::Send).unwrap(),
            MachRight::Send
        );
        assert!(reg.rights(port).unwrap().get(&MachRight::Send).is_none());
        // Extracting a right that is not held is an error.
        assert!(matches!(
            reg.extract_right(port, MachRight::Send),
            Err(MachPortError::RightNotHeld { .. })
        ));
        // Dropping the last receive right destroys the port.
        assert_eq!(reg.mod_refs(port, MachRight::Receive, -1).unwrap(), 0);
        assert!(!reg.is_allocated(port));
        assert!(reg.get_attributes(port).is_err());
    }

    #[test]
    fn sets_move_insert_extract_and_destruct() {
        let mut reg = MachPortRegistry::new();
        let a = reg.allocate();
        let b = reg.allocate();
        let set = reg.make_set();
        assert!(reg.rights(set).unwrap().contains_key(&MachRight::PortSet));
        reg.move_member(a, set).unwrap();
        reg.insert_member(b, set).unwrap();
        assert_eq!(reg.set_members(set).unwrap(), vec![a, b]);
        assert_eq!(reg.member_of(a), Some(set));
        // Moving `a` to another set takes it out of the first.
        let set2 = reg.make_set();
        reg.move_member(a, set2).unwrap();
        assert_eq!(reg.set_members(set).unwrap(), vec![b]);
        assert_eq!(reg.set_members(set2).unwrap(), vec![a]);
        // Extracting `b` from the wrong set is an error.
        assert!(reg.extract_member(b, set2).is_err());
        reg.extract_member(b, set).unwrap();
        assert_eq!(reg.member_of(b), None);
        // Moving into a port that is not a set is an error.
        assert!(matches!(
            reg.move_member(b, a),
            Err(MachPortError::NotAPortSet(_))
        ));
        // Destruct empties the set, then deallocates it.
        reg.move_member(b, set2).unwrap();
        reg.destruct(set2).unwrap();
        assert!(!reg.is_allocated(set2));
        assert_eq!(reg.member_of(a), None);
        assert_eq!(reg.member_of(b), None);
        assert!(reg.is_allocated(a));
        assert!(reg.is_allocated(b));
    }

    #[test]
    fn attributes_construct_and_dead_name_notifications() {
        let mut reg = MachPortRegistry::new();
        let port = reg.construct(0x42);
        assert_eq!(reg.context(port), Some(0x42));
        let mut attrs = MachPortAttributes::default();
        attrs.qlimit = 10;
        reg.set_attributes(port, attrs).unwrap();
        assert_eq!(reg.get_attributes(port).unwrap().qlimit, 10);
        // A dead name holds no rights.
        let dead = reg.allocate_dead_name();
        assert!(reg.rights(dead).unwrap().is_empty());
        // A notification fires when the port dies.
        let sync = reg.allocate();
        reg.request_notification(port, 1234, sync, 1).unwrap();
        assert_eq!(reg.notifications().len(), 1);
        reg.destroy(port).unwrap();
        assert_eq!(reg.delivered().len(), 1);
        assert_eq!(reg.delivered()[0].msgid, 1234);
        assert_eq!(reg.delivered()[0].sync_port, sync);
        assert!(reg.notifications().is_empty());
        // Asking for a notification on an unknown port fails.
        assert!(matches!(
            reg.request_notification(9999, 1, sync, 1),
            Err(MachPortError::UnknownPort(_))
        ));
    }

    #[test]
    fn probe_mach_notify_sync_semantics() {
        // Probe gate (verify/mach-notify) on the rights
        // registry: send-possible sync=0 arms dead-name,
        // sync!=0 fires at once, cancel/replace returns
        // previous, PORT_DELETED fires on name removal,
        // NULL/DEAD deallocate and mod_refs succeed.
        let mut reg = MachPortRegistry::new();
        let port = reg.allocate();
        let notify = reg.allocate();
        // sync=0 arms dn_notify.
        let prev = reg
            .request_notification_sync(port, MACH_NOTIFY_SEND_POSSIBLE, 0, notify)
            .unwrap();
        assert_eq!(prev, MACH_PORT_NULL);
        assert!(reg.delivered().is_empty());
        // Replacing returns the previous notify port.
        let notify2 = reg.allocate();
        let prev = reg
            .request_notification_sync(port, MACH_NOTIFY_SEND_POSSIBLE, 0, notify2)
            .unwrap();
        assert_eq!(prev, notify);
        // Killing the port delivers DEAD_NAME to the
        // send-possible watcher.
        reg.deallocate(port).unwrap();
        assert_eq!(reg.delivered().len(), 1);
        assert_eq!(reg.delivered()[0].msgid, MACH_NOTIFY_DEAD_NAME as i32);
        assert_eq!(reg.delivered()[0].sync_port, notify2);
        // sync!=0 fires immediately.
        let port2 = reg.allocate();
        reg.request_notification_sync(port2, MACH_NOTIFY_SEND_POSSIBLE, 5, notify)
            .unwrap();
        assert_eq!(reg.delivered().len(), 2);
        assert_eq!(reg.delivered()[1].msgid, MACH_NOTIFY_SEND_POSSIBLE as i32);
        // Cancel returns the armed notify right.
        reg.request_notification_sync(port2, MACH_NOTIFY_NO_SENDERS, 0, notify)
            .unwrap();
        let prev = reg
            .request_notification_sync(port2, MACH_NOTIFY_NO_SENDERS, 0, MACH_PORT_NULL)
            .unwrap();
        assert_eq!(prev, notify);
        // PORT_DELETED on armed name removal.
        reg.request_notification_sync(port2, MACH_NOTIFY_PORT_DELETED, 0, notify)
            .unwrap();
        reg.deallocate(port2).unwrap();
        assert!(reg
            .delivered()
            .iter()
            .any(|d| d.msgid == MACH_NOTIFY_PORT_DELETED as i32));
        // NULL/DEAD success paths.
        reg.deallocate(MACH_PORT_NULL).unwrap();
        reg.deallocate(MACH_PORT_DEAD).unwrap();
        assert_eq!(
            reg.mod_refs(MACH_PORT_DEAD, MachRight::Send, -1).unwrap(),
            0
        );
        assert_eq!(
            reg.mod_refs(MACH_PORT_NULL, MachRight::SendOnce, 1)
                .unwrap(),
            0
        );
        assert_eq!(
            reg.port_type(MACH_PORT_DEAD).unwrap(),
            MACH_PORT_TYPE_DEAD_NAME
        );
        assert!(reg.port_type(MACH_PORT_NULL).is_err());
        assert_eq!(reg.get_refs(MACH_PORT_DEAD, MachRight::Send).unwrap(), 0);
    }
}
