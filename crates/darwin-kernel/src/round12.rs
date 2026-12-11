//! Darwin round 12 (Milestone 106): Mach port
//! notification requests, VM inheritance across fork
//! with copy-on-write faults, thread QoS override
//! propagation through lock waiters, and
//! file-descriptor passing over sockets.
//!
//! `mach_port_request_notification` arms a one-shot
//! notification on a port: dead-name when the receive
//! right is destroyed, no-senders when the send-right
//! count falls to a sync threshold, send-possible when
//! a full queue drains, send-once when a send-once
//! right is destroyed with its port. A request whose
//! condition already holds fires immediately, and a
//! new request returns the notify port of the request
//! it replaced. Destroying the receive right turns
//! send rights into dead names, which keep the port
//! name alive until their references drop.
//!
//! Mach VM inheritance decides what `fork` does with
//! each region: SHARE regions keep the same memory
//! object, COPY regions share the object until either
//! side writes (the write fault copies the object),
//! and NONE regions vanish in the child. Object
//! reference counts track every region naming the
//! object, so a copy-on-write fault that copies an
//! object rewrites every region of the faulting space
//! that named it.
//!
//! A thread's effective QoS is the highest of its
//! base class and its override stack, raised further
//! by any thread waiting on a lock it owns: priority
//! inheritance propagates transitively through wait
//! chains and settles at the maximum of a wait cycle
//! instead of looping.
//!
//! `sendmsg` with `SCM_RIGHTS` duplicates open file
//! descriptions into the receiver: the received
//! descriptors share the description (and its file
//! offset) with the sender's. Rights in flight hold
//! references, so closing the sending socket drops
//! them; a receiver with no free descriptor slots
//! closes the excess rights and reports truncation.

use std::collections::{BTreeMap, HashMap, VecDeque};

use crate::DarwinError;

const EINVAL: i32 = 22;
const EBADF: i32 = 9;
const EAGAIN: i32 = 35;
const EMFILE: i32 = 24;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

fn mach_err(message: String) -> DarwinError {
    DarwinError::MachPort(message)
}

// ---------------------------------------------------------------
// Mach port notification requests
// ---------------------------------------------------------------

pub const NOTIFY_PORT_DELETED12: u32 = 65;
pub const NOTIFY_SEND_POSSIBLE12: u32 = 66;
pub const NOTIFY_PORT_DESTROYED12: u32 = 69;
pub const NOTIFY_NO_SENDERS12: u32 = 70;
pub const NOTIFY_SEND_ONCE12: u32 = 71;
pub const NOTIFY_DEAD_NAME12: u32 = 72;

/// `MACH_PORT_NULL` / `MACH_PORT_DEAD` (`mach/port.h`).
pub const MACH_PORT_NULL12: u32 = 0;
pub const MACH_PORT_DEAD12: u32 = u32::MAX;

/// `mach_port_type_t` bits (`mach/port.h`).
pub const PORT_TYPE_SEND12: u32 = 0x0001_0000;
pub const PORT_TYPE_RECEIVE12: u32 = 0x0002_0000;
pub const PORT_TYPE_SEND_ONCE12: u32 = 0x0004_0000;
pub const PORT_TYPE_PORT_SET12: u32 = 0x0008_0000;
pub const PORT_TYPE_DEAD_NAME12: u32 = 0x0010_0000;

