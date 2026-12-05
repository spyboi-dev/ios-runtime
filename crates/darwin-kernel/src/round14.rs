//! Round 14: Mach port rights transfer, VM inheritance across fork
//! with copy-on-write fault resolution, signal delivery masking with
//! queued real-time signals, kqueue knote filter operations.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

// ---------- Mach port rights transfer ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right14 {
    Receive,
    Send,
    SendOnce,
    DeadName,
}

/// Copy-in dispositions, as in `mach_msg` type descriptors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition14 {
    CopySend,
    MakeSend,
    MakeSendOnce,
    MoveReceive,
    MoveSend,
    MoveSendOnce,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortError14 {
    UnknownTask(u32),
    UnknownName { task: u32, name: u32 },
    WrongRight { held: Right14, disposition: Disposition14 },
    DeadName { task: u32, name: u32 },
    NoReceiver { port: u32 },
    UrefOverflow { task: u32, name: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortNotice14 {
    /// A send or send-once entry became a dead name because the
    /// receive right was destroyed.
    DeadName { task: u32, name: u32, port: u32 },
    /// The last send reference vanished; the receiver is told.
    NoSenders { port: u32, receiver_task: u32 },
    /// The receive right changed hands.
    ReceiverMoved { port: u32, from: u32, to: u32 },
}

#[derive(Debug, Clone)]
struct PortEntry14 {
    port: u32,
    right: Right14,
    urefs: u32,
}

#[derive(Debug, Clone)]
struct Port14 {
    receiver: Option<u32>,
    send_refs: u64,
    send_once_refs: u64,
    alive: bool,
    no_senders_armed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortStats14 {
    pub transfers: u64,
    pub dead_conversions: u64,
    pub no_senders_fired: u64,
    pub rights_created: u64,
    pub rights_destroyed: u64,
}

/// Mach port name spaces with rights transfer. Each task holds named
/// entries; a port has at most one receive right across all tasks.
/// Send references are counted per entry (urefs) and in aggregate on
/// the port, so destroying the last send uref fires no-senders and
/// destroying the receive right converts every send entry to a dead
/// name. Transfers validate the disposition against the held right
/// before mutating anything, so a refused transfer changes nothing.
#[derive(Debug, Default)]
pub struct PortSpace14 {
    tasks: HashMap<u32, BTreeMap<u32, PortEntry14>>,
    ports: HashMap<u32, Port14>,
    next_port: u32,
    next_name: HashMap<u32, u32>,
    pub stats: PortStats14,
}

impl PortSpace14 {
    pub fn new14() -> Self {
        Self::default()
    }

    fn fresh_name14(&mut self, task: u32) -> u32 {
        let next = self.next_name.entry(task).or_insert(1);
        let name = *next;
        *next += 1;
        name
    }

    fn entry14(&self, task: u32, name: u32) -> Result<&PortEntry14, PortError14> {
        self.tasks
            .get(&task)
            .ok_or(PortError14::UnknownTask(task))?
            .get(&name)
            .ok_or(PortError14::UnknownName { task, name })
    }

    /// Allocate a port and install its receive right in `task`.
    pub fn allocate_receive14(&mut self, task: u32) -> u32 {
        self.next_port += 1;
        let port = self.next_port;
        self.ports.insert(
            port,
            Port14 {
                receiver: Some(task),
                send_refs: 0,
                send_once_refs: 0,
                alive: true,
                no_senders_armed: true,
            },
        );
        let name = self.fresh_name14(task);
        self.tasks.entry(task).or_default().insert(
            name,
            PortEntry14 {
                port,
                right: Right14::Receive,
                urefs: 1,
            },
        );
        self.stats.rights_created += 1;
        name
    }

    pub fn right_of14(&self, task: u32, name: u32) -> Option<Right14> {
        self.entry14(task, name).ok().map(|e| e.right)
    }

    pub fn urefs14(&self, task: u32, name: u32) -> Option<u32> {
        self.entry14(task, name).ok().map(|e| e.urefs)
    }

    pub fn port_of14(&self, task: u32, name: u32) -> Option<u32> {
        self.entry14(task, name).ok().map(|e| e.port)
    }

    pub fn receiver14(&self, port: u32) -> Option<u32> {
        self.ports.get(&port).and_then(|p| p.receiver)
    }

    pub fn send_refs14(&self, port: u32) -> u64 {
        self.ports.get(&port).map(|p| p.send_refs).unwrap_or(0)
    }

    /// Install a send or send-once entry for `port` in `task`,
    /// folding into an existing entry of the same right by bumping
    /// its urefs, as Mach does.
    fn install_send14(&mut self, task: u32, port: u32, once: bool) -> u32 {
        let want = if once { Right14::SendOnce } else { Right14::Send };
        if let Some(names) = self.tasks.get_mut(&task) {
            for (name, entry) in names.iter_mut() {
                if entry.port == port && entry.right == want {
                    entry.urefs += 1;
                    let p = self.ports.get_mut(&port).expect("port exists");
                    if once {
                        p.send_once_refs += 1;
                    } else {
                        p.send_refs += 1;
                    }
                    return *name;
                }
            }
        }
        let name = self.fresh_name14(task);
        self.tasks.entry(task).or_default().insert(
            name,
            PortEntry14 {
                port,
                right: want,
                urefs: 1,
            },
        );
        let p = self.ports.get_mut(&port).expect("port exists");
        if once {
            p.send_once_refs += 1;
        } else {
            p.send_refs += 1;
        }
        self.stats.rights_created += 1;
        name
    }

    /// Drop one uref from an entry, removing it at zero and updating
    /// the port aggregate. Returns notices fired by the drop.
    fn drop_uref14(&mut self, task: u32, name: u32) -> Vec<PortNotice14> {
        let mut notices = Vec::new();
        let (port, right, zero) = {
            let entry = self
                .tasks
                .get_mut(&task)
                .and_then(|names| names.get_mut(&name))
                .expect("entry checked by caller");
            entry.urefs -= 1;
            (entry.port, entry.right, entry.urefs == 0)
        };
        if zero {
            self.tasks.get_mut(&task).unwrap().remove(&name);
            self.stats.rights_destroyed += 1;
        }
        match right {
            Right14::Send => {
                let p = self.ports.get_mut(&port).expect("port exists");
                p.send_refs -= 1;
                if p.send_refs == 0 && p.alive && p.no_senders_armed {
                    if let Some(receiver_task) = p.receiver {
                        notices.push(PortNotice14::NoSenders {
                            port,
                            receiver_task,
                        });
                        self.stats.no_senders_fired += 1;
                    }
                }
            }
            Right14::SendOnce => {
                self.ports.get_mut(&port).expect("port exists").send_once_refs -= 1;
            }
            _ => {}
        }
        notices
    }

    /// Destroy one uref of the named right. Destroying the receive
    /// right kills the port: every send and send-once entry in every
    /// task becomes a dead name and a notice is recorded for each.
    pub fn destroy_right14(
        &mut self,
        task: u32,
        name: u32,
    ) -> Result<Vec<PortNotice14>, PortError14> {
        let entry = self.entry14(task, name)?.clone();
        if entry.right == Right14::DeadName {
            // Dead names are destroyed silently, one uref at a time.
            let zero = {
                let e = self
                    .tasks
                    .get_mut(&task)
                    .unwrap()
                    .get_mut(&name)
                    .unwrap();
                e.urefs -= 1;
                e.urefs == 0
            };
            if zero {
                self.tasks.get_mut(&task).unwrap().remove(&name);
                self.stats.rights_destroyed += 1;
            }
            return Ok(Vec::new());
        }
        if entry.right == Right14::Receive {
            self.tasks.get_mut(&task).unwrap().remove(&name);
            self.stats.rights_destroyed += 1;
            let port = entry.port;
            {
                let p = self.ports.get_mut(&port).expect("port exists");
                p.receiver = None;
                p.alive = false;
            }
            let mut notices = Vec::new();
            let task_ids: Vec<u32> = self.tasks.keys().copied().collect();
            for t in task_ids {
                let names: Vec<u32> = self
                    .tasks
                    .get(&t)
                    .map(|m| m.keys().copied().collect())
                    .unwrap_or_default();
                for n in names {
                    let e = self.tasks.get_mut(&t).unwrap().get_mut(&n).unwrap();
                    if e.port == port
                        && matches!(e.right, Right14::Send | Right14::SendOnce)
                    {
                        e.right = Right14::DeadName;
                        self.stats.dead_conversions += 1;
                        notices.push(PortNotice14::DeadName {
                            task: t,
                            name: n,
                            port,
                        });
                    }
                }
            }
            return Ok(notices);
        }
        Ok(self.drop_uref14(task, name))
    }

    /// Transfer a right from one task to another under a copy-in
    /// disposition. Returns the destination name and any notices.
    /// The disposition is validated against the held right first;
    /// a mismatch refuses without changing either space.
    pub fn transfer14(
        &mut self,
        from_task: u32,
        name: u32,
        disposition: Disposition14,
        to_task: u32,
    ) -> Result<(u32, Vec<PortNotice14>), PortError14> {
        let entry = self.entry14(from_task, name)?.clone();
        if entry.right == Right14::DeadName {
            return Err(PortError14::DeadName {
                task: from_task,
                name,
            });
        }
        let port = entry.port;
        let required = match disposition {
            Disposition14::CopySend | Disposition14::MoveSend => Right14::Send,
            Disposition14::MakeSend | Disposition14::MakeSendOnce | Disposition14::MoveReceive => {
                Right14::Receive
            }
            Disposition14::MoveSendOnce => Right14::SendOnce,
        };
        if entry.right != required {
            return Err(PortError14::WrongRight {
                held: entry.right,
                disposition,
            });
        }
        if entry.urefs == u32::MAX && disposition == Disposition14::CopySend {
            return Err(PortError14::UrefOverflow {
                task: from_task,
                name,
            });
        }
        let mut notices = Vec::new();
        let dest_name = match disposition {
            Disposition14::CopySend => self.install_send14(to_task, port, false),
            Disposition14::MakeSend => self.install_send14(to_task, port, false),
            Disposition14::MakeSendOnce => self.install_send14(to_task, port, true),
            Disposition14::MoveSend => {
                let n = self.install_send14(to_task, port, false);
                notices.extend(self.drop_uref14(from_task, name));
                n
            }
            Disposition14::MoveSendOnce => {
                let n = self.install_send14(to_task, port, true);
                notices.extend(self.drop_uref14(from_task, name));
                n
            }
            Disposition14::MoveReceive => {
                self.tasks.get_mut(&from_task).unwrap().remove(&name);
                let n = self.fresh_name14(to_task);
                self.tasks.entry(to_task).or_default().insert(
                    n,
                    PortEntry14 {
                        port,
                        right: Right14::Receive,
                        urefs: 1,
                    },
                );
                self.ports.get_mut(&port).expect("port exists").receiver = Some(to_task);
                notices.push(PortNotice14::ReceiverMoved {
                    port,
                    from: from_task,
                    to: to_task,
                });
                n
            }
        };
        self.stats.transfers += 1;
        Ok((dest_name, notices))
    }

    /// Send a message through a send right; dead names and missing
    /// receivers refuse. Consumes send-once rights.
    pub fn send14(&mut self, task: u32, name: u32) -> Result<u32, PortError14> {
        let entry = self.entry14(task, name)?.clone();
        match entry.right {
            Right14::DeadName => Err(PortError14::DeadName { task, name }),
            Right14::Receive => Err(PortError14::WrongRight {
                held: entry.right,
                disposition: Disposition14::MoveSend,
            }),
            Right14::Send | Right14::SendOnce => {
                let port = entry.port;
                if self.receiver14(port).is_none() {
                    return Err(PortError14::NoReceiver { port });
                }
                if entry.right == Right14::SendOnce {
                    self.drop_uref14(task, name);
                }
                Ok(port)
            }
        }
    }
}

// ---------- VM inheritance across fork ----------

pub const PROT_NONE_14: u32 = 0;
pub const PROT_READ_14: u32 = 1;
pub const PROT_WRITE_14: u32 = 2;
pub const PROT_EXEC_14: u32 = 4;

pub const PAGE_SIZE_14: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inherit14 {
    Share,
    Copy,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region14 {
    pub base: u64,
    pub size: u64,
    pub prot: u32,
    pub max_prot: u32,
    pub inherit: Inherit14,
    pub object: u32,
    pub offset: u64,
    pub wired: bool,
}

impl Region14 {
    pub fn end14(&self) -> u64 {
        self.base + self.size
    }
    pub fn contains14(&self, addr: u64) -> bool {
        addr >= self.base && addr < self.end14()
    }
    pub fn pages14(&self) -> u64 {
        self.size / PAGE_SIZE_14
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmError14 {
    UnknownSpace(u32),
    Unmapped { addr: u64 },
    Protection { addr: u64, want: u32, have: u32 },
    ExceedsMaxProt { addr: u64, want: u32, max: u32 },
    Overlap { base: u64, size: u64 },
    Misaligned { base: u64, size: u64 },
    BadRange { base: u64, size: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultOutcome14 {
    /// Page already private to this space; write proceeds.
    InPlace,
    /// Page copied from the shared object on this fault.
    Copied,
    /// Read fault on a present page; no copy needed.
    ReadOk,
}

#[derive(Debug, Clone)]
struct Object14 {
    pages: u64,
    refcount: u32,
}

#[derive(Debug, Clone, Default)]
struct Space14 {
    regions: Vec<Region14>,
    /// (region base, page index) pairs already copied private.
    copied: HashSet<(u64, u64)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VmStats14 {
    pub forks: u64,
    pub pages_copied: u64,
    pub faults: u64,
    pub protection_faults: u64,
    pub protects: u64,
    pub coalesces: u64,
}

/// VM spaces with fork inheritance over a shared object ledger.
/// Share regions keep their object in both spaces, Copy regions
/// share until a write fault copies the page private, None regions
/// vanish in the child. Protect splits regions at range boundaries
/// and refuses past each region's maximum protection atomically.
#[derive(Debug, Default)]
pub struct VmWorld14 {
    spaces: HashMap<u32, Space14>,
    objects: HashMap<u32, Object14>,
    next_space: u32,
    next_object: u32,
    pub stats: VmStats14,
}

impl VmWorld14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn new_space14(&mut self) -> u32 {
        self.next_space += 1;
        self.spaces.insert(self.next_space, Space14::default());
        self.next_space
    }

    fn space14(&self, id: u32) -> Result<&Space14, VmError14> {
        self.spaces.get(&id).ok_or(VmError14::UnknownSpace(id))
    }

    /// Map a fresh object-backed region.
    pub fn map14(
        &mut self,
        space: u32,
        base: u64,
        size: u64,
        prot: u32,
        max_prot: u32,
        inherit: Inherit14,
        wired: bool,
    ) -> Result<u32, VmError14> {
        if base % PAGE_SIZE_14 != 0 || size % PAGE_SIZE_14 != 0 || size == 0 {
            return Err(VmError14::Misaligned { base, size });
        }
        if prot & !max_prot != 0 {
            return Err(VmError14::ExceedsMaxProt {
                addr: base,
                want: prot,
                max: max_prot,
            });
        }
        let sp = self.space14(space)?;
        for r in &sp.regions {
            if base < r.end14() && r.base < base + size {
                return Err(VmError14::Overlap { base, size });
            }
        }
        self.next_object += 1;
        let object = self.next_object;
        self.objects.insert(
            object,
            Object14 {
                pages: size / PAGE_SIZE_14,
                refcount: 1,
            },
        );
        let sp = self.spaces.get_mut(&space).unwrap();
        sp.regions.push(Region14 {
            base,
            size,
            prot,
            max_prot,
            inherit,
            object,
            offset: 0,
            wired,
        });
        sp.regions.sort_by_key(|r| r.base);
        Ok(object)
    }

    pub fn regions14(&self, space: u32) -> Result<&[Region14], VmError14> {
        Ok(&self.space14(space)?.regions)
    }

    pub fn region_at14(&self, space: u32, addr: u64) -> Result<Option<&Region14>, VmError14> {
        Ok(self.space14(space)?.regions.iter().find(|r| r.contains14(addr)))
    }

    pub fn object_refcount14(&self, object: u32) -> u32 {
        self.objects.get(&object).map(|o| o.refcount).unwrap_or(0)
    }

    pub fn object_pages14(&self, object: u32) -> u64 {
        self.objects.get(&object).map(|o| o.pages).unwrap_or(0)
    }

    /// Fork `parent` into a new space. Share and Copy regions keep
    /// their object (refcount bumped per region); None regions are
    /// dropped. Copied-page records start empty in the child.
    pub fn fork14(&mut self, parent: u32) -> Result<u32, VmError14> {
        let parent_regions = self.space14(parent)?.regions.clone();
        let child = self.new_space14();
        let mut kept = Vec::new();
        for r in parent_regions {
            if r.inherit == Inherit14::None {
                continue;
            }
            self.objects.get_mut(&r.object).expect("object exists").refcount += 1;
            kept.push(r);
        }
        self.spaces.get_mut(&child).unwrap().regions = kept;
        self.stats.forks += 1;
        Ok(child)
    }

    /// Resolve a fault at `addr`. Writes to Copy-inherited pages
    /// whose object is still shared copy the page private; writes
    /// to Share pages and reads never copy. Protection is checked
    /// before any copy accounting.
    pub fn fault14(
        &mut self,
        space: u32,
        addr: u64,
        write: bool,
    ) -> Result<FaultOutcome14, VmError14> {
        self.stats.faults += 1;
        let region = self
            .region_at14(space, addr)?
            .cloned()
            .ok_or(VmError14::Unmapped { addr })?;
        let want = if write { PROT_WRITE_14 } else { PROT_READ_14 };
        if region.prot & want == 0 {
            self.stats.protection_faults += 1;
            return Err(VmError14::Protection {
                addr,
                want,
                have: region.prot,
            });
        }
        if !write {
            return Ok(FaultOutcome14::ReadOk);
        }
        if region.inherit == Inherit14::Share {
            return Ok(FaultOutcome14::InPlace);
        }
        let page = (addr - region.base) / PAGE_SIZE_14;
        let key = (region.base, page);
        let shared = self.object_refcount14(region.object) > 1;
        let sp = self.spaces.get_mut(&space).unwrap();
        if sp.copied.contains(&key) || !shared {
            return Ok(FaultOutcome14::InPlace);
        }
        sp.copied.insert(key);
        self.stats.pages_copied += 1;
        Ok(FaultOutcome14::Copied)
    }

    fn split_at14(regions: &mut Vec<Region14>, addr: u64) {
        if let Some(pos) = regions.iter().position(|r| r.base < addr && addr < r.end14()) {
            let r = regions[pos].clone();
            let head_size = addr - r.base;
            let mut tail = r.clone();
            tail.base = addr;
            tail.size = r.size - head_size;
            tail.offset = r.offset + head_size;
            regions[pos].size = head_size;
            regions.insert(pos + 1, tail);
        }
    }

    /// Change protection over a range, splitting regions at the
    /// boundaries. Refuses atomically when any covered region's
    /// maximum protection would be exceeded or the range is not
    /// fully mapped. Adjacent regions that end up identical in
    /// protection, max protection, inheritance, wired state, and
    /// contiguous object offsets coalesce.
    pub fn protect14(
        &mut self,
        space: u32,
        base: u64,
        size: u64,
        prot: u32,
    ) -> Result<(), VmError14> {
        if base % PAGE_SIZE_14 != 0 || size % PAGE_SIZE_14 != 0 || size == 0 {
            return Err(VmError14::Misaligned { base, size });
        }
        let end = base + size;
        {
            let sp = self.space14(space)?;
            let mut cursor = base;
            for r in &sp.regions {
                if r.end14() <= base || r.base >= end {
                    continue;
                }
                if r.base > cursor {
                    return Err(VmError14::BadRange { base, size });
                }
                if prot & !r.max_prot != 0 {
                    return Err(VmError14::ExceedsMaxProt {
                        addr: r.base.max(base),
                        want: prot,
                        max: r.max_prot,
                    });
                }
                cursor = cursor.max(r.end14());
            }
            if cursor < end {
                return Err(VmError14::BadRange { base, size });
            }
        }
        let sp = self.spaces.get_mut(&space).unwrap();
        Self::split_at14(&mut sp.regions, base);
        Self::split_at14(&mut sp.regions, end);
        for r in sp.regions.iter_mut() {
            if r.base >= base && r.end14() <= end {
                r.prot = prot;
            }
        }
        let before = sp.regions.len();
        let mut merged: Vec<Region14> = Vec::new();
        for r in sp.regions.drain(..) {
            if let Some(last) = merged.last_mut() {
                let last: &mut Region14 = last;
                if last.end14() == r.base
                    && last.prot == r.prot
                    && last.max_prot == r.max_prot
                    && last.inherit == r.inherit
                    && last.wired == r.wired
                    && last.object == r.object
                    && last.offset + last.size == r.offset
                {
                    last.size += r.size;
                    continue;
                }
            }
            merged.push(r);
        }
        self.stats.coalesces += (before - merged.len()) as u64;
        sp.regions = merged;
        self.stats.protects += 1;
        Ok(())
    }

    /// Bytes in regions whose object is shared with another space,
    /// counting copied pages as private.
    pub fn shared_bytes14(&self, space: u32) -> Result<u64, VmError14> {
        let sp = self.space14(space)?;
        let mut total = 0u64;
        for r in &sp.regions {
            if self.object_refcount14(r.object) > 1 {
                let copied = sp
                    .copied
                    .iter()
                    .filter(|(b, _)| *b == r.base)
                    .count() as u64;
                total += r.size - copied * PAGE_SIZE_14;
            }
        }
        Ok(total)
    }

    pub fn total_bytes14(&self, space: u32) -> Result<u64, VmError14> {
        Ok(self.space14(space)?.regions.iter().map(|r| r.size).sum())
    }
}

// ---------- Signal delivery masking ----------

pub const SIGKILL_14: u32 = 9;
pub const SIGSTOP_14: u32 = 19;
pub const SIGRTMIN_14: u32 = 32;
pub const SIGRTMAX_14: u32 = 64;
pub const RT_QUEUE_LIMIT_14: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskHow14 {
    Block,
    Unblock,
    SetMask,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalError14 {
    UnknownProcess(u32),
    UnknownThread { pid: u32, tid: u32 },
    BadSignal(u32),
    QueueFull { pid: u32, signo: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuedSignal14 {
    pub signo: u32,
    pub value: i64,
    pub sender: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitOutcome14 {
    Delivered(QueuedSignal14),
    TimedOut,
}

#[derive(Debug, Clone)]
struct Wait14 {
    set: u64,
    deadline: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct Thread14 {
    mask: u64,
    pending: VecDeque<QueuedSignal14>,
    wait: Option<Wait14>,
}

#[derive(Debug, Clone, Default)]
struct Process14 {
    threads: BTreeMap<u32, Thread14>,
    pending: VecDeque<QueuedSignal14>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignalStats14 {
    pub sent: u64,
    pub delivered: u64,
    pub coalesced: u64,
    pub queued_rt: u64,
    pub queue_full: u64,
    pub waits_satisfied: u64,
    pub waits_timed_out: u64,
}

fn sig_bit14(signo: u32) -> u64 {
    1u64 << (signo - 1)
}

fn unblockable14(signo: u32) -> bool {
    signo == SIGKILL_14 || signo == SIGSTOP_14
}

/// Signal state with per-thread masks, process-directed and
/// thread-directed pending queues, standard-signal coalescing,
/// queued real-time signals with values, and sigwait with
/// deadlines on a caller-driven clock. Delivery picks the lowest
/// numbered unblocked pending signal; a process-directed signal
/// goes to the first thread not blocking it, or stays pending at
/// process level until a mask change or sigwait claims it.
#[derive(Debug, Default)]
pub struct SignalWorld14 {
    processes: HashMap<u32, Process14>,
    now: u64,
    pub stats: SignalStats14,
}

impl SignalWorld14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn add_process14(&mut self, pid: u32, tids: &[u32]) {
        let mut proc = Process14::default();
        for tid in tids {
            proc.threads.insert(*tid, Thread14::default());
        }
        self.processes.insert(pid, proc);
    }

    fn check_signo14(signo: u32) -> Result<(), SignalError14> {
        if signo == 0 || signo > SIGRTMAX_14 {
            return Err(SignalError14::BadSignal(signo));
        }
        Ok(())
    }

    fn thread14(&mut self, pid: u32, tid: u32) -> Result<&mut Thread14, SignalError14> {
        self.processes
            .get_mut(&pid)
            .ok_or(SignalError14::UnknownProcess(pid))?
            .threads
            .get_mut(&tid)
            .ok_or(SignalError14::UnknownThread { pid, tid })
    }

    /// Change a thread's mask. SIGKILL and SIGSTOP bits are forced
    /// clear. Returns the previous mask.
    pub fn sigprocmask14(
        &mut self,
        pid: u32,
        tid: u32,
        how: MaskHow14,
        set: u64,
    ) -> Result<u64, SignalError14> {
        let thread = self.thread14(pid, tid)?;
        let old = thread.mask;
        let mut forced = 0u64;
        for signo in 1..=SIGRTMAX_14 {
            if unblockable14(signo) {
                forced |= sig_bit14(signo);
            }
        }
        thread.mask = match how {
            MaskHow14::Block => (old | set) & !forced,
            MaskHow14::Unblock => old & !set,
            MaskHow14::SetMask => set & !forced,
        };
        Ok(old)
    }

    pub fn mask14(&mut self, pid: u32, tid: u32) -> Result<u64, SignalError14> {
        Ok(self.thread14(pid, tid)?.mask)
    }

    fn rt_pending_count14(proc: &Process14) -> usize {
        proc.pending.iter().filter(|s| s.signo >= SIGRTMIN_14).count()
            + proc
                .threads
                .values()
                .flat_map(|t| t.pending.iter())
                .filter(|s| s.signo >= SIGRTMIN_14)
                .count()
    }

    fn queue14(
        &mut self,
        pid: u32,
        queue_owner: Option<u32>,
        signal: QueuedSignal14,
    ) -> Result<(), SignalError14> {
        let proc = self
            .processes
            .get_mut(&pid)
            .ok_or(SignalError14::UnknownProcess(pid))?;
        if signal.signo >= SIGRTMIN_14 {
            if Self::rt_pending_count14(proc) >= RT_QUEUE_LIMIT_14 {
                self.stats.queue_full += 1;
                return Err(SignalError14::QueueFull {
                    pid,
                    signo: signal.signo,
                });
            }
            self.stats.queued_rt += 1;
        } else {
            // Standard signals coalesce: one pending instance total.
            let already = proc.pending.iter().any(|s| s.signo == signal.signo)
                || proc
                    .threads
                    .values()
                    .any(|t| t.pending.iter().any(|s| s.signo == signal.signo));
            if already {
                self.stats.coalesced += 1;
                return Ok(());
            }
        }
        match queue_owner {
            Some(tid) => proc
                .threads
                .get_mut(&tid)
                .ok_or(SignalError14::UnknownThread { pid, tid })?
                .pending
                .push_back(signal),
            None => proc.pending.push_back(signal),
        }
        Ok(())
    }

    /// Wake a sigwaiter whose set covers `signo`, if any. Returns
    /// true when a waiter consumed the signal. The signal must
    /// already be queued; the waiter claims the lowest matching
    /// queued instance.
    fn wake_waiter14(&mut self, pid: u32) -> Option<(u32, QueuedSignal14)> {
        let proc = self.processes.get_mut(&pid)?;
        let tids: Vec<u32> = proc.threads.keys().copied().collect();
        for tid in tids {
            let set = match proc.threads.get(&tid).and_then(|t| t.wait.as_ref()) {
                Some(w) => w.set,
                None => continue,
            };
            // Lowest matching signo across thread and process queues.
            let mut best: Option<(u32, bool, usize)> = None; // signo, in_thread, index
            for (i, s) in proc.threads[&tid].pending.iter().enumerate() {
                if set & sig_bit14(s.signo) != 0
                    && best.map(|(b, _, _)| s.signo < b).unwrap_or(true)
                {
                    best = Some((s.signo, true, i));
                }
            }
            for (i, s) in proc.pending.iter().enumerate() {
                if set & sig_bit14(s.signo) != 0
                    && best.map(|(b, _, _)| s.signo < b).unwrap_or(true)
                {
                    best = Some((s.signo, false, i));
                }
            }
            if let Some((_, in_thread, idx)) = best {
                let signal = if in_thread {
                    proc.threads.get_mut(&tid).unwrap().pending.remove(idx).unwrap()
                } else {
                    proc.pending.remove(idx).unwrap()
                };
                proc.threads.get_mut(&tid).unwrap().wait = None;
                self.stats.waits_satisfied += 1;
                self.stats.delivered += 1;
                return Some((tid, signal));
            }
        }
        None
    }

    /// Process-directed signal. Queues per coalescing/RT rules,
    /// then wakes a matching sigwaiter if one is waiting.
    pub fn kill14(
        &mut self,
        pid: u32,
        signo: u32,
        value: i64,
        sender: u32,
    ) -> Result<Option<(u32, QueuedSignal14)>, SignalError14> {
        Self::check_signo14(signo)?;
        self.stats.sent += 1;
        self.queue14(
            pid,
            None,
            QueuedSignal14 {
                signo,
                value,
                sender,
            },
        )?;
        Ok(self.wake_waiter14(pid))
    }

    /// Thread-directed signal; never migrates to another thread.
    pub fn pthread_kill14(
        &mut self,
        pid: u32,
        tid: u32,
        signo: u32,
        value: i64,
        sender: u32,
    ) -> Result<Option<(u32, QueuedSignal14)>, SignalError14> {
        Self::check_signo14(signo)?;
        self.stats.sent += 1;
        self.queue14(
            pid,
            Some(tid),
            QueuedSignal14 {
                signo,
                value,
                sender,
            },
        )?;
        Ok(self.wake_waiter14(pid))
    }

    /// Deliver the next signal to a thread: the lowest numbered
    /// pending signal the thread is not blocking, from its own
    /// queue or the process queue.
    pub fn deliver_next14(
        &mut self,
        pid: u32,
        tid: u32,
    ) -> Result<Option<QueuedSignal14>, SignalError14> {
        let mask = self.thread14(pid, tid)?.mask;
        let proc = self.processes.get_mut(&pid).unwrap();
        let mut best: Option<(u32, bool, usize)> = None;
        for (i, s) in proc.threads[&tid].pending.iter().enumerate() {
            if mask & sig_bit14(s.signo) == 0
                && best.map(|(b, _, _)| s.signo < b).unwrap_or(true)
            {
                best = Some((s.signo, true, i));
            }
        }
        for (i, s) in proc.pending.iter().enumerate() {
            if mask & sig_bit14(s.signo) == 0
                && best.map(|(b, _, _)| s.signo < b).unwrap_or(true)
            {
                best = Some((s.signo, false, i));
            }
        }
        let out = best.map(|(_, in_thread, idx)| {
            if in_thread {
                proc.threads.get_mut(&tid).unwrap().pending.remove(idx).unwrap()
            } else {
                proc.pending.remove(idx).unwrap()
            }
        });
        if out.is_some() {
            self.stats.delivered += 1;
        }
        Ok(out)
    }

    /// sigwait: claim the lowest pending signal in `set` at once,
    /// or register a wait with an optional deadline. Signals in
    /// the set are claimed even while blocked, as sigwait requires.
    pub fn sigwait14(
        &mut self,
        pid: u32,
        tid: u32,
        set: u64,
        timeout: Option<u64>,
    ) -> Result<Option<QueuedSignal14>, SignalError14> {
        self.thread14(pid, tid)?;
        self.thread14(pid, tid)?.wait = Some(Wait14 {
            set,
            deadline: timeout.map(|t| self.now + t),
        });
        if let Some((wtid, signal)) = self.wake_waiter14(pid) {
            if wtid == tid {
                return Ok(Some(signal));
            }
            // Another waiter claimed it; ours stays registered.
            return Ok(None);
        }
        Ok(None)
    }

    /// Advance the clock; expired waits resolve as timeouts.
    pub fn advance_clock14(&mut self, now: u64) -> Vec<(u32, u32, WaitOutcome14)> {
        self.now = now;
        let mut out = Vec::new();
        let pids: Vec<u32> = self.processes.keys().copied().collect();
        for pid in pids {
            let tids: Vec<u32> = self.processes[&pid].threads.keys().copied().collect();
            for tid in tids {
                let expired = self.processes[&pid].threads[&tid]
                    .wait
                    .as_ref()
                    .and_then(|w| w.deadline)
                    .map(|d| now >= d)
                    .unwrap_or(false);
                if expired {
                    self.processes
                        .get_mut(&pid)
                        .unwrap()
                        .threads
                        .get_mut(&tid)
                        .unwrap()
                        .wait = None;
                    self.stats.waits_timed_out += 1;
                    out.push((pid, tid, WaitOutcome14::TimedOut));
                }
            }
        }
        out
    }

    pub fn pending_count14(&self, pid: u32) -> usize {
        self.processes
            .get(&pid)
            .map(|p| {
                p.pending.len()
                    + p.threads.values().map(|t| t.pending.len()).sum::<usize>()
            })
            .unwrap_or(0)
    }
}

// ---------- Kqueue knote filter operations ----------

pub const EV_ADD_14: u32 = 0x0001;
pub const EV_DELETE_14: u32 = 0x0002;
pub const EV_ENABLE_14: u32 = 0x0004;
pub const EV_DISABLE_14: u32 = 0x0008;
pub const EV_ONESHOT_14: u32 = 0x0010;
pub const EV_CLEAR_14: u32 = 0x0020;
pub const EV_RECEIPT_14: u32 = 0x0040;
pub const EV_DISPATCH_14: u32 = 0x0080;
pub const EV_EOF_14: u32 = 0x8000;
pub const EV_ERROR_14: u32 = 0x4000;

pub const NOTE_DELETE_14: u32 = 0x0001;
pub const NOTE_WRITE_14: u32 = 0x0002;
pub const NOTE_EXTEND_14: u32 = 0x0004;
pub const NOTE_ATTRIB_14: u32 = 0x0008;
pub const NOTE_LINK_14: u32 = 0x0010;
pub const NOTE_RENAME_14: u32 = 0x0020;
pub const NOTE_REVOKE_14: u32 = 0x0040;

pub const FF_AND_14: u32 = 0x4000_0000;
pub const FF_OR_14: u32 = 0x8000_0000;
pub const FF_COPY_14: u32 = 0xc000_0000;
pub const FF_CTRLMASK_14: u32 = 0xc000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Filter14 {
    Read,
    Write,
    Vnode,
    Proc,
    Timer,
    Signal,
    User,
    MachPort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change14 {
    pub ident: u64,
    pub filter: Filter14,
    pub flags: u32,
    pub fflags: u32,
    pub data: i64,
    pub udata: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event14 {
    pub ident: u64,
    pub filter: Filter14,
    pub flags: u32,
    pub fflags: u32,
    pub data: i64,
    pub udata: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KqError14 {
    NoSuchKnote { ident: u64, filter: Filter14 },
    BadChange { ident: u64, filter: Filter14 },
}

#[derive(Debug, Clone, Default)]
struct FdState14 {
    read_bytes: i64,
    write_space: i64,
    eof: bool,
}

#[derive(Debug, Clone)]
struct Knote14 {
    ident: u64,
    filter: Filter14,
    fflags: u32,
    data: i64,
    udata: u64,
    enabled: bool,
    oneshot: bool,
    clear: bool,
    dispatch: bool,
    // Filter state.
    latched_notes: u32,
    signal_count: i64,
    timer_deadline: Option<u64>,
    timer_period: u64,
    timer_fired: i64,
    user_triggered: bool,
    user_fflags: u32,
    port_messages: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KqStats14 {
    pub attaches: u64,
    pub detaches: u64,
    pub touches: u64,
    pub delivered: u64,
    pub receipts: u64,
    pub errors: u64,
}

/// A kqueue modeled as knote filter operations: attach, detach,
/// and touch through the changelist, and per-filter readiness
/// computed from fd, vnode, timer, signal, user, and Mach-port
/// state. Delivery honors EV_ONESHOT (delete after delivery),
/// EV_DISPATCH (disable after delivery), and EV_CLEAR (consume
/// readiness). Events come out in (ident, filter) order.
#[derive(Debug, Default)]
pub struct Kqueue14 {
    knotes: BTreeMap<(u64, Filter14), Knote14>,
    fds: HashMap<u64, FdState14>,
    now: u64,
    pub stats: KqStats14,
}

impl Kqueue14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn set_fd14(&mut self, ident: u64, read_bytes: i64, write_space: i64, eof: bool) {
        self.fds.insert(
            ident,
            FdState14 {
                read_bytes,
                write_space,
                eof,
            },
        );
    }

    pub fn note_vnode14(&mut self, ident: u64, notes: u32) {
        if let Some(k) = self.knotes.get_mut(&(ident, Filter14::Vnode)) {
            k.latched_notes |= notes & k.fflags;
        }
    }

    pub fn post_signal14(&mut self, signo: u64) {
        if let Some(k) = self.knotes.get_mut(&(signo, Filter14::Signal)) {
            k.signal_count += 1;
        }
    }

    pub fn post_port_message14(&mut self, ident: u64) {
        if let Some(k) = self.knotes.get_mut(&(ident, Filter14::MachPort)) {
            k.port_messages += 1;
        }
    }

    pub fn advance_clock14(&mut self, now: u64) {
        self.now = now;
        for k in self.knotes.values_mut() {
            if k.filter != Filter14::Timer {
                continue;
            }
            if let Some(deadline) = k.timer_deadline {
                if now >= deadline {
                    if k.timer_period > 0 {
                        let missed = (now - deadline) / k.timer_period + 1;
                        k.timer_fired += missed as i64;
                        k.timer_deadline = Some(deadline + missed * k.timer_period);
                    } else {
                        k.timer_fired += 1;
                        k.timer_deadline = None;
                    }
                }
            }
        }
    }

    /// Apply one changelist entry. Returns a receipt or error
    /// event when EV_RECEIPT or a failure demands one.
    pub fn apply_change14(&mut self, change: &Change14) -> Option<Event14> {
        let key = (change.ident, change.filter);
        let receipt = |flags: u32, data: i64| Event14 {
            ident: change.ident,
            filter: change.filter,
            flags,
            fflags: 0,
            data,
            udata: change.udata,
        };
        if change.flags & EV_DELETE_14 != 0 {
            if self.knotes.remove(&key).is_some() {
                self.stats.detaches += 1;
                if change.flags & EV_RECEIPT_14 != 0 {
                    self.stats.receipts += 1;
                    return Some(receipt(0, 0));
                }
                return None;
            }
            self.stats.errors += 1;
            return Some(receipt(EV_ERROR_14, 2)); // ENOENT
        }
        if change.flags & EV_ADD_14 != 0 {
            let existed = self.knotes.contains_key(&key);
            let k = self.knotes.entry(key).or_insert_with(|| Knote14 {
                ident: change.ident,
                filter: change.filter,
                fflags: 0,
                data: 0,
                udata: 0,
                enabled: true,
                oneshot: false,
                clear: false,
                dispatch: false,
                latched_notes: 0,
                signal_count: 0,
                timer_deadline: None,
                timer_period: 0,
                timer_fired: 0,
                user_triggered: false,
                user_fflags: 0,
                port_messages: 0,
            });
            k.fflags = change.fflags;
            k.data = change.data;
            k.udata = change.udata;
            k.oneshot = change.flags & EV_ONESHOT_14 != 0;
            k.clear = change.flags & EV_CLEAR_14 != 0;
            k.dispatch = change.flags & EV_DISPATCH_14 != 0;
            if change.flags & EV_DISABLE_14 != 0 {
                k.enabled = false;
            } else if change.flags & EV_ENABLE_14 != 0 || !existed {
                k.enabled = true;
            }
            if change.filter == Filter14::Timer {
                k.timer_period = change.data.max(0) as u64;
                k.timer_deadline = Some(self.now + k.timer_period);
                k.timer_fired = 0;
            }
            if existed {
                self.stats.touches += 1;
            } else {
                self.stats.attaches += 1;
            }
            if change.flags & EV_RECEIPT_14 != 0 {
                self.stats.receipts += 1;
                return Some(receipt(0, 0));
            }
            return None;
        }
        // Touch without EV_ADD: enable/disable, or a user trigger.
        match self.knotes.get_mut(&key) {
            None => {
                self.stats.errors += 1;
                Some(receipt(EV_ERROR_14, 2))
            }
            Some(k) => {
                self.stats.touches += 1;
                if change.flags & EV_ENABLE_14 != 0 {
                    k.enabled = true;
                }
                if change.flags & EV_DISABLE_14 != 0 {
                    k.enabled = false;
                }
                if change.filter == Filter14::User {
                    let control = change.fflags & FF_CTRLMASK_14;
                    let bits = change.fflags & !FF_CTRLMASK_14;
                    k.user_fflags = match control {
                        FF_AND_14 => k.user_fflags & bits,
                        FF_OR_14 => k.user_fflags | bits,
                        FF_COPY_14 => bits,
                        _ => bits,
                    };
                    k.user_triggered = true;
                }
                if change.flags & EV_RECEIPT_14 != 0 {
                    self.stats.receipts += 1;
                    return Some(receipt(0, 0));
                }
                None
            }
        }
    }

    fn readiness14(&self, k: &Knote14) -> Option<Event14> {
        if !k.enabled {
            return None;
        }
        let mut event = Event14 {
            ident: k.ident,
            filter: k.filter,
            flags: 0,
            fflags: 0,
            data: 0,
            udata: k.udata,
        };
        match k.filter {
            Filter14::Read => {
                let fd = self.fds.get(&k.ident)?;
                if fd.read_bytes > 0 || fd.eof {
                    event.data = fd.read_bytes;
                    if fd.eof {
                        event.flags |= EV_EOF_14;
                    }
                    Some(event)
                } else {
                    None
                }
            }
            Filter14::Write => {
                let fd = self.fds.get(&k.ident)?;
                if fd.write_space > 0 {
                    event.data = fd.write_space;
                    Some(event)
                } else {
                    None
                }
            }
            Filter14::Vnode | Filter14::Proc => {
                if k.latched_notes != 0 {
                    event.fflags = k.latched_notes;
                    Some(event)
                } else {
                    None
                }
            }
            Filter14::Timer => {
                if k.timer_fired > 0 {
                    event.data = k.timer_fired;
                    Some(event)
                } else {
                    None
                }
            }
            Filter14::Signal => {
                if k.signal_count > 0 {
                    event.data = k.signal_count;
                    Some(event)
                } else {
                    None
                }
            }
            Filter14::User => {
                if k.user_triggered {
                    event.fflags = k.user_fflags;
                    Some(event)
                } else {
                    None
                }
            }
            Filter14::MachPort => {
                if k.port_messages > 0 {
                    event.data = k.port_messages;
                    Some(event)
                } else {
                    None
                }
            }
        }
    }

    /// Collect up to `max_events` ready events in (ident, filter)
    /// order, applying oneshot deletion, dispatch disabling, and
    /// clear consumption as each event is delivered.
    pub fn wait14(&mut self, max_events: usize) -> Vec<Event14> {
        let keys: Vec<(u64, Filter14)> = self.knotes.keys().copied().collect();
        let mut out = Vec::new();
        for key in keys {
            if out.len() >= max_events {
                break;
            }
            let event = match self.knotes.get(&key).and_then(|k| self.readiness14(k)) {
                Some(e) => e,
                None => continue,
            };
            out.push(event);
            self.stats.delivered += 1;
            let k = self.knotes.get_mut(&key).unwrap();
            if k.clear {
                match k.filter {
                    Filter14::Vnode | Filter14::Proc => k.latched_notes = 0,
                    Filter14::Timer => k.timer_fired = 0,
                    Filter14::Signal => k.signal_count = 0,
                    Filter14::User => k.user_triggered = false,
                    Filter14::MachPort => k.port_messages = 0,
                    _ => {}
                }
            }
            if k.oneshot {
                self.knotes.remove(&key);
                self.stats.detaches += 1;
            } else if k.dispatch {
                self.knotes.get_mut(&key).unwrap().enabled = false;
            }
        }
        out
    }

    pub fn knote_count14(&self) -> usize {
        self.knotes.len()
    }

    pub fn is_enabled14(&self, ident: u64, filter: Filter14) -> bool {
        self.knotes
            .get(&(ident, filter))
            .map(|k| k.enabled)
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- port rights -----

    #[test]
    fn make_send_and_move_send_transfer_rights() {
        let mut ps = PortSpace14::new14();
        let recv = ps.allocate_receive14(1);
        let (send_name, _) = ps
            .transfer14(1, recv, Disposition14::MakeSend, 1)
            .unwrap();
        assert_eq!(ps.right_of14(1, send_name), Some(Right14::Send));
        let port = ps.port_of14(1, recv).unwrap();
        assert_eq!(ps.send_refs14(port), 1);
        let (dest, _) = ps
            .transfer14(1, send_name, Disposition14::MoveSend, 2)
            .unwrap();
        assert_eq!(ps.right_of14(2, dest), Some(Right14::Send));
        assert_eq!(ps.right_of14(1, send_name), None);
        assert_eq!(ps.send_refs14(port), 1);
        assert_eq!(ps.send14(2, dest), Ok(port));
        assert_eq!(ps.stats.transfers, 2);
    }

    #[test]
    fn wrong_disposition_refuses_without_change() {
        let mut ps = PortSpace14::new14();
        let recv = ps.allocate_receive14(1);
        let err = ps.transfer14(1, recv, Disposition14::MoveSend, 2);
        assert_eq!(
            err,
            Err(PortError14::WrongRight {
                held: Right14::Receive,
                disposition: Disposition14::MoveSend
            })
        );
        assert_eq!(ps.right_of14(1, recv), Some(Right14::Receive));
        assert_eq!(ps.stats.transfers, 0);
    }

    #[test]
    fn copy_send_keeps_source_and_folds_urefs() {
        let mut ps = PortSpace14::new14();
        let recv = ps.allocate_receive14(1);
        let (send_name, _) = ps.transfer14(1, recv, Disposition14::MakeSend, 1).unwrap();
        let (copy1, _) = ps.transfer14(1, send_name, Disposition14::CopySend, 2).unwrap();
        let (copy2, _) = ps.transfer14(1, send_name, Disposition14::CopySend, 2).unwrap();
        assert_eq!(copy1, copy2);
        assert_eq!(ps.urefs14(2, copy1), Some(2));
        assert_eq!(ps.urefs14(1, send_name), Some(1));
        let port = ps.port_of14(1, recv).unwrap();
        assert_eq!(ps.send_refs14(port), 3);
    }

    #[test]
    fn destroying_receive_converts_sends_to_dead_names() {
        let mut ps = PortSpace14::new14();
        let recv = ps.allocate_receive14(1);
        let (s1, _) = ps.transfer14(1, recv, Disposition14::MakeSend, 2).unwrap();
        let (s2, _) = ps.transfer14(1, recv, Disposition14::MakeSendOnce, 3).unwrap();
        let notices = ps.destroy_right14(1, recv).unwrap();
        assert_eq!(notices.len(), 2);
        assert_eq!(ps.right_of14(2, s1), Some(Right14::DeadName));
        assert_eq!(ps.right_of14(3, s2), Some(Right14::DeadName));
        assert_eq!(ps.stats.dead_conversions, 2);
        assert_eq!(
            ps.send14(2, s1),
            Err(PortError14::DeadName { task: 2, name: s1 })
        );
        assert_eq!(
            ps.transfer14(2, s1, Disposition14::CopySend, 1),
            Err(PortError14::DeadName { task: 2, name: s1 })
        );
    }

    #[test]
    fn last_send_destroy_fires_no_senders_once() {
        let mut ps = PortSpace14::new14();
        let recv = ps.allocate_receive14(1);
        let (s1, _) = ps.transfer14(1, recv, Disposition14::MakeSend, 2).unwrap();
        let (s2, _) = ps.transfer14(1, recv, Disposition14::MakeSend, 3).unwrap();
        assert!(ps.destroy_right14(2, s1).unwrap().is_empty());
        let notices = ps.destroy_right14(3, s2).unwrap();
        let port = ps.port_of14(1, recv).unwrap();
        assert_eq!(
            notices,
            vec![PortNotice14::NoSenders {
                port,
                receiver_task: 1
            }]
        );
        assert_eq!(ps.stats.no_senders_fired, 1);
    }

    #[test]
    fn move_receive_changes_receiver_and_send_once_consumes() {
        let mut ps = PortSpace14::new14();
        let recv = ps.allocate_receive14(1);
        let (once, _) = ps.transfer14(1, recv, Disposition14::MakeSendOnce, 2).unwrap();
        let (new_recv, notices) = ps
            .transfer14(1, recv, Disposition14::MoveReceive, 3)
            .unwrap();
        let port = ps.port_of14(3, new_recv).unwrap();
        assert_eq!(ps.receiver14(port), Some(3));
        assert!(matches!(
            notices[0],
            PortNotice14::ReceiverMoved { from: 1, to: 3, .. }
        ));
        assert_eq!(ps.send14(2, once), Ok(port));
        assert_eq!(ps.right_of14(2, once), None);
        assert_eq!(
            ps.send14(2, once),
            Err(PortError14::UnknownName { task: 2, name: once })
        );
    }

    // ----- VM inheritance -----

    fn vm_fixture14() -> (VmWorld14, u32) {
        let mut vm = VmWorld14::new14();
        let parent = vm.new_space14();
        vm.map14(parent, 0x1000, 0x4000, PROT_READ_14 | PROT_WRITE_14, PROT_READ_14 | PROT_WRITE_14, Inherit14::Copy, false).unwrap();
        vm.map14(parent, 0x10000, 0x2000, PROT_READ_14, PROT_READ_14, Inherit14::Share, false).unwrap();
        vm.map14(parent, 0x20000, 0x1000, PROT_READ_14 | PROT_WRITE_14, PROT_READ_14 | PROT_WRITE_14, Inherit14::None, false).unwrap();
        (vm, parent)
    }

    #[test]
    fn fork_drops_none_and_shares_objects() {
        let (mut vm, parent) = vm_fixture14();
        let child = vm.fork14(parent).unwrap();
        assert_eq!(vm.regions14(child).unwrap().len(), 2);
        assert_eq!(vm.total_bytes14(child).unwrap(), 0x6000);
        let copy_obj = vm.region_at14(parent, 0x1000).unwrap().unwrap().object;
        assert_eq!(vm.object_refcount14(copy_obj), 2);
        assert_eq!(vm.shared_bytes14(child).unwrap(), 0x6000);
    }

    #[test]
    fn copy_fault_copies_once_per_page() {
        let (mut vm, parent) = vm_fixture14();
        let child = vm.fork14(parent).unwrap();
        assert_eq!(vm.fault14(child, 0x1000, true).unwrap(), FaultOutcome14::Copied);
        assert_eq!(vm.fault14(child, 0x1000, true).unwrap(), FaultOutcome14::InPlace);
        assert_eq!(vm.fault14(child, 0x2000, true).unwrap(), FaultOutcome14::Copied);
        assert_eq!(vm.stats.pages_copied, 2);
        assert_eq!(vm.shared_bytes14(child).unwrap(), 0x6000 - 0x2000);
        // Parent faults copy independently.
        assert_eq!(vm.fault14(parent, 0x1000, true).unwrap(), FaultOutcome14::Copied);
        assert_eq!(vm.stats.pages_copied, 3);
    }

    #[test]
    fn share_writes_and_reads_never_copy() {
        let (mut vm, parent) = vm_fixture14();
        let child = vm.fork14(parent).unwrap();
        assert_eq!(vm.fault14(child, 0x1000, false).unwrap(), FaultOutcome14::ReadOk);
        assert_eq!(
            vm.fault14(child, 0x10000, true),
            Err(VmError14::Protection {
                addr: 0x10000,
                want: PROT_WRITE_14,
                have: PROT_READ_14
            })
        );
        assert_eq!(vm.stats.pages_copied, 0);
        assert_eq!(
            vm.fault14(child, 0x90000, true),
            Err(VmError14::Unmapped { addr: 0x90000 })
        );
    }

    #[test]
    fn protect_splits_coalesces_and_caps_at_max() {
        let (mut vm, parent) = vm_fixture14();
        vm.protect14(parent, 0x2000, 0x2000, PROT_READ_14).unwrap();
        let regions = vm.regions14(parent).unwrap();
        assert_eq!(regions.len(), 5);
        assert_eq!(regions[1].prot, PROT_READ_14);
        assert_eq!(regions[1].offset, 0x1000);
        vm.protect14(parent, 0x2000, 0x2000, PROT_READ_14 | PROT_WRITE_14).unwrap();
        assert_eq!(vm.regions14(parent).unwrap().len(), 3);
        assert_eq!(
            vm.protect14(parent, 0x10000, 0x1000, PROT_WRITE_14),
            Err(VmError14::ExceedsMaxProt {
                addr: 0x10000,
                want: PROT_WRITE_14,
                max: PROT_READ_14
            })
        );
        assert_eq!(
            vm.protect14(parent, 0x3000, 0x4000, PROT_READ_14),
            Err(VmError14::BadRange {
                base: 0x3000,
                size: 0x4000
            })
        );
    }

    #[test]
    fn map_refuses_overlap_and_misalignment() {
        let (mut vm, parent) = vm_fixture14();
        assert_eq!(
            vm.map14(parent, 0x2000, 0x1000, PROT_READ_14, PROT_READ_14, Inherit14::Copy, false),
            Err(VmError14::Overlap {
                base: 0x2000,
                size: 0x1000
            })
        );
        assert_eq!(
            vm.map14(parent, 0x30001, 0x1000, PROT_READ_14, PROT_READ_14, Inherit14::Copy, false),
            Err(VmError14::Misaligned {
                base: 0x30001,
                size: 0x1000
            })
        );
    }

    // ----- signals -----

    #[test]
    fn standard_signals_coalesce_rt_signals_queue() {
        let mut sw = SignalWorld14::new14();
        sw.add_process14(10, &[1]);
        sw.kill14(10, 2, 0, 99).unwrap();
        sw.kill14(10, 2, 0, 99).unwrap();
        assert_eq!(sw.stats.coalesced, 1);
        assert_eq!(sw.pending_count14(10), 1);
        sw.kill14(10, 34, 7, 99).unwrap();
        sw.kill14(10, 34, 8, 99).unwrap();
        assert_eq!(sw.pending_count14(10), 3);
        assert_eq!(sw.stats.queued_rt, 2);
        let first = sw.deliver_next14(10, 1).unwrap().unwrap();
        assert_eq!(first.signo, 2);
        let rt1 = sw.deliver_next14(10, 1).unwrap().unwrap();
        assert_eq!((rt1.signo, rt1.value), (34, 7));
        let rt2 = sw.deliver_next14(10, 1).unwrap().unwrap();
        assert_eq!((rt2.signo, rt2.value), (34, 8));
    }

    #[test]
    fn masked_signals_wait_and_kill_cannot_be_masked() {
        let mut sw = SignalWorld14::new14();
        sw.add_process14(10, &[1]);
        let all = u64::MAX;
        sw.sigprocmask14(10, 1, MaskHow14::SetMask, all).unwrap();
        let mask = sw.mask14(10, 1).unwrap();
        assert_eq!(mask & sig_bit14(SIGKILL_14), 0);
        assert_eq!(mask & sig_bit14(SIGSTOP_14), 0);
        sw.kill14(10, 2, 0, 1).unwrap();
        assert_eq!(sw.deliver_next14(10, 1).unwrap(), None);
        sw.kill14(10, SIGKILL_14, 0, 1).unwrap();
        let delivered = sw.deliver_next14(10, 1).unwrap().unwrap();
        assert_eq!(delivered.signo, SIGKILL_14);
        sw.sigprocmask14(10, 1, MaskHow14::Unblock, sig_bit14(2)).unwrap();
        assert_eq!(sw.deliver_next14(10, 1).unwrap().unwrap().signo, 2);
    }

    #[test]
    fn delivery_picks_lowest_unblocked_across_queues() {
        let mut sw = SignalWorld14::new14();
        sw.add_process14(10, &[1, 2]);
        sw.sigprocmask14(10, 1, MaskHow14::Block, sig_bit14(3)).unwrap();
        sw.kill14(10, 5, 0, 1).unwrap();
        sw.kill14(10, 3, 0, 1).unwrap();
        sw.pthread_kill14(10, 1, 4, 0, 1).unwrap();
        // Thread 1 blocks 3, so 4 (thread queue) beats 5 (process).
        assert_eq!(sw.deliver_next14(10, 1).unwrap().unwrap().signo, 4);
        assert_eq!(sw.deliver_next14(10, 1).unwrap().unwrap().signo, 5);
        // 3 remains for thread 2.
        assert_eq!(sw.deliver_next14(10, 2).unwrap().unwrap().signo, 3);
    }

    #[test]
    fn sigwait_claims_blocked_and_times_out() {
        let mut sw = SignalWorld14::new14();
        sw.add_process14(10, &[1]);
        sw.sigprocmask14(10, 1, MaskHow14::Block, sig_bit14(10)).unwrap();
        assert_eq!(sw.sigwait14(10, 1, sig_bit14(10), Some(50)).unwrap(), None);
        let woke = sw.kill14(10, 10, 42, 7).unwrap();
        assert_eq!(woke.map(|(_, s)| s.value), Some(42));
        assert_eq!(sw.stats.waits_satisfied, 1);
        assert_eq!(sw.pending_count14(10), 0);
        assert_eq!(sw.sigwait14(10, 1, sig_bit14(10), Some(50)).unwrap(), None);
        let expired = sw.advance_clock14(50);
        assert_eq!(expired, vec![(10, 1, WaitOutcome14::TimedOut)]);
        assert_eq!(sw.stats.waits_timed_out, 1);
    }

    #[test]
    fn rt_queue_limit_refuses_with_typed_error() {
        let mut sw = SignalWorld14::new14();
        sw.add_process14(10, &[1]);
        for i in 0..RT_QUEUE_LIMIT_14 {
            sw.kill14(10, 40, i as i64, 1).unwrap();
        }
        assert_eq!(
            sw.kill14(10, 40, 999, 1),
            Err(SignalError14::QueueFull { pid: 10, signo: 40 })
        );
        assert_eq!(sw.stats.queue_full, 1);
        assert_eq!(sw.kill14(10, 0, 0, 1), Err(SignalError14::BadSignal(0)));
        assert_eq!(sw.kill14(10, 65, 0, 1), Err(SignalError14::BadSignal(65)));
    }

    // ----- kqueue -----

    fn change14(ident: u64, filter: Filter14, flags: u32) -> Change14 {
        Change14 {
            ident,
            filter,
            flags,
            fflags: 0,
            data: 0,
            udata: 0,
        }
    }

    #[test]
    fn read_and_write_readiness_with_eof() {
        let mut kq = Kqueue14::new14();
        kq.apply_change14(&change14(5, Filter14::Read, EV_ADD_14));
        kq.apply_change14(&change14(5, Filter14::Write, EV_ADD_14));
        assert!(kq.wait14(4).is_empty());
        kq.set_fd14(5, 128, 4096, false);
        let events = kq.wait14(4);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].filter, Filter14::Read);
        assert_eq!(events[0].data, 128);
        assert_eq!(events[1].data, 4096);
        kq.set_fd14(5, 0, 0, true);
        let events = kq.wait14(4);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].flags & EV_EOF_14, EV_EOF_14);
    }

    #[test]
    fn oneshot_deletes_and_dispatch_disables() {
        let mut kq = Kqueue14::new14();
        kq.apply_change14(&change14(1, Filter14::User, EV_ADD_14 | EV_ONESHOT_14));
        kq.apply_change14(&change14(2, Filter14::User, EV_ADD_14 | EV_DISPATCH_14));
        kq.apply_change14(&change14(1, Filter14::User, 0));
        kq.apply_change14(&change14(2, Filter14::User, 0));
        assert_eq!(kq.wait14(4).len(), 2);
        assert_eq!(kq.knote_count14(), 1);
        assert!(!kq.is_enabled14(2, Filter14::User));
        assert!(kq.wait14(4).is_empty());
        kq.apply_change14(&change14(2, Filter14::User, EV_ENABLE_14));
        assert_eq!(kq.wait14(4).len(), 1);
    }

    #[test]
    fn clear_consumes_signal_and_vnode_readiness() {
        let mut kq = Kqueue14::new14();
        let mut sig = change14(10, Filter14::Signal, EV_ADD_14 | EV_CLEAR_14);
        sig.udata = 77;
        kq.apply_change14(&sig);
        let mut vn = change14(9, Filter14::Vnode, EV_ADD_14 | EV_CLEAR_14);
        vn.fflags = NOTE_WRITE_14 | NOTE_DELETE_14;
        kq.apply_change14(&vn);
        kq.post_signal14(10);
        kq.post_signal14(10);
        kq.note_vnode14(9, NOTE_WRITE_14 | NOTE_REVOKE_14);
        let events = kq.wait14(4);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].fflags, NOTE_WRITE_14); // revoke not subscribed
        assert_eq!(events[1].data, 2);
        assert_eq!(events[1].udata, 77);
        assert!(kq.wait14(4).is_empty());
    }

    #[test]
    fn timer_coalesces_missed_periods_and_receipts() {
        let mut kq = Kqueue14::new14();
        let mut timer = change14(3, Filter14::Timer, EV_ADD_14 | EV_CLEAR_14 | EV_RECEIPT_14);
        timer.data = 100;
        let receipt = kq.apply_change14(&timer).unwrap();
        assert_eq!(receipt.flags, 0);
        assert_eq!(kq.stats.receipts, 1);
        kq.advance_clock14(350);
        let events = kq.wait14(2);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, 3);
        assert!(kq.wait14(2).is_empty());
        let missing = kq.apply_change14(&change14(99, Filter14::Read, EV_DELETE_14)).unwrap();
        assert_eq!(missing.flags & EV_ERROR_14, EV_ERROR_14);
        assert_eq!(missing.data, 2);
    }

    #[test]
    fn user_fflags_merge_by_control_bits() {
        let mut kq = Kqueue14::new14();
        kq.apply_change14(&change14(1, Filter14::User, EV_ADD_14));
        let mut trig = change14(1, Filter14::User, 0);
        trig.fflags = FF_OR_14 | 0b0101;
        kq.apply_change14(&trig);
        trig.fflags = FF_OR_14 | 0b0010;
        kq.apply_change14(&trig);
        let events = kq.wait14(2);
        assert_eq!(events[0].fflags, 0b0111);
        trig.fflags = FF_AND_14 | 0b0101;
        kq.apply_change14(&trig);
        let events = kq.wait14(2);
        assert_eq!(events[0].fflags, 0b0101);
        trig.fflags = FF_COPY_14 | 0b1000;
        kq.apply_change14(&trig);
        let events = kq.wait14(2);
        assert_eq!(events[0].fflags, 0b1000);
    }

    #[test]
    fn events_come_out_in_ident_filter_order_and_cap() {
        let mut kq = Kqueue14::new14();
        for ident in [30u64, 10, 20] {
            kq.apply_change14(&change14(ident, Filter14::MachPort, EV_ADD_14));
            kq.post_port_message14(ident);
        }
        let events = kq.wait14(2);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].ident, 10);
        assert_eq!(events[1].ident, 20);
        // Level-triggered: undelivered and delivered both stay ready.
        let events = kq.wait14(4);
        assert_eq!(events.len(), 3);
        assert_eq!(events[2].ident, 30);
    }
}
