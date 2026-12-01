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

/// `mach_port_get_attributes` flavors, from `mach/port.h`.
pub const MACH_PORT_LIMITS_INFO: u32 = 0;
pub const MACH_PORT_RECEIVE_STATUS: u32 = 1;
pub const MACH_PORT_DNREQUESTS_INFO: u32 = 2;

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
        }
    }
}

impl std::error::Error for MachPortError {}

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
    pub fn member_of(&self, port: u32) -> Option<u32> {
        self.ports.get(&port).and_then(|r| r.set)
    }

    /// Members of a port set, in insertion order.
    pub fn set_members(&self, set: u32) -> Option<Vec<u32>> {
        self.sets.get(&set).cloned()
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
        let mut i = 0;
        while i < self.notifications.len() {
            if self.notifications[i].port == port {
                let req = self.notifications.remove(i);
                self.delivered.push(req);
                self.log.push(format!(
                    "notify {} msgid {} to {}",
                    req.port, req.msgid, req.sync_port
                ));
            } else {
                i += 1;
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
    pub fn move_member(&mut self, port: u32, set: u32) -> Result<(), MachPortError> {
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        self.remove_from_set(port);
        if set != 0 {
            if !self.sets.contains_key(&set) {
                return Err(MachPortError::NotAPortSet(set));
            }
            self.sets.get_mut(&set).unwrap().push(port);
            if let Some(record) = self.ports.get_mut(&port) {
                record.set = Some(set);
            }
        }
        self.log.push(format!("move_member {port} -> set {set}"));
        Ok(())
    }

    /// Add a port to a set without removing it from any set it
    /// is already in.
    pub fn insert_member(&mut self, port: u32, set: u32) -> Result<(), MachPortError> {
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        if !self.sets.contains_key(&set) {
            return Err(MachPortError::NotAPortSet(set));
        }
        self.remove_from_set(port);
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
            return Err(MachPortError::InvalidRight(set));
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
        if !self.ports.contains_key(&port) {
            return Err(MachPortError::UnknownPort(port));
        }
        self.notifications.push(NotificationRequest {
            port,
            msgid,
            sync_port,
            notify_type,
        });
        self.log.push(format!(
            "request_notification {port} msgid {msgid} -> {sync_port}"
        ));
        Ok(())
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
}