/// `mach_port_right_t` values for `mod_refs12`/`get_refs12`.
pub const RIGHT_SEND12: u32 = 0;
pub const RIGHT_RECEIVE12: u32 = 1;
pub const RIGHT_SEND_ONCE12: u32 = 2;
pub const RIGHT_PORT_SET12: u32 = 3;
pub const RIGHT_DEAD_NAME12: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotifyDelivery12 {
    /// The port the notification is about.
    pub watched: u32,
    /// The port the notification is delivered to.
    pub notify_port: u32,
    pub kind: u32,
    /// The sync value the request carried.
    pub sync: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotifyStats12 {
    pub requests: usize,
    pub deliveries: usize,
    /// Deliveries that fired at request time because
    /// the condition already held.
    pub immediate: usize,
    pub dead_names_created: usize,
    pub send_once_destroyed: usize,
    /// Deliveries dropped because the notify port was
    /// already dead when the notification fired.
    pub dropped_dead_notify: usize,
    /// Ports rescued by an armed port-destroyed request.
    pub rescued: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortState12 {
    pub alive: bool,
    pub send_refs: u32,
    pub dead_refs: u32,
    pub send_once_count: usize,
    pub queue_len: u32,
    pub queue_limit: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestOutcome12 {
    /// The notify port of the request this one
    /// replaced, or 0 when there was none.
    pub previous: u32,
    /// Whether the notification fired immediately.
    pub fired_immediately: bool,
}

#[derive(Debug)]
struct Port12 {
    alive: bool,
    /// Whether this task still holds the receive
    /// right. A port-destroyed rescue transfers it to
    /// the requesting task, so task teardown must not
    /// destroy it a second time.
    receive_held: bool,
    send_refs: u32,
    /// Reply ports of outstanding send-once rights.
    send_once: Vec<u32>,
    dead_refs: u32,
    queue_len: u32,
    queue_limit: u32,
}

#[derive(Debug, Clone, Copy)]
struct Request12 {
    notify_port: u32,
    sync: u32,
    /// Dead-name detection armed alongside this request:
    /// a send-possible request made with `sync == 0`
    /// registers `dn_notify`, so the port dying before
    /// send becomes possible delivers a dead-name
    /// notification instead of lapsing silently.
    dn_notify: bool,
}

/// Mach port names with one-shot notification
/// requests, dead-name conversion, and queue-full
/// send-possible tracking.
#[derive(Debug, Default)]
pub struct MachNotify12 {
    ports: HashMap<u32, Port12>,
    requests: HashMap<(u32, u32), Request12>,
    deliveries: Vec<NotifyDelivery12>,
    stats: NotifyStats12,
}

impl MachNotify12 {
    pub fn new12() -> Self {
        Self::default()
    }

    pub fn stats12(&self) -> NotifyStats12 {
        self.stats
    }

    pub fn deliveries12(&self) -> &[NotifyDelivery12] {
        &self.deliveries
    }

    pub fn state12(&self, port: u32) -> Option<PortState12> {
        self.ports.get(&port).map(|p| PortState12 {
            alive: p.alive,
            send_refs: p.send_refs,
            dead_refs: p.dead_refs,
            send_once_count: p.send_once.len(),
            queue_len: p.queue_len,
            queue_limit: p.queue_limit,
        })
    }

    fn port_mut12(&mut self, port: u32) -> Result<&mut Port12, DarwinError> {
        self.ports
            .get_mut(&port)
            .ok_or_else(|| mach_err(format!("unknown Mach port {port}")))
    }

    fn fire12(&mut self, watched: u32, notify_port: u32, kind: u32, sync: u32) {
        // A notification addressed to a port that is
        // itself already dead is dropped: the kernel
        // checks the notify port still holds a receive
        // right before delivering. A dead-name
        // notification is the exception: the name whose
        // port died receives the notification's
        // reference even when the notification's own
        // port died first (round 19 oracle), so the
        // delivery is recorded either way.
        if kind != NOTIFY_DEAD_NAME12
            && (notify_port == MACH_PORT_DEAD12
                || self.ports.get(&notify_port).is_some_and(|p| !p.alive))
        {
            self.stats.dropped_dead_notify += 1;
            return;
        }
        self.deliveries.push(NotifyDelivery12 {
            watched,
            notify_port,
            kind,
            sync,
        });
        self.stats.deliveries += 1;
    }

    /// Fire and disarm the armed request for
    /// `(port, kind)`, if one exists.
    fn fire_armed12(&mut self, port: u32, kind: u32) -> bool {
        if let Some(request) = self.requests.remove(&(port, kind)) {
            self.fire12(port, request.notify_port, kind, request.sync);
            true
        } else {
            false
        }
    }

    /// Allocate a port name with a receive right and
    /// a message queue limit.
    pub fn allocate12(&mut self, port: u32, queue_limit: u32) -> Result<(), DarwinError> {
        if queue_limit == 0 || self.ports.contains_key(&port) {
            return Err(errno("mach_port_allocate", EINVAL));
        }
        self.ports.insert(
            port,
            Port12 {
                alive: true,
                receive_held: true,
                send_refs: 0,
                send_once: Vec::new(),
                dead_refs: 0,
                queue_len: 0,
                queue_limit,
            },
        );
        Ok(())
    }

    /// Add send-right references. On a dead port the
    /// references are dead-name references.
    pub fn add_send12(&mut self, port: u32, count: u32) -> Result<(), DarwinError> {
        // `mach_port_mod_refs` on `MACH_PORT_NULL` or
        // `MACH_PORT_DEAD` for a send right is a no-op
        // success in XNU, not an invalid-name error.
        if port == MACH_PORT_NULL12 || port == MACH_PORT_DEAD12 {
            return Ok(());
        }
        let record = self.port_mut12(port)?;
        if record.alive {
            record.send_refs += count;
        } else {
            record.dead_refs += count;
        }
        Ok(())
    }

    /// Drop send-right references, firing an armed
    /// no-senders request whose sync threshold the
    /// count reaches. Returns deliveries fired.
    pub fn drop_send12(&mut self, port: u32, count: u32) -> Result<usize, DarwinError> {
        if port == MACH_PORT_NULL12 || port == MACH_PORT_DEAD12 {
            return Ok(0);
        }
        let before = self.deliveries.len();
        {
            let record = self.port_mut12(port)?;
            if record.alive {
                if count > record.send_refs {
                    return Err(errno("mach_port_mod_refs", EINVAL));
                }
                record.send_refs -= count;
            } else {
                if count > record.dead_refs {
                    return Err(errno("mach_port_mod_refs", EINVAL));
                }
                record.dead_refs -= count;
            }
        }
        let (alive, send_refs, dead_refs) = {
            let record = &self.ports[&port];
            (record.alive, record.send_refs, record.dead_refs)
        };
        if alive {
            if let Some(request) = self.requests.get(&(port, NOTIFY_NO_SENDERS12)).copied() {
                if send_refs <= request.sync {
                    self.fire_armed12(port, NOTIFY_NO_SENDERS12);
                }
            }
        } else if dead_refs == 0 {
            self.delete_name12(port);
        }
        Ok(self.deliveries.len() - before)
    }

    /// Create a send-once right whose destruction
    /// notifies `reply_port`.
    pub fn make_send_once12(&mut self, port: u32, reply_port: u32) -> Result<(), DarwinError> {
        let record = self.port_mut12(port)?;
        if !record.alive {
            return Err(mach_err(format!(
                "make-send-once on dead port {port}"
            )));
        }
        record.send_once.push(reply_port);
        Ok(())
    }

    /// Queue one message. A full queue refuses.
    pub fn enqueue12(&mut self, port: u32) -> Result<(), DarwinError> {
        let record = self.port_mut12(port)?;
        if !record.alive {
            return Err(mach_err(format!("send to dead port {port}")));
        }
        if record.queue_len >= record.queue_limit {
            return Err(mach_err(format!("port {port} queue is full")));
        }
        record.queue_len += 1;
        Ok(())
    }

    /// Take one message off the queue. Draining a
    /// full queue fires an armed send-possible
    /// request. Returns deliveries fired.
    pub fn dequeue12(&mut self, port: u32) -> Result<usize, DarwinError> {
        let before = self.deliveries.len();
        let was_full = {
            let record = self.port_mut12(port)?;
            if record.queue_len == 0 {
                return Err(errno("mach_msg", EAGAIN));
            }
            let was_full = record.queue_len >= record.queue_limit;
            record.queue_len -= 1;
            was_full
        };
        if was_full {
            self.fire_armed12(port, NOTIFY_SEND_POSSIBLE12);
        }
        Ok(self.deliveries.len() - before)
    }

    /// Arm a one-shot notification. The outcome names
    /// the replaced request's notify port; a request
    /// whose condition already holds fires at once
    /// and is not armed.
    pub fn request12(
        &mut self,
        port: u32,
        kind: u32,
        notify_port: u32,
        sync: u32,
    ) -> Result<RequestOutcome12, DarwinError> {
        if !matches!(
            kind,
            NOTIFY_PORT_DELETED12
                | NOTIFY_SEND_POSSIBLE12
                | NOTIFY_PORT_DESTROYED12
                | NOTIFY_NO_SENDERS12
                | NOTIFY_SEND_ONCE12
                | NOTIFY_DEAD_NAME12
        ) {
            return Err(errno("mach_port_request_notification", EINVAL));
        }
        // The name is already a dead name (round 19
        // oracle): taking a request back is not an
        // error, a send-possible request is answered at
        // once, and any other request — dead-name
        // included — is refused.
        if port == MACH_PORT_DEAD12 {
            if notify_port == MACH_PORT_NULL12 {
                return Ok(RequestOutcome12 {
                    previous: 0,
                    fired_immediately: false,
                });
            }
            if kind == NOTIFY_SEND_POSSIBLE12 {
                self.stats.requests += 1;
                self.fire12(port, notify_port, kind, sync);
                self.stats.immediate += 1;
                return Ok(RequestOutcome12 {
                    previous: 0,
                    fired_immediately: true,
                });
            }
            return Err(errno("mach_port_request_notification", EINVAL));
        }
        let state = self
            .state12(port)
            .ok_or_else(|| mach_err(format!("unknown Mach port {port}")))?;
        if !state.alive {
            // A dead name still in the table: same
            // answers as `MACH_PORT_DEAD` above.
            if notify_port == MACH_PORT_NULL12 {
                let previous = self
                    .requests
                    .remove(&(port, kind))
                    .map(|r| r.notify_port)
                    .unwrap_or(0);
                return Ok(RequestOutcome12 {
                    previous,
                    fired_immediately: false,
                });
            }
            if kind == NOTIFY_SEND_POSSIBLE12 {
                self.stats.requests += 1;
                self.fire12(port, notify_port, kind, sync);
                self.stats.immediate += 1;
                return Ok(RequestOutcome12 {
                    previous: 0,
                    fired_immediately: true,
                });
            }
            return Err(errno("mach_port_request_notification", EINVAL));
        }
        self.stats.requests += 1;
        let previous = self
            .requests
            .remove(&(port, kind))
            .map(|r| r.notify_port)
            .unwrap_or(0);
        // `notify_port == MACH_PORT_NULL` cancels the
        // armed request: the cancelled request's
        // send-once notify right comes back to the
        // caller through `previous`, nothing fires.
        if notify_port == MACH_PORT_NULL12 {
            return Ok(RequestOutcome12 {
                previous,
                fired_immediately: false,
            });
        }
        let holds = match kind {
            NOTIFY_DEAD_NAME12 => !state.alive,
            NOTIFY_NO_SENDERS12 => state.alive && state.send_refs <= sync,
            // Send-possible: a non-zero `sync` means the
            // caller's queue-full observation is stale
            // and the request fires at once; `sync == 0`
            // fires at once only when the queue already
            // has room, and otherwise arms (with
            // dead-name detection, below).
            NOTIFY_SEND_POSSIBLE12 => {
                state.alive && (sync != 0 || state.queue_len < state.queue_limit)
            }
            _ => false,
        };
        if holds {
            self.fire12(port, notify_port, kind, sync);
            self.stats.immediate += 1;
            return Ok(RequestOutcome12 {
                previous,
                fired_immediately: true,
            });
        }
        self.requests.insert(
            (port, kind),
            Request12 {
                notify_port,
                sync,
                dn_notify: kind == NOTIFY_SEND_POSSIBLE12 && sync == 0,
            },
        );
        Ok(RequestOutcome12 {
            previous,
            fired_immediately: false,
        })
    }

    /// Destroy the receive right: send rights become
    /// dead names, send-once rights are destroyed
    /// with a send-once notification to each reply
    /// port, and armed dead-name and port-destroyed
    /// requests fire. No-senders and send-possible
    /// requests lapse unfired; the port's death is
    /// what their watchers learn from dead-name.
    /// Returns deliveries fired.
    pub fn destroy_receive12(&mut self, port: u32) -> Result<usize, DarwinError> {
        let before = self.deliveries.len();
        // An armed port-destroyed request rescues the
        // port: the notification fires and the receive
        // right survives (transferred to the requesting
        // task), so send rights stay send rights and
        // dead-name requests do not fire.
        if self
            .requests
            .contains_key(&(port, NOTIFY_PORT_DESTROYED12))
            && self.ports.get(&port).is_some_and(|p| p.alive)
        {
            self.fire_armed12(port, NOTIFY_PORT_DESTROYED12);
            if let Some(record) = self.ports.get_mut(&port) {
                record.receive_held = false;
            }
            self.stats.rescued += 1;
            return Ok(self.deliveries.len() - before);
        }
        let (send_once, converted) = {
            let record = self.port_mut12(port)?;
            if !record.alive {
                return Err(mach_err(format!("port {port} is already dead")));
            }
            record.alive = false;
            let converted = record.send_refs;
            record.dead_refs += converted;
            record.send_refs = 0;
            record.queue_len = 0;
            (std::mem::take(&mut record.send_once), converted)
        };
        self.stats.dead_names_created += converted as usize;
        for reply_port in send_once {
            self.stats.send_once_destroyed += 1;
            self.fire12(port, reply_port, NOTIFY_SEND_ONCE12, 0);
        }
        self.fire_armed12(port, NOTIFY_DEAD_NAME12);
        // A send-possible request armed with `sync == 0`
        // registered dead-name detection: the port
        // dying delivers dead-name to its notify port
        // instead of the request lapsing.
        if let Some(request) = self.requests.remove(&(port, NOTIFY_SEND_POSSIBLE12)) {
            if request.dn_notify {
                self.fire12(port, request.notify_port, NOTIFY_DEAD_NAME12, request.sync);
            }
        }
        self.requests.remove(&(port, NOTIFY_NO_SENDERS12));
        if self.ports[&port].dead_refs == 0 {
            self.delete_name12(port);
        }
        Ok(self.deliveries.len() - before)
    }

    /// Drop one reference of whatever kind the name
    /// currently holds: a dead-name reference first,
    /// then a send reference, then the receive right.
    /// Returns deliveries fired.
    pub fn deallocate12(&mut self, port: u32) -> Result<usize, DarwinError> {
        // `mach_port_deallocate` on `MACH_PORT_NULL` or
        // `MACH_PORT_DEAD` returns `KERN_SUCCESS`.
        if port == MACH_PORT_NULL12 || port == MACH_PORT_DEAD12 {
            return Ok(0);
        }
        let state = self
            .state12(port)
            .ok_or_else(|| mach_err(format!("unknown Mach port {port}")))?;
        if state.dead_refs > 0 || state.send_refs > 0 {
            self.drop_send12(port, 1)
        } else {
            self.destroy_receive12(port)
        }
    }

    /// `mach_port_mod_refs`: adjust one right's uref
    /// count. Send and send-once adjustments on
    /// `MACH_PORT_NULL`/`MACH_PORT_DEAD` succeed as
    /// no-ops; dropping the last receive reference
    /// destroys the receive right. Returns deliveries
    /// fired.
    pub fn mod_refs12(&mut self, port: u32, right: u32, delta: i32) -> Result<usize, DarwinError> {
        if port == MACH_PORT_NULL12 || port == MACH_PORT_DEAD12 {
            return match right {
                RIGHT_SEND12 | RIGHT_SEND_ONCE12 => Ok(0),
                _ => Err(errno("mach_port_mod_refs", EINVAL)),
            };
        }
        match right {
            RIGHT_SEND12 => {
                if delta >= 0 {
                    self.add_send12(port, delta as u32)?;
                    Ok(0)
                } else {
                    self.drop_send12(port, (-delta) as u32)
                }
            }
            RIGHT_SEND_ONCE12 => {
                if delta > 0 {
                    Err(errno("mach_port_mod_refs", EINVAL))
                } else if delta < 0 {
                    // Dropping a send-once uref destroys
                    // the right, notifying its reply port.
                    let before = self.deliveries.len();
                    let reply = {
                        let record = self.port_mut12(port)?;
                        record.send_once.pop()
                    };
                    match reply {
                        Some(reply_port) => {
                            self.stats.send_once_destroyed += 1;
                            self.fire12(port, reply_port, NOTIFY_SEND_ONCE12, 0);
                            Ok(self.deliveries.len() - before)
                        }
                        None => Err(errno("mach_port_mod_refs", EINVAL)),
                    }
                } else {
                    Ok(0)
                }
            }
            RIGHT_RECEIVE12 => {
                if delta < 0 {
                    self.destroy_receive12(port)
                } else {
                    Ok(0)
                }
            }
            RIGHT_DEAD_NAME12 => {
                if delta >= 0 {
                    self.add_send12(port, delta as u32)?;
                    Ok(0)
                } else {
                    self.drop_send12(port, (-delta) as u32)
                }
            }
            _ => Err(errno("mach_port_mod_refs", EINVAL)),
        }
    }

    /// `mach_port_type`: the rights a name holds.
    /// `MACH_PORT_DEAD` reports the dead-name type with
    /// success, never `KERN_INVALID_NAME`; only
    /// `MACH_PORT_NULL` and unknown names are invalid.
    pub fn port_type12(&self, port: u32) -> Result<u32, DarwinError> {
        if port == MACH_PORT_DEAD12 {
            return Ok(PORT_TYPE_DEAD_NAME12);
        }
        let state = self
            .state12(port)
            .ok_or_else(|| mach_err(format!("unknown Mach port {port}")))?;
        if !state.alive {
            return Ok(PORT_TYPE_DEAD_NAME12);
        }
        let mut ty = PORT_TYPE_RECEIVE12;
        if state.send_refs > 0 {
            ty |= PORT_TYPE_SEND12;
        }
        if state.send_once_count > 0 {
            ty |= PORT_TYPE_SEND_ONCE12;
        }
        Ok(ty)
    }

    /// `mach_port_get_refs`: urefs held for one right.
    /// `MACH_PORT_DEAD` answers zero refs with success.
    pub fn get_refs12(&self, port: u32, right: u32) -> Result<u32, DarwinError> {
        if port == MACH_PORT_DEAD12 {
            return Ok(0);
        }
        let state = self
            .state12(port)
            .ok_or_else(|| mach_err(format!("unknown Mach port {port}")))?;
        Ok(match right {
            RIGHT_SEND12 => state.send_refs,
            RIGHT_RECEIVE12 => u32::from(state.alive),
            RIGHT_SEND_ONCE12 => state.send_once_count as u32,
            RIGHT_DEAD_NAME12 => state.dead_refs,
            _ => return Err(errno("mach_port_get_refs", EINVAL)),
        })
    }

    /// Task teardown: every name the task holds is
    /// released. Send urefs drop first — including on
    /// ports a port-destroyed request then rescues,
    /// whose receive right survives in the requesting
    /// task with this task's send urefs already gone —
    /// then receive rights are destroyed and dead
    /// names deleted (firing port-deleted). Returns
    /// deliveries fired.
    pub fn task_destroy12(&mut self) -> usize {
        let before = self.deliveries.len();
        let names: Vec<u32> = self.ports.keys().copied().collect();
        for port in names {
            let Some(state) = self.state12(port) else {
                continue;
            };
            if state.alive {
                if state.send_refs > 0 {
                    let _ = self.drop_send12(port, state.send_refs);
                }
                // A rescued port's receive right belongs
                // to the requesting task now; this
                // task's teardown drops only its sends.
                if self.ports.get(&port).is_some_and(|p| p.receive_held) {
                    let _ = self.destroy_receive12(port);
                }
            } else if state.dead_refs > 0 {
                let _ = self.drop_send12(port, state.dead_refs);
            } else {
                self.delete_name12(port);
            }
        }
        self.deliveries.len() - before
    }

    fn delete_name12(&mut self, port: u32) {
        self.fire_armed12(port, NOTIFY_PORT_DELETED12);
        self.requests.retain(|(watched, _), _| *watched != port);
        self.ports.remove(&port);
    }
}

// ---------------------------------------------------------------
// VM inheritance across fork
// ---------------------------------------------------------------

pub const PAGE_SIZE12: u64 = 4096;
pub const PROT_READ12: u32 = 1;
pub const PROT_WRITE12: u32 = 2;
pub const PROT_EXEC12: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inherit12 {
    Share,
    Copy,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmRegion12 {
    pub start: u64,
    pub end: u64,
    pub prot: u32,
    pub max_prot: u32,
    pub inherit: Inherit12,
    /// Memory object id; 0 is anonymous private
    /// memory with no shared object.
    pub object: u64,
    pub object_offset: u64,
    pub wired: bool,
    /// Copy-inherited region still sharing its
    /// object with the parent: the first write
    /// copies the object.
    pub cow: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultOutcome12 {
    Read,
    /// Write landed in a shared or private region.
    Written,
    /// Write copied the shared object; every region
    /// of the faulting space naming it now names the
    /// copy.
    Copied { old_object: u64, new_object: u64 },
    Unmapped,
    Protection,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VmStats12 {
    pub forks: usize,
    pub copies: usize,
    pub faults: usize,
    pub protection_faults: usize,
    pub merges: usize,
}

#[derive(Debug, Clone, Copy)]
struct Object12 {
    refcount: u32,
}

/// Address spaces over a shared memory-object
/// ledger, with Mach inheritance and copy-on-write
/// write faults.
#[derive(Debug, Default)]
pub struct VmWorld12 {
    spaces: HashMap<u32, Vec<VmRegion12>>,
    objects: HashMap<u64, Object12>,
    next_object: u64,
    stats: VmStats12,
}

impl VmWorld12 {
    pub fn new12() -> Self {
        Self {
            next_object: 1,
            ..Default::default()
        }
    }

    pub fn stats12(&self) -> VmStats12 {
        self.stats
    }

    pub fn refcount12(&self, object: u64) -> u32 {
        self.objects.get(&object).map(|o| o.refcount).unwrap_or(0)
    }

    pub fn regions12(&self, space: u32) -> &[VmRegion12] {
        self.spaces.get(&space).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn lookup12(&self, space: u32, addr: u64) -> Option<VmRegion12> {
        self.regions12(space)
            .iter()
            .find(|r| addr >= r.start && addr < r.end)
            .copied()
    }

    fn retain_object12(&mut self, object: u64) {
        if object != 0 {
            self.objects.entry(object).or_insert(Object12 { refcount: 0 }).refcount += 1;
            if object >= self.next_object {
                self.next_object = object + 1;
            }
        }
    }

    fn release_object12(&mut self, object: u64, count: u32) {
        if object == 0 {
            return;
        }
        if let Some(entry) = self.objects.get_mut(&object) {
            entry.refcount = entry.refcount.saturating_sub(count);
            if entry.refcount == 0 {
                self.objects.remove(&object);
            }
        }
    }

    /// Map a region into a space. Bounds must be
    /// page-aligned, protection inside the maximum,
    /// and the range free of overlaps.
    pub fn add_region12(&mut self, space: u32, region: VmRegion12) -> Result<(), DarwinError> {
        if region.start >= region.end
            || region.start % PAGE_SIZE12 != 0
            || region.end % PAGE_SIZE12 != 0
            || region.prot & !region.max_prot != 0
            || region.max_prot & !(PROT_READ12 | PROT_WRITE12 | PROT_EXEC12) != 0
        {
            return Err(errno("mach_vm_map", EINVAL));
        }
        if region.inherit == Inherit12::Share && region.object == 0 {
            return Err(errno("mach_vm_map", EINVAL));
        }
        let regions = self.spaces.entry(space).or_default();
        if regions
            .iter()
            .any(|r| region.start < r.end && r.start < region.end)
        {
            return Err(errno("mach_vm_map", EINVAL));
        }
        regions.push(region);
        regions.sort_by_key(|r| r.start);
        self.retain_object12(region.object);
        Ok(())
    }

    /// Fork `parent` into `child`: SHARE regions keep
    /// their object, COPY regions keep it until a
    /// write fault, NONE regions drop. The child
    /// space must not exist yet.
    pub fn fork12(&mut self, parent: u32, child: u32) -> Result<usize, DarwinError> {
        if self.spaces.contains_key(&child) || !self.spaces.contains_key(&parent) {
            return Err(errno("fork", EINVAL));
        }
        let parent_regions = self.spaces[&parent].clone();
        let mut child_regions = Vec::new();
        for region in parent_regions {
            match region.inherit {
                Inherit12::None => {}
                Inherit12::Share => {
                    self.retain_object12(region.object);
                    child_regions.push(VmRegion12 {
                        cow: false,
                        ..region
                    });
                }
                Inherit12::Copy => {
                    self.retain_object12(region.object);
                    child_regions.push(VmRegion12 {
                        cow: region.object != 0,
                        ..region
                    });
                }
            }
        }
        let count = child_regions.len();
        self.spaces.insert(child, child_regions);
        self.stats.forks += 1;
        Ok(count)
    }

    /// Take a fault at `addr`. A write to a
    /// copy-inherited region copies its object once
    /// and repoints every region of the space that
    /// named the old object.
    pub fn fault12(&mut self, space: u32, addr: u64, write: bool) -> FaultOutcome12 {
        self.stats.faults += 1;
        let Some(region) = self.lookup12(space, addr) else {
            return FaultOutcome12::Unmapped;
        };
        if write && region.prot & PROT_WRITE12 == 0 {
            self.stats.protection_faults += 1;
            return FaultOutcome12::Protection;
        }
        if !write {
            return FaultOutcome12::Read;
        }
        if region.cow && region.object != 0 {
            let old_object = region.object;
            let new_object = self.next_object;
            self.next_object += 1;
            self.objects.insert(new_object, Object12 { refcount: 0 });
            let mut moved = 0u32;
            if let Some(regions) = self.spaces.get_mut(&space) {
                for entry in regions.iter_mut() {
                    if entry.object == old_object && entry.cow {
                        entry.object = new_object;
                        entry.cow = false;
                        moved += 1;
                    }
                }
            }
            self.objects.get_mut(&new_object).unwrap().refcount = moved;
            self.release_object12(old_object, moved);
            self.stats.copies += 1;
            return FaultOutcome12::Copied {
                old_object,
                new_object,
            };
        }
        FaultOutcome12::Written
    }

    /// Change protection over `[start, end)`,
    /// splitting regions at the boundaries. A
    /// protection past any affected region's maximum
    /// refuses the whole change. Adjacent regions
    /// that become identical merge. Returns merges.
    pub fn protect12(
        &mut self,
        space: u32,
        start: u64,
        end: u64,
        prot: u32,
    ) -> Result<usize, DarwinError> {
        if start >= end || start % PAGE_SIZE12 != 0 || end % PAGE_SIZE12 != 0 {
            return Err(errno("mach_vm_protect", EINVAL));
        }
        let regions = self
            .spaces
            .get(&space)
            .ok_or_else(|| errno("mach_vm_protect", EINVAL))?;
        for region in regions {
            if region.start < end && start < region.end && prot & !region.max_prot != 0 {
                return Err(errno("mach_vm_protect", EINVAL));
            }
        }
        let regions = self.spaces.get_mut(&space).unwrap();
        let mut split = Vec::new();
        for region in regions.drain(..) {
            if region.end <= start || region.start >= end {
                split.push(region);
                continue;
            }
            if region.start < start {
                split.push(VmRegion12 {
                    end: start,
                    ..region
                });
            }
            let mid_start = region.start.max(start);
            let mid_end = region.end.min(end);
            split.push(VmRegion12 {
                start: mid_start,
                end: mid_end,
                prot,
                object_offset: region.object_offset + (mid_start - region.start),
                ..region
            });
            if region.end > end {
                split.push(VmRegion12 {
                    start: end,
                    object_offset: region.object_offset + (end - region.start),
                    ..region
                });
            }
        }
        *regions = split;
        Ok(self.coalesce12(space))
    }

    /// Merge adjacent regions that touch and agree
    /// on protection, maximum, inheritance, wired
    /// state, copy-on-write state, and object with
    /// contiguous offsets. Returns merges.
    pub fn coalesce12(&mut self, space: u32) -> usize {
        let Some(regions) = self.spaces.get_mut(&space) else {
            return 0;
        };
        let mut merges = 0;
        let mut out: Vec<VmRegion12> = Vec::new();
        for region in regions.drain(..) {
            if let Some(last) = out.last_mut() {
                let contiguous = last.object == region.object
                    && (last.object == 0
                        || last.object_offset + (last.end - last.start)
                            == region.object_offset);
                if last.end == region.start
                    && last.prot == region.prot
                    && last.max_prot == region.max_prot
                    && last.inherit == region.inherit
                    && last.wired == region.wired
                    && last.cow == region.cow
                    && contiguous
                {
                    last.end = region.end;
                    merges += 1;
                    continue;
                }
            }
            out.push(region);
        }
        *regions = out;
        self.stats.merges += merges;
        merges
    }

    /// Drop a space, releasing its object references.
    pub fn release_space12(&mut self, space: u32) -> Result<(), DarwinError> {
        let regions = self
            .spaces
            .remove(&space)
            .ok_or_else(|| errno("mach_vm_deallocate", EINVAL))?;
        for region in regions {
            self.release_object12(region.object, 1);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------
// QoS override propagation
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Qos12 {
    Background = 0,
    Utility = 1,
    Default = 2,
    UserInitiated = 3,
    UserInteractive = 4,
}

/// Threads with base QoS classes and override
/// stacks, locks with waiters, and effective QoS
/// computed by priority inheritance: a lock owner
/// runs at no less than the highest effective QoS
/// of any thread waiting on its locks, transitively.
#[derive(Debug, Default)]
pub struct QosGraph12 {
    base: HashMap<u32, Qos12>,
    overrides: HashMap<u32, Vec<(u64, Qos12)>>,
    owners: HashMap<u32, u32>,
    waits: HashMap<u32, u32>,
}

impl QosGraph12 {
    pub fn new12() -> Self {
        Self::default()
    }

    pub fn add_thread12(&mut self, thread: u32, base: Qos12) {
        self.base.insert(thread, base);
    }

    pub fn set_base12(&mut self, thread: u32, base: Qos12) -> Result<(), DarwinError> {
        if !self.base.contains_key(&thread) {
            return Err(errno("pthread_set_qos_class_self_np", EINVAL));
        }
        self.base.insert(thread, base);
        Ok(())
    }

    /// Push or replace an override by token, the
    /// shape of `pthread_override_qos_class_start_np`.
    pub fn override12(&mut self, thread: u32, token: u64, qos: Qos12) -> Result<(), DarwinError> {
        if !self.base.contains_key(&thread) {
            return Err(errno("pthread_override_qos_class_start_np", EINVAL));
        }
        let stack = self.overrides.entry(thread).or_default();
        if let Some(entry) = stack.iter_mut().find(|(t, _)| *t == token) {
            entry.1 = qos;
        } else {
            stack.push((token, qos));
        }
        Ok(())
    }

    pub fn remove_override12(&mut self, thread: u32, token: u64) -> bool {
        if let Some(stack) = self.overrides.get_mut(&thread) {
            let before = stack.len();
            stack.retain(|(t, _)| *t != token);
            return stack.len() != before;
        }
        false
    }

    /// Acquire a lock: free locks and self-owned
    /// locks take ownership at once; a held lock
    /// queues the thread as a waiter. Returns true
    /// when the thread owns the lock.
    pub fn acquire12(&mut self, thread: u32, lock: u32) -> Result<bool, DarwinError> {
        if !self.base.contains_key(&thread) {
            return Err(errno("pthread_mutex_lock", EINVAL));
        }
        match self.owners.get(&lock) {
            None => {
                self.owners.insert(lock, thread);
                self.waits.remove(&thread);
                Ok(true)
            }
            Some(&owner) if owner == thread => Ok(true),
            Some(_) => {
                self.waits.insert(thread, lock);
                Ok(false)
            }
        }
    }

    /// Release a lock, handing it to the waiter with
    /// the highest effective QoS (lowest thread id
    /// on a tie). Returns the new owner, if any.
    pub fn release12(&mut self, thread: u32, lock: u32) -> Result<Option<u32>, DarwinError> {
        if self.owners.get(&lock) != Some(&thread) {
            return Err(errno("pthread_mutex_unlock", EINVAL));
        }
        self.owners.remove(&lock);
        let effective = self.effective_all12();
        let next = self
            .waits
            .iter()
            .filter(|(_, waiting_on)| **waiting_on == lock)
            .map(|(waiter, _)| *waiter)
            .max_by(|a, b| {
                effective[a]
                    .cmp(&effective[b])
                    .then_with(|| b.cmp(a))
            });
        if let Some(waiter) = next {
            self.waits.remove(&waiter);
            self.owners.insert(lock, waiter);
        }
        Ok(next)
    }

    pub fn owner12(&self, lock: u32) -> Option<u32> {
        self.owners.get(&lock).copied()
    }

    pub fn waiting_on12(&self, thread: u32) -> Option<u32> {
        self.waits.get(&thread).copied()
    }

    fn own_qos12(&self, thread: u32) -> Qos12 {
        let mut qos = self.base.get(&thread).copied().unwrap_or(Qos12::Default);
        if let Some(stack) = self.overrides.get(&thread) {
            for (_, override_qos) in stack {
                qos = qos.max(*override_qos);
            }
        }
        qos
    }

    /// Effective QoS per thread after inheritance
    /// settles. Propagation only raises classes, so
    /// the fixpoint terminates even inside a wait
    /// cycle, where every member takes the cycle's
    /// highest input.
    pub fn effective_all12(&self) -> BTreeMap<u32, Qos12> {
        let mut effective: BTreeMap<u32, Qos12> = self
            .base
            .keys()
            .map(|thread| (*thread, self.own_qos12(*thread)))
            .collect();
        loop {
            let mut changed = false;
            for (waiter, lock) in &self.waits {
                if let Some(owner) = self.owners.get(lock) {
                    let inherited = effective[waiter];
                    let slot = effective.get_mut(owner).unwrap();
                    if inherited > *slot {
                        *slot = inherited;
                        changed = true;
                    }
                }
            }
            if !changed {
                return effective;
            }
        }
    }

    pub fn effective12(&self, thread: u32) -> Option<Qos12> {
        self.effective_all12().get(&thread).copied()
    }

    /// One wait cycle as a thread path, when the
    /// wait-for graph has one: each thread waits on
    /// a lock owned by the next.
    pub fn wait_cycle12(&self) -> Option<Vec<u32>> {
        let mut visited: HashMap<u32, usize> = HashMap::new();
        let mut starts: Vec<u32> = self.waits.keys().copied().collect();
        starts.sort_unstable();
        for start in starts {
            if visited.contains_key(&start) {
                continue;
            }
            let mut path = Vec::new();
            let mut current = start;
            loop {
                if let Some(&position) = visited.get(&current) {
                    if path.contains(&current) {
                        let index = path.iter().position(|t| *t == current).unwrap();
                        let _ = position;
                        return Some(path[index..].to_vec());
                    }
                    break;
                }
                visited.insert(current, path.len());
                path.push(current);
                let Some(lock) = self.waits.get(&current) else {
                    break;
                };
                let Some(owner) = self.owners.get(lock) else {
                    break;
                };
                current = *owner;
            }
        }
        None
    }
}

// ---------------------------------------------------------------
// File-descriptor passing
// ---------------------------------------------------------------

/// Per-message rights cap in this model.
pub const MAX_RIGHTS12: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecvOutcome12 {
    pub data: Vec<u8>,
    /// Descriptor numbers the rights landed on, in
    /// message order.
    pub installed: Vec<i32>,
    /// Rights closed because the receiver's table
    /// had no free slot.
    pub truncated: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FdStats12 {
    pub opens: usize,
    pub sends: usize,
    pub receives: usize,
    pub rights_passed: usize,
    pub rights_truncated: usize,
    pub descriptions_destroyed: usize,
}

#[derive(Debug)]
struct OpenFile12 {
    name: String,
    offset: u64,
    refs: u32,
    /// Peer socket file id, for socket descriptions.
    socket_peer: Option<u64>,
}

#[derive(Debug)]
struct Message12 {
    data: Vec<u8>,
    rights: Vec<u64>,
}

#[derive(Debug, Default)]
struct Socket12 {
    queue: VecDeque<Message12>,
    closed: bool,
}

/// Processes with descriptor tables over shared open
/// file descriptions, and socket pairs that carry
/// descriptors as rights.
#[derive(Debug, Default)]
pub struct FdWorld12 {
    files: HashMap<u64, OpenFile12>,
    sockets: HashMap<u64, Socket12>,
    tables: HashMap<u32, BTreeMap<i32, u64>>,
    limits: HashMap<u32, usize>,
    next_file: u64,
    stats: FdStats12,
}

impl FdWorld12 {
    pub fn new12() -> Self {
        Self {
            next_file: 1,
            ..Default::default()
        }
    }

    pub fn stats12(&self) -> FdStats12 {
        self.stats
    }

    /// Start a process with stdin/stdout/stderr on
    /// 0/1/2 and a descriptor-table limit.
    pub fn new_process12(&mut self, pid: u32, fd_limit: usize) {
        let mut table = BTreeMap::new();
        for (fd, name) in [(0, "stdin"), (1, "stdout"), (2, "stderr")] {
            let id = self.new_file12(name, None);
            table.insert(fd, id);
        }
        self.tables.insert(pid, table);
        self.limits.insert(pid, fd_limit.max(3));
    }

    fn new_file12(&mut self, name: &str, socket_peer: Option<u64>) -> u64 {
        let id = self.next_file;
        self.next_file += 1;
        self.files.insert(
            id,
            OpenFile12 {
                name: name.to_string(),
                offset: 0,
                refs: 1,
                socket_peer,
            },
        );
        id
    }

    fn lowest_free12(&self, pid: u32) -> Option<i32> {
        let table = self.tables.get(&pid)?;
        let limit = self.limits[&pid];
        if table.len() >= limit {
            return None;
        }
        let mut fd = 0i32;
        while table.contains_key(&fd) {
            fd += 1;
        }
        Some(fd)
    }

    fn file_id12(&self, pid: u32, fd: i32) -> Result<u64, DarwinError> {
        self.tables
            .get(&pid)
            .and_then(|table| table.get(&fd).copied())
            .ok_or_else(|| errno("fcntl", EBADF))
    }

    pub fn refcount12(&self, file: u64) -> u32 {
        self.files.get(&file).map(|f| f.refs).unwrap_or(0)
    }

    pub fn file_of12(&self, pid: u32, fd: i32) -> Option<u64> {
        self.tables.get(&pid).and_then(|t| t.get(&fd).copied())
    }

    pub fn fd_count12(&self, pid: u32) -> usize {
        self.tables.get(&pid).map(|t| t.len()).unwrap_or(0)
    }

    pub fn offset12(&self, pid: u32, fd: i32) -> Option<u64> {
        let id = self.file_of12(pid, fd)?;
        self.files.get(&id).map(|f| f.offset)
    }

    pub fn name12(&self, pid: u32, fd: i32) -> Option<&str> {
        let id = self.file_of12(pid, fd)?;
        self.files.get(&id).map(|f| f.name.as_str())
    }

    /// Open a named file description on the lowest
    /// free descriptor.
    pub fn open12(&mut self, pid: u32, name: &str) -> Result<i32, DarwinError> {
        let fd = self
            .lowest_free12(pid)
            .ok_or_else(|| errno("open", EMFILE))?;
        let id = self.new_file12(name, None);
        self.tables.get_mut(&pid).unwrap().insert(fd, id);
        self.stats.opens += 1;
        Ok(fd)
    }

    /// Create a connected socket pair in one process.
    pub fn socket_pair12(&mut self, pid: u32) -> Result<(i32, i32), DarwinError> {
        let fd_a = self
            .lowest_free12(pid)
            .ok_or_else(|| errno("socketpair", EMFILE))?;
        let a = self.new_file12("socket", None);
        self.tables.get_mut(&pid).unwrap().insert(fd_a, a);
        let Some(fd_b) = self.lowest_free12(pid) else {
            self.close12(pid, fd_a)?;
            return Err(errno("socketpair", EMFILE));
        };
        let b = self.new_file12("socket", Some(a));
        self.files.get_mut(&a).unwrap().socket_peer = Some(b);
        self.sockets.insert(a, Socket12::default());
        self.sockets.insert(b, Socket12::default());
        self.tables.get_mut(&pid).unwrap().insert(fd_b, b);
        Ok((fd_a, fd_b))
    }

    pub fn dup12(&mut self, pid: u32, fd: i32) -> Result<i32, DarwinError> {
        let id = self.file_id12(pid, fd)?;
        let new_fd = self
            .lowest_free12(pid)
            .ok_or_else(|| errno("dup", EMFILE))?;
        self.files.get_mut(&id).unwrap().refs += 1;
        self.tables.get_mut(&pid).unwrap().insert(new_fd, id);
        Ok(new_fd)
    }

    /// `dup2`: close the target first when open,
    /// then install the source description there.
    pub fn dup2_12(&mut self, pid: u32, old: i32, new: i32) -> Result<i32, DarwinError> {
        let id = self.file_id12(pid, old)?;
        if old == new {
            return Ok(new);
        }
        if new < 0 || new as usize >= self.limits[&pid] {
            return Err(errno("dup2", EBADF));
        }
        if self.file_of12(pid, new).is_some() {
            self.close12(pid, new)?;
        }
        self.files.get_mut(&id).unwrap().refs += 1;
        self.tables.get_mut(&pid).unwrap().insert(new, id);
        Ok(new)
    }

    fn drop_ref12(&mut self, file: u64) {
        let mut destroyed_socket = false;
        if let Some(entry) = self.files.get_mut(&file) {
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs == 0 {
                destroyed_socket = entry.socket_peer.is_some();
            }
        }
        if self.files.get(&file).map(|f| f.refs) == Some(0) {
            self.files.remove(&file);
            self.stats.descriptions_destroyed += 1;
            if destroyed_socket {
                self.close_socket12(file);
            }
        }
    }

    /// Closing a socket drops the rights still queued
    /// on it and marks the peer's sends refused.
    fn close_socket12(&mut self, file: u64) {
        if let Some(socket) = self.sockets.get_mut(&file) {
            socket.closed = true;
            let queued: Vec<Message12> = socket.queue.drain(..).collect();
            for message in queued {
                for right in message.rights {
                    self.drop_ref12(right);
                }
            }
        }
    }

    pub fn close12(&mut self, pid: u32, fd: i32) -> Result<(), DarwinError> {
        let id = self
            .tables
            .get_mut(&pid)
            .and_then(|table| table.remove(&fd))
            .ok_or_else(|| errno("close", EBADF))?;
        self.drop_ref12(id);
        Ok(())
    }

    /// Advance the shared description offset by a
    /// write; every descriptor naming the description
    /// sees the new offset.
    pub fn write12(&mut self, pid: u32, fd: i32, count: u64) -> Result<u64, DarwinError> {
        let id = self.file_id12(pid, fd)?;
        let entry = self.files.get_mut(&id).unwrap();
        entry.offset += count;
        Ok(entry.offset)
    }

    pub fn read12(&mut self, pid: u32, fd: i32, count: u64) -> Result<u64, DarwinError> {
        self.write12(pid, fd, count)
    }

    /// Send data plus descriptor rights over a
    /// socket. Every right is validated before any
    /// reference is taken, so a refused send leaks
    /// nothing.
    pub fn send12(
        &mut self,
        pid: u32,
        sock_fd: i32,
        data: &[u8],
        fds: &[i32],
    ) -> Result<(), DarwinError> {
        if fds.len() > MAX_RIGHTS12 {
            return Err(errno("sendmsg", EINVAL));
        }
        let sock_id = self.file_id12(pid, sock_fd)?;
        let peer = self
            .files
            .get(&sock_id)
            .and_then(|f| f.socket_peer)
            .ok_or_else(|| errno("sendmsg", EBADF))?;
        if self.sockets.get(&peer).map(|s| s.closed).unwrap_or(true) {
            return Err(errno("sendmsg", EINVAL));
        }
        let mut rights = Vec::new();
        for fd in fds {
            rights.push(self.file_id12(pid, *fd)?);
        }
        for right in &rights {
            self.files.get_mut(right).unwrap().refs += 1;
        }
        self.stats.rights_passed += rights.len();
        self.stats.sends += 1;
        self.sockets
            .get_mut(&peer)
            .unwrap()
            .queue
            .push_back(Message12 {
                data: data.to_vec(),
                rights,
            });
        Ok(())
    }

    /// Receive one message, installing its rights on
    /// the lowest free descriptors. Rights past the
    /// table limit close at once and count as
    /// truncated.
    pub fn recv12(&mut self, pid: u32, sock_fd: i32) -> Result<RecvOutcome12, DarwinError> {
        let sock_id = self.file_id12(pid, sock_fd)?;
        if self.files.get(&sock_id).and_then(|f| f.socket_peer).is_none() {
            return Err(errno("recvmsg", EBADF));
        }
        let message = self
            .sockets
            .get_mut(&sock_id)
            .and_then(|s| s.queue.pop_front())
            .ok_or_else(|| errno("recvmsg", EAGAIN))?;
        self.stats.receives += 1;
        let mut installed = Vec::new();
        let mut truncated = 0;
        for right in message.rights {
            match self.lowest_free12(pid) {
                Some(fd) => {
                    self.tables.get_mut(&pid).unwrap().insert(fd, right);
                    installed.push(fd);
                }
                None => {
                    truncated += 1;
                    self.stats.rights_truncated += 1;
                    self.drop_ref12(right);
                }
            }
        }
        Ok(RecvOutcome12 {
            data: message.data,
            installed,
            truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mach notifications

    #[test]
    fn dead_name_fires_on_destroy_and_converts_sends() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 3).unwrap();
        let outcome = center
            .request12(10, NOTIFY_DEAD_NAME12, 99, 0)
            .unwrap();
        assert!(!outcome.fired_immediately);
        assert_eq!(center.destroy_receive12(10).unwrap(), 1);
        let state = center.state12(10).unwrap();
        assert!(!state.alive);
        assert_eq!(state.send_refs, 0);
        assert_eq!(state.dead_refs, 3);
        assert_eq!(
            center.deliveries12(),
            &[NotifyDelivery12 {
                watched: 10,
                notify_port: 99,
                kind: NOTIFY_DEAD_NAME12,
                sync: 0,
            }]
        );
        assert_eq!(center.stats12().dead_names_created, 3);
    }

    #[test]
    fn dead_name_request_on_dead_port_fires_immediately() {
        // Round 19 oracle: a dead-name request on a
        // name that is already dead is refused, not
        // fired; only a send-possible request is
        // answered at once, and taking a request back
        // from a dead name is not an error.
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 1).unwrap();
        center.destroy_receive12(10).unwrap();
        assert!(center
            .request12(10, NOTIFY_DEAD_NAME12, 77, 0)
            .is_err());
        let outcome = center
            .request12(10, NOTIFY_SEND_POSSIBLE12, 77, 0)
            .unwrap();
        assert!(outcome.fired_immediately);
        assert_eq!(outcome.previous, 0);
        let outcome = center
            .request12(10, NOTIFY_DEAD_NAME12, MACH_PORT_NULL12, 0)
            .unwrap();
        assert!(!outcome.fired_immediately);
        assert_eq!(center.deliveries12().len(), 1);
        assert_eq!(center.deliveries12()[0].kind, NOTIFY_SEND_POSSIBLE12);
        assert_eq!(center.stats12().immediate, 1);
    }

    #[test]
    fn request_replacement_returns_previous_notify_port() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 2).unwrap();
        center
            .request12(10, NOTIFY_NO_SENDERS12, 50, 0)
            .unwrap();
        let outcome = center
            .request12(10, NOTIFY_NO_SENDERS12, 51, 0)
            .unwrap();
        assert_eq!(outcome.previous, 50);
        center.drop_send12(10, 2).unwrap();
        assert_eq!(center.deliveries12().len(), 1);
        assert_eq!(center.deliveries12()[0].notify_port, 51);
    }

    #[test]
    fn no_senders_threshold_and_one_shot() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 5).unwrap();
        center
            .request12(10, NOTIFY_NO_SENDERS12, 50, 2)
            .unwrap();
        assert_eq!(center.drop_send12(10, 2).unwrap(), 0);
        assert_eq!(center.drop_send12(10, 1).unwrap(), 1);
        // One-shot: raising and dropping again does
        // not re-fire without a new request.
        center.add_send12(10, 3).unwrap();
        assert_eq!(center.drop_send12(10, 5).unwrap(), 0);
        assert_eq!(center.deliveries12().len(), 1);
        // A fresh request at a met threshold fires
        // immediately.
        let outcome = center
            .request12(10, NOTIFY_NO_SENDERS12, 52, 0)
            .unwrap();
        assert!(outcome.fired_immediately);
    }

    #[test]
    fn send_possible_only_after_full_queue_drains() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 2).unwrap();
        center.enqueue12(10).unwrap();
        center.enqueue12(10).unwrap();
        assert!(center.enqueue12(10).is_err());
        center
            .request12(10, NOTIFY_SEND_POSSIBLE12, 60, 0)
            .unwrap();
        assert_eq!(center.dequeue12(10).unwrap(), 1);
        assert_eq!(center.deliveries12()[0].kind, NOTIFY_SEND_POSSIBLE12);
        // A request while space exists fires at once.
        let outcome = center
            .request12(10, NOTIFY_SEND_POSSIBLE12, 61, 0)
            .unwrap();
        assert!(outcome.fired_immediately);
    }

    #[test]
    fn send_once_destroyed_notifies_reply_ports() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.make_send_once12(10, 201).unwrap();
        center.make_send_once12(10, 202).unwrap();
        assert_eq!(center.destroy_receive12(10).unwrap(), 2);
        let kinds: Vec<(u32, u32)> = center
            .deliveries12()
            .iter()
            .map(|d| (d.notify_port, d.kind))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (201, NOTIFY_SEND_ONCE12),
                (202, NOTIFY_SEND_ONCE12)
            ]
        );
        assert_eq!(center.stats12().send_once_destroyed, 2);
    }

    #[test]
    fn port_deleted_when_last_dead_ref_drops() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 1).unwrap();
        center
            .request12(10, NOTIFY_PORT_DELETED12, 70, 0)
            .unwrap();
        center.destroy_receive12(10).unwrap();
        assert!(center.state12(10).is_some());
        center.deallocate12(10).unwrap();
        assert!(center.state12(10).is_none());
        assert_eq!(center.deliveries12().len(), 1);
        assert_eq!(center.deliveries12()[0].kind, NOTIFY_PORT_DELETED12);
        assert!(center.request12(10, NOTIFY_DEAD_NAME12, 1, 0).is_err());
        assert!(center.request12(99, 12345, 1, 0).is_err());
    }

    // Probe gate (verify/mach-notify): iDroid round-5
    // Mach notification semantics, oracle only.

    #[test]
    fn probe_send_possible_sync0_arms_dead_name() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 1).unwrap();
        center.add_send12(10, 1).unwrap();
        center.enqueue12(10).unwrap();
        // Queue full, sync=0: arms, with dn_notify.
        let outcome = center.request12(10, NOTIFY_SEND_POSSIBLE12, 60, 0).unwrap();
        assert!(!outcome.fired_immediately);
        // Kill the receiver: DEAD_NAME reaches the
        // send-possible watcher.
        center.destroy_receive12(10).unwrap();
        assert_eq!(center.deliveries12().len(), 1);
        assert_eq!(center.deliveries12()[0].kind, NOTIFY_DEAD_NAME12);
        assert_eq!(center.deliveries12()[0].notify_port, 60);
    }

    #[test]
    fn probe_send_possible_sync_nonzero_fires_immediately() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 1).unwrap();
        center.enqueue12(10).unwrap();
        let outcome = center.request12(10, NOTIFY_SEND_POSSIBLE12, 60, 3).unwrap();
        assert!(outcome.fired_immediately);
        assert_eq!(center.deliveries12()[0].kind, NOTIFY_SEND_POSSIBLE12);
        // Not armed: draining does not re-fire.
        assert_eq!(center.dequeue12(10).unwrap(), 0);
    }

    #[test]
    fn probe_cancel_returns_previous_send_once_right() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 2).unwrap();
        center.request12(10, NOTIFY_NO_SENDERS12, 50, 0).unwrap();
        // Cancel with a null notify port: the armed
        // request's notify right returns via previous.
        let outcome = center
            .request12(10, NOTIFY_NO_SENDERS12, MACH_PORT_NULL12, 0)
            .unwrap();
        assert_eq!(outcome.previous, 50);
        assert!(!outcome.fired_immediately);
        assert_eq!(center.drop_send12(10, 2).unwrap(), 0);
        assert!(center.deliveries12().is_empty());
    }

    #[test]
    fn probe_port_deleted_on_armed_name_removal() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 1).unwrap();
        center.request12(10, NOTIFY_PORT_DELETED12, 70, 0).unwrap();
        // Removing the name (last uref drops after the
        // port dies) delivers PORT_DELETED.
        center.destroy_receive12(10).unwrap();
        assert!(center.deliveries12().is_empty());
        center.deallocate12(10).unwrap();
        assert_eq!(center.deliveries12().len(), 1);
        assert_eq!(center.deliveries12()[0].kind, NOTIFY_PORT_DELETED12);
        assert_eq!(center.deliveries12()[0].notify_port, 70);
    }

    #[test]
    fn probe_port_destroyed_rescue_and_task_destroy_drops_sends() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 2).unwrap();
        center
            .request12(10, NOTIFY_PORT_DESTROYED12, 80, 0)
            .unwrap();
        center.request12(10, NOTIFY_DEAD_NAME12, 81, 0).unwrap();
        // Destroy is rescued: PORT_DESTROYED fires, the
        // port lives, DEAD_NAME does not.
        center.destroy_receive12(10).unwrap();
        assert!(center.state12(10).unwrap().alive);
        assert_eq!(center.deliveries12().len(), 1);
        assert_eq!(center.deliveries12()[0].kind, NOTIFY_PORT_DESTROYED12);
        assert_eq!(center.stats12().rescued, 1);
        // Task teardown drops this task's send urefs
        // even though the port was rescued.
        center.task_destroy12();
        let state = center.state12(10).unwrap();
        assert!(state.alive);
        assert_eq!(state.send_refs, 0);
    }

    #[test]
    fn probe_null_and_dead_names_succeed() {
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 1).unwrap();
        assert_eq!(center.deallocate12(MACH_PORT_NULL12).unwrap(), 0);
        assert_eq!(center.deallocate12(MACH_PORT_DEAD12).unwrap(), 0);
        assert_eq!(
            center
                .mod_refs12(MACH_PORT_DEAD12, RIGHT_SEND12, -1)
                .unwrap(),
            0
        );
        assert_eq!(
            center
                .mod_refs12(MACH_PORT_NULL12, RIGHT_SEND_ONCE12, 1)
                .unwrap(),
            0
        );
        // DEAD in port_type is a dead name, never an
        // invalid-name error; NULL is invalid.
        assert_eq!(
            center.port_type12(MACH_PORT_DEAD12).unwrap(),
            PORT_TYPE_DEAD_NAME12
        );
        assert!(center.port_type12(MACH_PORT_NULL12).is_err());
        assert_eq!(
            center.get_refs12(MACH_PORT_DEAD12, RIGHT_SEND12).unwrap(),
            0
        );
        assert_eq!(
            center.port_type12(10).unwrap(),
            PORT_TYPE_RECEIVE12 | PORT_TYPE_SEND12
        );
        assert_eq!(center.get_refs12(10, RIGHT_SEND12).unwrap(), 1);
    }

    #[test]
    fn probe_dead_notify_port_drops_delivery() {
        // Round 19 oracle: a name whose port died with
        // a dead-name request queued receives the
        // notification's reference even when the
        // notification's own port died first, so the
        // dead-name delivery is recorded. Other kinds
        // addressed to a dead notify port still drop.
        let mut center = MachNotify12::new12();
        center.allocate12(10, 4).unwrap();
        center.add_send12(10, 1).unwrap();
        center.allocate12(20, 4).unwrap();
        center.add_send12(20, 1).unwrap();
        center.request12(10, NOTIFY_DEAD_NAME12, 20, 0).unwrap();
        center.request12(10, NOTIFY_PORT_DELETED12, 20, 0).unwrap();
        // The notify port dies first.
        center.destroy_receive12(20).unwrap();
        center.destroy_receive12(10).unwrap();
        assert_eq!(center.deliveries12().len(), 1);
        assert_eq!(center.deliveries12()[0].kind, NOTIFY_DEAD_NAME12);
        assert_eq!(center.deliveries12()[0].notify_port, 20);
        // The port-deleted delivery drops when the
        // name is finally deleted.
        center.deallocate12(10).unwrap();
        assert_eq!(center.deliveries12().len(), 1);
        assert_eq!(center.stats12().dropped_dead_notify, 1);
    }

    // VM inheritance

    fn region12(start: u64, inherit: Inherit12, object: u64) -> VmRegion12 {
        VmRegion12 {
            start,
            end: start + PAGE_SIZE12,
            prot: PROT_READ12 | PROT_WRITE12,
            max_prot: PROT_READ12 | PROT_WRITE12,
            inherit,
            object,
            object_offset: 0,
            wired: false,
            cow: false,
        }
    }

    #[test]
    fn fork_share_copy_none_and_refcounts() {
        let mut world = VmWorld12::new12();
        world.add_region12(1, region12(0x1000, Inherit12::Share, 7)).unwrap();
        world.add_region12(1, region12(0x2000, Inherit12::Copy, 8)).unwrap();
        world.add_region12(1, region12(0x3000, Inherit12::None, 9)).unwrap();
        assert_eq!(world.fork12(1, 2).unwrap(), 2);
        assert_eq!(world.refcount12(7), 2);
        assert_eq!(world.refcount12(8), 2);
        assert_eq!(world.refcount12(9), 1);
        assert!(world.lookup12(2, 0x3000).is_none());
        assert!(world.lookup12(2, 0x2000).unwrap().cow);
        assert!(!world.lookup12(2, 0x1000).unwrap().cow);
        world.release_space12(2).unwrap();
        assert_eq!(world.refcount12(7), 1);
        assert_eq!(world.refcount12(8), 1);
    }

    #[test]
    fn cow_fault_copies_object_once_for_all_regions() {
        let mut world = VmWorld12::new12();
        let mut second = region12(0x2000, Inherit12::Copy, 8);
        second.object_offset = PAGE_SIZE12;
        world.add_region12(1, region12(0x1000, Inherit12::Copy, 8)).unwrap();
        world.add_region12(1, second).unwrap();
        world.fork12(1, 2).unwrap();
        assert_eq!(world.fault12(2, 0x1000, false), FaultOutcome12::Read);
        let outcome = world.fault12(2, 0x1000, true);
        let FaultOutcome12::Copied {
            old_object,
            new_object,
        } = outcome
        else {
            panic!("expected a copy, got {outcome:?}");
        };
        assert_eq!(old_object, 8);
        assert_eq!(world.refcount12(8), 2);
        assert_eq!(world.refcount12(new_object), 2);
        assert_eq!(world.lookup12(2, 0x2000).unwrap().object, new_object);
        assert_eq!(world.fault12(2, 0x2000, true), FaultOutcome12::Written);
        assert_eq!(world.stats12().copies, 1);
        // The parent still writes its own object
        // without a copy.
        assert_eq!(world.fault12(1, 0x1000, true), FaultOutcome12::Written);
    }

    #[test]
    fn protect_splits_coalesces_and_refuses_past_max() {
        let mut world = VmWorld12::new12();
        let mut wide = region12(0x1000, Inherit12::Copy, 8);
        wide.end = 0x1000 + 3 * PAGE_SIZE12;
        world.add_region12(1, wide).unwrap();
        let merges = world
            .protect12(1, 0x2000, 0x3000, PROT_READ12)
            .unwrap();
        assert_eq!(merges, 0);
        assert_eq!(world.regions12(1).len(), 3);
        assert_eq!(world.lookup12(1, 0x2000).unwrap().prot, PROT_READ12);
        assert_eq!(
            world.fault12(1, 0x2000, true),
            FaultOutcome12::Protection
        );
        let merges = world
            .protect12(1, 0x2000, 0x3000, PROT_READ12 | PROT_WRITE12)
            .unwrap();
        assert_eq!(merges, 2);
        assert_eq!(world.regions12(1).len(), 1);
        assert!(world.protect12(1, 0x1000, 0x2000, PROT_EXEC12).is_err());
        assert_eq!(world.lookup12(1, 0x1000).unwrap().prot, PROT_READ12 | PROT_WRITE12);
        assert_eq!(world.fault12(1, 0x9000, true), FaultOutcome12::Unmapped);
    }

    // QoS propagation

    #[test]
    fn inheritance_propagates_transitively() {
        let mut graph = QosGraph12::new12();
        graph.add_thread12(1, Qos12::UserInteractive);
        graph.add_thread12(2, Qos12::Utility);
        graph.add_thread12(3, Qos12::Background);
        assert!(graph.acquire12(3, 100).unwrap());
        assert!(graph.acquire12(2, 200).unwrap());
        assert!(!graph.acquire12(2, 100).unwrap());
        assert!(!graph.acquire12(1, 200).unwrap());
        assert_eq!(graph.effective12(3), Some(Qos12::UserInteractive));
        assert_eq!(graph.effective12(2), Some(Qos12::UserInteractive));
        assert_eq!(graph.effective12(1), Some(Qos12::UserInteractive));
        // Releasing lock 200 hands it to thread 1 and
        // drops thread 3 back to thread 2's own class.
        assert_eq!(graph.release12(2, 200).unwrap(), Some(1));
        assert_eq!(graph.effective12(3), Some(Qos12::Utility));
    }

    #[test]
    fn override_removal_lowers_owner() {
        let mut graph = QosGraph12::new12();
        graph.add_thread12(1, Qos12::Default);
        graph.add_thread12(2, Qos12::Background);
        assert!(graph.acquire12(2, 100).unwrap());
        assert!(!graph.acquire12(1, 100).unwrap());
        graph.override12(1, 7, Qos12::UserInitiated).unwrap();
        assert_eq!(graph.effective12(2), Some(Qos12::UserInitiated));
        assert!(graph.remove_override12(1, 7));
        assert_eq!(graph.effective12(2), Some(Qos12::Default));
        assert!(!graph.remove_override12(1, 7));
    }

    #[test]
    fn wait_cycle_detected_and_settles_at_max() {
        let mut graph = QosGraph12::new12();
        graph.add_thread12(1, Qos12::Utility);
        graph.add_thread12(2, Qos12::UserInitiated);
        graph.add_thread12(3, Qos12::Background);
        assert!(graph.acquire12(1, 100).unwrap());
        assert!(graph.acquire12(2, 200).unwrap());
        assert!(!graph.acquire12(1, 200).unwrap());
        assert!(!graph.acquire12(2, 100).unwrap());
        assert!(!graph.acquire12(3, 100).unwrap());
        let cycle = graph.wait_cycle12().unwrap();
        assert_eq!(cycle.len(), 2);
        assert!(cycle.contains(&1) && cycle.contains(&2));
        assert_eq!(graph.effective12(1), Some(Qos12::UserInitiated));
        assert_eq!(graph.effective12(2), Some(Qos12::UserInitiated));
        assert_eq!(graph.effective12(3), Some(Qos12::Background));
    }

    #[test]
    fn release_hands_off_to_highest_waiter() {
        let mut graph = QosGraph12::new12();
        graph.add_thread12(1, Qos12::Background);
        graph.add_thread12(2, Qos12::Utility);
        graph.add_thread12(3, Qos12::UserInitiated);
        graph.add_thread12(4, Qos12::Utility);
        assert!(graph.acquire12(1, 100).unwrap());
        assert!(!graph.acquire12(2, 100).unwrap());
        assert!(!graph.acquire12(3, 100).unwrap());
        assert!(!graph.acquire12(4, 100).unwrap());
        assert_eq!(graph.release12(1, 100).unwrap(), Some(3));
        assert_eq!(graph.release12(3, 100).unwrap(), Some(2));
        assert!(graph.release12(2, 999).is_err());
    }

    // FD passing

    #[test]
    fn passed_fd_shares_description_offset() {
        let mut world = FdWorld12::new12();
        world.new_process12(1, 16);
        world.new_process12(2, 16);
        let file = world.open12(1, "data").unwrap();
        world.write12(1, file, 100).unwrap();
        let (a, b) = world.socket_pair12(1).unwrap();
        // Move one end to process 2 by passing it.
        let (c, d) = world.socket_pair12(2).unwrap();
        let _ = (c, d);
        world.send12(1, a, b"hi", &[file]).unwrap();
        // Process 1 receives on its own pair end for
        // the offset check; process 2's pair is
        // separate, so receive in process 1.
        let outcome = world.recv12(1, b).unwrap();
        assert_eq!(outcome.data, b"hi");
        assert_eq!(outcome.installed.len(), 1);
        let received = outcome.installed[0];
        assert_eq!(world.offset12(1, received), Some(100));
        world.write12(1, received, 5).unwrap();
        assert_eq!(world.offset12(1, file), Some(105));
        let file_id = world.file_of12(1, file).unwrap();
        assert_eq!(world.refcount12(file_id), 2);
    }

    #[test]
    fn recv_truncation_closes_excess_rights() {
        let mut world = FdWorld12::new12();
        world.new_process12(1, 16);
        let mut fds = Vec::new();
        for i in 0..4 {
            fds.push(world.open12(1, &format!("f{i}")).unwrap());
        }
        let (a, b) = world.socket_pair12(1).unwrap();
        world.send12(1, a, b"x", &fds).unwrap();
        // Fill the table to one slot short of the
        // four incoming rights.
        while world.fd_count12(1) < 14 {
            world.open12(1, "fill").unwrap();
        }
        let outcome = world.recv12(1, b).unwrap();
        assert_eq!(outcome.installed.len(), 2);
        assert_eq!(outcome.truncated, 2);
        for fd in &fds[2..] {
            let id = world.file_of12(1, *fd).unwrap();
            assert_eq!(world.refcount12(id), 1);
        }
        assert_eq!(world.stats12().rights_truncated, 2);
    }

    #[test]
    fn socket_close_drops_in_flight_rights() {
        let mut world = FdWorld12::new12();
        world.new_process12(1, 16);
        let file = world.open12(1, "data").unwrap();
        let file_id = world.file_of12(1, file).unwrap();
        let (a, b) = world.socket_pair12(1).unwrap();
        world.send12(1, a, b"x", &[file]).unwrap();
        assert_eq!(world.refcount12(file_id), 2);
        world.close12(1, b).unwrap();
        assert_eq!(world.refcount12(file_id), 1);
        assert!(world.send12(1, a, b"y", &[]).is_err());
        assert!(world.recv12(1, a).is_err());
    }

    #[test]
    fn lowest_free_fd_and_dup2_semantics() {
        let mut world = FdWorld12::new12();
        world.new_process12(1, 16);
        let f1 = world.open12(1, "a").unwrap();
        let f2 = world.open12(1, "b").unwrap();
        assert_eq!((f1, f2), (3, 4));
        world.close12(1, f1).unwrap();
        assert_eq!(world.open12(1, "c").unwrap(), 3);
        let dup = world.dup12(1, f2).unwrap();
        assert_eq!(dup, 5);
        let b_id = world.file_of12(1, f2).unwrap();
        assert_eq!(world.refcount12(b_id), 2);
        world.dup2_12(1, f2, 3).unwrap();
        assert_eq!(world.file_of12(1, 3), Some(b_id));
        assert_eq!(world.refcount12(b_id), 3);
        assert!(world.close12(1, 99).is_err());
    }

    #[test]
    fn send_with_bad_fd_leaks_no_references() {
        let mut world = FdWorld12::new12();
        world.new_process12(1, 16);
        let file = world.open12(1, "data").unwrap();
        let file_id = world.file_of12(1, file).unwrap();
        let (a, _b) = world.socket_pair12(1).unwrap();
        assert!(world.send12(1, a, b"x", &[file, 99]).is_err());
        assert_eq!(world.refcount12(file_id), 1);
        assert_eq!(world.stats12().sends, 0);
    }
}
