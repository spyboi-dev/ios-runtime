//! Round 13: Mach message trailer validation, VM pageout candidate
//! selection, thread state flavor conversion, socket buffer accounting.

use std::collections::{BTreeMap, HashMap, VecDeque};

// ---------- Mach message trailers ----------

/// Trailer format 0, the only format this round validates.
pub const MACH_MSG_TRAILER_FORMAT_0_13: u32 = 0;

/// Trailer element bits, in the order the kernel writes them.
pub const TRAILER_SEQNO_13: u32 = 1 << 0;
pub const TRAILER_SENDER_13: u32 = 1 << 1;
pub const TRAILER_AUDIT_13: u32 = 1 << 2;
pub const TRAILER_CONTEXT_13: u32 = 1 << 3;
pub const TRAILER_LABELS_13: u32 = 1 << 4;
pub const TRAILER_KNOWN_MASK_13: u32 =
    TRAILER_SEQNO_13 | TRAILER_SENDER_13 | TRAILER_AUDIT_13 | TRAILER_CONTEXT_13 | TRAILER_LABELS_13;

/// Byte size of one trailer element.
pub fn trailer_element_size13(element: u32) -> usize {
    match element {
        TRAILER_SEQNO_13 => 4,
        TRAILER_SENDER_13 => 8,
        TRAILER_AUDIT_13 => 32,
        TRAILER_CONTEXT_13 => 8,
        TRAILER_LABELS_13 => 4,
        _ => 0,
    }
}

/// Elements in wire order.
pub const TRAILER_ELEMENT_ORDER_13: [u32; 5] = [
    TRAILER_SEQNO_13,
    TRAILER_SENDER_13,
    TRAILER_AUDIT_13,
    TRAILER_CONTEXT_13,
    TRAILER_LABELS_13,
];

/// Trailer size for a present-element mask: 8-byte header plus elements,
/// rounded up to 4-byte alignment.
pub fn trailer_size13(present_mask: u32) -> usize {
    let mut size = 8usize;
    for element in TRAILER_ELEMENT_ORDER_13 {
        if present_mask & element != 0 {
            size += trailer_element_size13(element);
        }
    }
    size.div_ceil(4) * 4
}

/// Byte offset where the trailer starts: the message size rounded up to
/// 4-byte alignment.
pub fn trailer_offset13(message_size: usize) -> usize {
    message_size.div_ceil(4) * 4
}

/// What a receiver asked for and what it expects to see.
#[derive(Debug, Clone, Default)]
pub struct TrailerExpectation13 {
    pub requested_mask: u32,
    pub required_mask: u32,
    pub sender: Option<[u32; 2]>,
    pub audit: Option<[u32; 8]>,
    pub context: Option<u64>,
    pub labels: Option<u32>,
}

/// A parsed, validated trailer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachTrailer13 {
    pub format: u32,
    pub size: usize,
    pub present_mask: u32,
    pub seqno: Option<u32>,
    pub sender: Option<[u32; 2]>,
    pub audit: Option<[u32; 8]>,
    pub context: Option<u64>,
    pub labels: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrailerError13 {
    UnknownElementMask(u32),
    RequiredNotRequested(u32),
    Truncated { needed: usize, available: usize },
    BadFormat(u32),
    SizeMismatch { declared: usize, computed: usize },
    UnexpectedElement(u32),
    MissingElement(u32),
    SenderMismatch { expected: [u32; 2], found: [u32; 2] },
    AuditMismatch,
    ContextMismatch { expected: u64, found: u64 },
    LabelMismatch { expected: u32, found: u32 },
    Replay { port: u32, last: u32, seqno: u32 },
}

fn lowest_bit13(mask: u32) -> u32 {
    mask & mask.wrapping_neg()
}

/// Encode a format-0 trailer for `present_mask`. Elements absent from the
/// mask are not written even when values are supplied.
#[allow(clippy::too_many_arguments)]
pub fn encode_trailer13(
    present_mask: u32,
    seqno: u32,
    sender: [u32; 2],
    audit: [u32; 8],
    context: u64,
    labels: u32,
) -> Result<Vec<u8>, TrailerError13> {
    if present_mask & !TRAILER_KNOWN_MASK_13 != 0 {
        return Err(TrailerError13::UnknownElementMask(present_mask));
    }
    let size = trailer_size13(present_mask);
    let mut out = vec![0u8; size];
    out[0..4].copy_from_slice(&MACH_MSG_TRAILER_FORMAT_0_13.to_le_bytes());
    out[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    let mut cursor = 8usize;
    for element in TRAILER_ELEMENT_ORDER_13 {
        if present_mask & element == 0 {
            continue;
        }
        match element {
            TRAILER_SEQNO_13 => {
                out[cursor..cursor + 4].copy_from_slice(&seqno.to_le_bytes());
                cursor += 4;
            }
            TRAILER_SENDER_13 => {
                for word in sender {
                    out[cursor..cursor + 4].copy_from_slice(&word.to_le_bytes());
                    cursor += 4;
                }
            }
            TRAILER_AUDIT_13 => {
                for word in audit {
                    out[cursor..cursor + 4].copy_from_slice(&word.to_le_bytes());
                    cursor += 4;
                }
            }
            TRAILER_CONTEXT_13 => {
                out[cursor..cursor + 8].copy_from_slice(&context.to_le_bytes());
                cursor += 8;
            }
            TRAILER_LABELS_13 => {
                out[cursor..cursor + 4].copy_from_slice(&labels.to_le_bytes());
                cursor += 4;
            }
            _ => unreachable!(),
        }
    }
    Ok(out)
}

/// Validate the trailer that follows a `message_size`-byte message inside
/// `buffer`. `present_mask` is the set of elements the kernel actually
/// wrote; it must be a subset of what was requested and a superset of what
/// is required, and the declared trailer size must match it exactly.
pub fn validate_trailer13(
    message_size: usize,
    buffer: &[u8],
    present_mask: u32,
    expectation: &TrailerExpectation13,
) -> Result<MachTrailer13, TrailerError13> {
    for mask in [
        present_mask,
        expectation.requested_mask,
        expectation.required_mask,
    ] {
        if mask & !TRAILER_KNOWN_MASK_13 != 0 {
            return Err(TrailerError13::UnknownElementMask(mask));
        }
    }
    if expectation.required_mask & !expectation.requested_mask != 0 {
        return Err(TrailerError13::RequiredNotRequested(
            expectation.required_mask & !expectation.requested_mask,
        ));
    }
    if present_mask & !expectation.requested_mask != 0 {
        return Err(TrailerError13::UnexpectedElement(lowest_bit13(
            present_mask & !expectation.requested_mask,
        )));
    }
    if expectation.required_mask & !present_mask != 0 {
        return Err(TrailerError13::MissingElement(lowest_bit13(
            expectation.required_mask & !present_mask,
        )));
    }
    let offset = trailer_offset13(message_size);
    if buffer.len() < offset + 8 {
        return Err(TrailerError13::Truncated {
            needed: offset + 8,
            available: buffer.len(),
        });
    }
    let format = u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap());
    if format != MACH_MSG_TRAILER_FORMAT_0_13 {
        return Err(TrailerError13::BadFormat(format));
    }
    let declared = u32::from_le_bytes(buffer[offset + 4..offset + 8].try_into().unwrap()) as usize;
    let computed = trailer_size13(present_mask);
    if declared != computed {
        return Err(TrailerError13::SizeMismatch { declared, computed });
    }
    if buffer.len() < offset + declared {
        return Err(TrailerError13::Truncated {
            needed: offset + declared,
            available: buffer.len(),
        });
    }
    let mut cursor = offset + 8;
    let mut trailer = MachTrailer13 {
        format,
        size: declared,
        present_mask,
        seqno: None,
        sender: None,
        audit: None,
        context: None,
        labels: None,
    };
    let read_u32 = |buffer: &[u8], at: usize| -> u32 {
        u32::from_le_bytes(buffer[at..at + 4].try_into().unwrap())
    };
    for element in TRAILER_ELEMENT_ORDER_13 {
        if present_mask & element == 0 {
            continue;
        }
        match element {
            TRAILER_SEQNO_13 => {
                trailer.seqno = Some(read_u32(buffer, cursor));
                cursor += 4;
            }
            TRAILER_SENDER_13 => {
                trailer.sender = Some([read_u32(buffer, cursor), read_u32(buffer, cursor + 4)]);
                cursor += 8;
            }
            TRAILER_AUDIT_13 => {
                let mut audit = [0u32; 8];
                for (i, word) in audit.iter_mut().enumerate() {
                    *word = read_u32(buffer, cursor + i * 4);
                }
                trailer.audit = Some(audit);
                cursor += 32;
            }
            TRAILER_CONTEXT_13 => {
                trailer.context = Some(u64::from_le_bytes(
                    buffer[cursor..cursor + 8].try_into().unwrap(),
                ));
                cursor += 8;
            }
            TRAILER_LABELS_13 => {
                trailer.labels = Some(read_u32(buffer, cursor));
                cursor += 4;
            }
            _ => unreachable!(),
        }
    }
    if let Some(expected) = expectation.sender {
        match trailer.sender {
            None => return Err(TrailerError13::MissingElement(TRAILER_SENDER_13)),
            Some(found) if found != expected => {
                return Err(TrailerError13::SenderMismatch { expected, found });
            }
            _ => {}
        }
    }
    if let Some(expected) = expectation.audit {
        match trailer.audit {
            None => return Err(TrailerError13::MissingElement(TRAILER_AUDIT_13)),
            Some(found) if found != expected => return Err(TrailerError13::AuditMismatch),
            _ => {}
        }
    }
    if let Some(expected) = expectation.context {
        match trailer.context {
            None => return Err(TrailerError13::MissingElement(TRAILER_CONTEXT_13)),
            Some(found) if found != expected => {
                return Err(TrailerError13::ContextMismatch { expected, found });
            }
            _ => {}
        }
    }
    if let Some(expected) = expectation.labels {
        match trailer.labels {
            None => return Err(TrailerError13::MissingElement(TRAILER_LABELS_13)),
            Some(found) if found != expected => {
                return Err(TrailerError13::LabelMismatch { expected, found });
            }
            _ => {}
        }
    }
    Ok(trailer)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrailerStats13 {
    pub accepted: u64,
    pub rejected: u64,
    pub replays: u64,
}

/// Stateful validator: sequence numbers must strictly increase per port,
/// so a replayed or reordered message is rejected even when its trailer
/// is otherwise well formed.
#[derive(Debug, Default)]
pub struct TrailerValidator13 {
    last_seqno: HashMap<u32, u32>,
    pub stats: TrailerStats13,
}

impl TrailerValidator13 {
    pub fn new13() -> Self {
        Self::default()
    }

    pub fn validate13(
        &mut self,
        port: u32,
        message_size: usize,
        buffer: &[u8],
        present_mask: u32,
        expectation: &TrailerExpectation13,
    ) -> Result<MachTrailer13, TrailerError13> {
        let trailer = match validate_trailer13(message_size, buffer, present_mask, expectation) {
            Ok(trailer) => trailer,
            Err(error) => {
                self.stats.rejected += 1;
                return Err(error);
            }
        };
        if let Some(seqno) = trailer.seqno {
            if let Some(&last) = self.last_seqno.get(&port) {
                if seqno <= last {
                    self.stats.rejected += 1;
                    self.stats.replays += 1;
                    return Err(TrailerError13::Replay { port, last, seqno });
                }
            }
            self.last_seqno.insert(port, seqno);
        }
        self.stats.accepted += 1;
        Ok(trailer)
    }

    pub fn last_seqno13(&self, port: u32) -> Option<u32> {
        self.last_seqno.get(&port).copied()
    }
}

// ---------- VM pageout candidate selection ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind13 {
    Purgeable,
    Speculative,
    File,
    Anonymous,
}

impl PageKind13 {
    fn rank13(self) -> u8 {
        match self {
            PageKind13::Purgeable => 0,
            PageKind13::Speculative => 1,
            PageKind13::File => 2,
            PageKind13::Anonymous => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageQueue13 {
    Active,
    Inactive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageState13 {
    Resident,
    WritebackPending,
    Compressed { bytes: usize },
    Swapped,
    Dropped,
}

#[derive(Debug, Clone)]
pub struct Page13 {
    pub id: u64,
    pub owner: u32,
    pub kind: PageKind13,
    pub queue: PageQueue13,
    pub state: PageState13,
    pub dirty: bool,
    pub wired: bool,
    pub referenced: bool,
    pub zero_filled: bool,
    pub age_ticks: u64,
    /// Lower is less important; its pages are reclaimed first.
    pub owner_priority: u8,
    /// Estimated compressed size; 0 means "half a page".
    pub compressed_bytes: usize,
    pub last_pageout_tick: u64,
}

impl Page13 {
    pub fn new13(id: u64, owner: u32, kind: PageKind13) -> Self {
        Self {
            id,
            owner,
            kind,
            queue: PageQueue13::Inactive,
            state: PageState13::Resident,
            dirty: false,
            wired: false,
            referenced: false,
            zero_filled: false,
            age_ticks: 0,
            owner_priority: 128,
            compressed_bytes: 0,
            last_pageout_tick: 0,
        }
    }

    fn compressed_size13(&self, page_size: usize) -> usize {
        if self.compressed_bytes == 0 {
            page_size / 2
        } else {
            self.compressed_bytes
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageoutAction13 {
    Drop,
    Compress,
    Swap,
    Writeback,
    Promote,
    Demote,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAction13 {
    pub page: u64,
    pub action: PageoutAction13,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageoutPlan13 {
    pub actions: Vec<PlannedAction13>,
    pub immediate_freed: usize,
    pub pending_freed: usize,
    pub promotions: usize,
    pub demotions: usize,
    pub skipped_wired: usize,
    pub compressor_bytes_after: usize,
    pub target_met: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PageoutPolicy13 {
    pub page_size: usize,
    pub compressor_capacity_bytes: usize,
    /// Per-owner cap on pages taken in the fairness pass; 0 = unlimited.
    pub max_share_per_owner: usize,
    /// Faults within this many ticks of pageout count as thrash.
    pub thrash_window_ticks: u64,
}

impl Default for PageoutPolicy13 {
    fn default() -> Self {
        Self {
            page_size: 16384,
            compressor_capacity_bytes: 1 << 20,
            max_share_per_owner: 0,
            thrash_window_ticks: 10,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PageoutStats13 {
    pub plans: u64,
    pub dropped: u64,
    pub compressed: u64,
    pub swapped: u64,
    pub writebacks: u64,
    pub promotions: u64,
    pub demotions: u64,
    pub refaults: u64,
    pub thrash: u64,
}

#[derive(Debug)]
pub struct PageoutDaemon13 {
    pages: BTreeMap<u64, Page13>,
    compressor_used: usize,
    tick: u64,
    pub policy: PageoutPolicy13,
    pub stats: PageoutStats13,
}

impl PageoutDaemon13 {
    pub fn new13(policy: PageoutPolicy13) -> Self {
        Self {
            pages: BTreeMap::new(),
            compressor_used: 0,
            tick: 0,
            policy,
            stats: PageoutStats13::default(),
        }
    }

    pub fn add_page13(&mut self, page: Page13) {
        self.pages.insert(page.id, page);
    }

    pub fn page13(&self, id: u64) -> Option<&Page13> {
        self.pages.get(&id)
    }

    pub fn compressor_used13(&self) -> usize {
        self.compressor_used
    }

    pub fn tick13(&mut self, ticks: u64) {
        self.tick += ticks;
    }

    fn action_for13(&self, page: &Page13, compressor_used: usize) -> PageoutAction13 {
        match (page.kind, page.dirty) {
            (PageKind13::Purgeable, _) | (PageKind13::Speculative, _) => PageoutAction13::Drop,
            (PageKind13::File, false) => PageoutAction13::Drop,
            (PageKind13::File, true) => PageoutAction13::Writeback,
            (PageKind13::Anonymous, _) if page.zero_filled && !page.dirty => {
                PageoutAction13::Drop
            }
            (PageKind13::Anonymous, _) => {
                let bytes = page.compressed_size13(self.policy.page_size);
                if compressor_used + bytes <= self.policy.compressor_capacity_bytes {
                    PageoutAction13::Compress
                } else {
                    PageoutAction13::Swap
                }
            }
        }
    }

    /// Plan reclaim of `target_free_pages` frames without mutating pages.
    /// Referenced inactive pages get a second chance (promoted, not
    /// reclaimed); wired pages are never candidates. A fairness pass caps
    /// pages per owner, then a second pass ignores the cap if the target
    /// is still unmet.
    pub fn plan13(&self, target_free_pages: usize) -> PageoutPlan13 {
        let mut plan = PageoutPlan13::default();
        let mut compressor_used = self.compressor_used;
        let mut candidates: Vec<&Page13> = Vec::new();
        for page in self.pages.values() {
            if page.state != PageState13::Resident {
                continue;
            }
            if page.wired {
                plan.skipped_wired += 1;
                continue;
            }
            if page.queue == PageQueue13::Inactive && page.referenced {
                plan.actions.push(PlannedAction13 {
                    page: page.id,
                    action: PageoutAction13::Promote,
                });
                plan.promotions += 1;
                continue;
            }
            if page.queue == PageQueue13::Active && page.referenced {
                // Aging: an active page that was referenced since the
                // last scan loses its reference bit and moves to the
                // inactive queue; it becomes a candidate next pass.
                plan.actions.push(PlannedAction13 {
                    page: page.id,
                    action: PageoutAction13::Demote,
                });
                plan.demotions += 1;
                continue;
            }
            candidates.push(page);
        }
        candidates.sort_by(|a, b| {
            a.owner_priority
                .cmp(&b.owner_priority)
                .then(a.kind.rank13().cmp(&b.kind.rank13()))
                .then(b.age_ticks.cmp(&a.age_ticks))
                .then(a.id.cmp(&b.id))
        });
        let mut taken: Vec<u64> = Vec::new();
        let mut per_owner: HashMap<u32, usize> = HashMap::new();
        let mut projected = 0usize;
        for pass in 0..2 {
            for page in &candidates {
                if projected >= target_free_pages {
                    break;
                }
                if taken.contains(&page.id) {
                    continue;
                }
                if pass == 0 && self.policy.max_share_per_owner > 0 {
                    let count = per_owner.get(&page.owner).copied().unwrap_or(0);
                    if count >= self.policy.max_share_per_owner {
                        continue;
                    }
                }
                let action = self.action_for13(page, compressor_used);
                match action {
                    PageoutAction13::Compress => {
                        compressor_used += page.compressed_size13(self.policy.page_size);
                        plan.immediate_freed += 1;
                    }
                    PageoutAction13::Writeback => plan.pending_freed += 1,
                    _ => plan.immediate_freed += 1,
                }
                projected += 1;
                taken.push(page.id);
                *per_owner.entry(page.owner).or_insert(0) += 1;
                plan.actions.push(PlannedAction13 {
                    page: page.id,
                    action,
                });
            }
            if projected >= target_free_pages {
                break;
            }
        }
        plan.compressor_bytes_after = compressor_used;
        plan.target_met = projected >= target_free_pages;
        plan
    }

    /// Apply a plan: drops, compressions and swaps free their frame at
    /// once; writebacks stay resident until `complete_writeback13`.
    pub fn apply13(&mut self, plan: &PageoutPlan13) {
        self.stats.plans += 1;
        for planned in &plan.actions {
            let tick = self.tick;
            let page_size = self.policy.page_size;
            let Some(page) = self.pages.get_mut(&planned.page) else {
                continue;
            };
            match planned.action {
                PageoutAction13::Promote => {
                    page.queue = PageQueue13::Active;
                    page.referenced = false;
                    page.age_ticks = 0;
                    self.stats.promotions += 1;
                }
                PageoutAction13::Demote => {
                    page.queue = PageQueue13::Inactive;
                    page.referenced = false;
                    self.stats.demotions += 1;
                }
                PageoutAction13::Drop => {
                    page.state = PageState13::Dropped;
                    page.last_pageout_tick = tick;
                    self.stats.dropped += 1;
                }
                PageoutAction13::Compress => {
                    let bytes = page.compressed_size13(page_size);
                    page.state = PageState13::Compressed { bytes };
                    page.last_pageout_tick = tick;
                    self.compressor_used += bytes;
                    self.stats.compressed += 1;
                }
                PageoutAction13::Swap => {
                    page.state = PageState13::Swapped;
                    page.last_pageout_tick = tick;
                    self.stats.swapped += 1;
                }
                PageoutAction13::Writeback => {
                    page.state = PageState13::WritebackPending;
                    self.stats.writebacks += 1;
                }
            }
        }
    }

    /// Finish writebacks: written pages are reclaimed, freeing their frame.
    pub fn complete_writeback13(&mut self, ids: &[u64]) -> usize {
        let mut freed = 0;
        for id in ids {
            if let Some(page) = self.pages.get_mut(id) {
                if page.state == PageState13::WritebackPending {
                    page.state = PageState13::Dropped;
                    page.dirty = false;
                    page.last_pageout_tick = self.tick;
                    freed += 1;
                }
            }
        }
        freed
    }

    /// Fault a page back in. Returns true when a refault happened.
    pub fn fault13(&mut self, id: u64) -> bool {
        let tick = self.tick;
        let window = self.policy.thrash_window_ticks;
        let Some(page) = self.pages.get_mut(&id) else {
            return false;
        };
        let refault = match page.state {
            PageState13::Resident | PageState13::WritebackPending => false,
            PageState13::Compressed { bytes } => {
                self.compressor_used -= bytes;
                true
            }
            PageState13::Swapped | PageState13::Dropped => true,
        };
        if refault {
            if tick.saturating_sub(page.last_pageout_tick) <= window {
                self.stats.thrash += 1;
            }
            self.stats.refaults += 1;
            page.state = PageState13::Resident;
            page.queue = PageQueue13::Active;
            page.referenced = true;
            page.age_ticks = 0;
        } else {
            page.referenced = true;
        }
        refault
    }
}

// ---------- Thread state flavor conversion ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadState13 {
    pub gpr: [u64; 29],
    pub fp: u64,
    pub lr: u64,
    pub sp: u64,
    pub pc: u64,
    pub cpsr: u32,
    pub far: u64,
    pub esr: u64,
    pub exception: u32,
    pub neon: [[u8; 16]; 32],
    pub fpsr: u32,
    pub fpcr: u32,
}

impl Default for ThreadState13 {
    fn default() -> Self {
        Self {
            gpr: [0; 29],
            fp: 0,
            lr: 0,
            sp: 0,
            pc: 0,
            cpsr: 0,
            far: 0,
            esr: 0,
            exception: 0,
            neon: [[0; 16]; 32],
            fpsr: 0,
            fpcr: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateFlavor13 {
    General,
    Exception,
    Neon,
    Legacy32,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneralState13 {
    pub gpr: [u64; 29],
    pub fp: u64,
    pub lr: u64,
    pub sp: u64,
    pub pc: u64,
    pub cpsr: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionState13 {
    pub far: u64,
    pub esr: u64,
    pub exception: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeonState13 {
    pub regs: [[u8; 16]; 32],
    pub fpsr: u32,
    pub fpcr: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyState13 {
    pub r: [u32; 13],
    pub sp: u32,
    pub lr: u32,
    pub pc: u32,
    pub cpsr: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateView13 {
    General(GeneralState13),
    Exception(ExceptionState13),
    Neon(Box<NeonState13>),
    Legacy32(LegacyState13),
    Full(Box<ThreadState13>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateError13 {
    MisalignedPc(u64),
    MisalignedSp(u64),
    ReservedCpsrBits(u32),
    ReservedFpsrBits(u32),
    ReservedFpcrBits(u32),
    ExceptionSetRefused,
    AddressTooLarge { field: &'static str, value: u64 },
    BadLegacyMode(u32),
}

/// Byte size of a flavor as the kernel reports it.
pub fn state_size13(flavor: StateFlavor13) -> usize {
    match flavor {
        StateFlavor13::General => 272,
        StateFlavor13::Exception => 24,
        StateFlavor13::Neon => 520,
        StateFlavor13::Legacy32 => 68,
        StateFlavor13::Full => 272 + 24 + 520,
    }
}

const CPSR_ALLOWED_13: u32 = 0xf030_03df;
const FPSR_ALLOWED_13: u32 = 0xf800_009f;
const FPCR_ALLOWED_13: u32 = 0x03c0_8f00;

fn validate_general13(general: &GeneralState13) -> Result<(), StateError13> {
    if general.pc % 4 != 0 {
        return Err(StateError13::MisalignedPc(general.pc));
    }
    if general.sp % 16 != 0 {
        return Err(StateError13::MisalignedSp(general.sp));
    }
    let reserved = general.cpsr & !CPSR_ALLOWED_13;
    if reserved != 0 || general.cpsr & 0x10 != 0 {
        return Err(StateError13::ReservedCpsrBits(
            reserved | (general.cpsr & 0x10),
        ));
    }
    Ok(())
}

fn validate_neon13(neon: &NeonState13) -> Result<(), StateError13> {
    let fpsr_reserved = neon.fpsr & !FPSR_ALLOWED_13;
    if fpsr_reserved != 0 {
        return Err(StateError13::ReservedFpsrBits(fpsr_reserved));
    }
    let fpcr_reserved = neon.fpcr & !FPCR_ALLOWED_13;
    if fpcr_reserved != 0 {
        return Err(StateError13::ReservedFpcrBits(fpcr_reserved));
    }
    Ok(())
}

fn to_legacy13(state: &ThreadState13) -> Result<LegacyState13, StateError13> {
    for (field, value) in [("pc", state.pc), ("sp", state.sp), ("lr", state.lr)] {
        if value > u32::MAX as u64 {
            return Err(StateError13::AddressTooLarge { field, value });
        }
    }
    let mut r = [0u32; 13];
    for (i, reg) in r.iter_mut().enumerate() {
        *reg = state.gpr[i] as u32;
    }
    Ok(LegacyState13 {
        r,
        sp: state.sp as u32,
        lr: state.lr as u32,
        pc: state.pc as u32,
        cpsr: (state.cpsr & 0xf000_0000) | 0x10,
    })
}

/// Read one flavor out of the full state.
pub fn get_state13(
    state: &ThreadState13,
    flavor: StateFlavor13,
) -> Result<StateView13, StateError13> {
    Ok(match flavor {
        StateFlavor13::General => StateView13::General(GeneralState13 {
            gpr: state.gpr,
            fp: state.fp,
            lr: state.lr,
            sp: state.sp,
            pc: state.pc,
            cpsr: state.cpsr,
        }),
        StateFlavor13::Exception => StateView13::Exception(ExceptionState13 {
            far: state.far,
            esr: state.esr,
            exception: state.exception,
        }),
        StateFlavor13::Neon => StateView13::Neon(Box::new(NeonState13 {
            regs: state.neon,
            fpsr: state.fpsr,
            fpcr: state.fpcr,
        })),
        StateFlavor13::Legacy32 => StateView13::Legacy32(to_legacy13(state)?),
        StateFlavor13::Full => StateView13::Full(Box::new(state.clone())),
    })
}

/// Write one flavor into the full state. Validation runs before any field
/// changes, so a refused set leaves the state untouched. Subset flavors
/// merge: registers outside the flavor keep their values. Exception state
/// is refused unless `allow_exception_set` is set, matching the kernel's
/// refusal to let user threads forge fault state.
pub fn set_state13(
    state: &mut ThreadState13,
    view: &StateView13,
    allow_exception_set: bool,
) -> Result<(), StateError13> {
    match view {
        StateView13::General(general) => {
            validate_general13(general)?;
            state.gpr = general.gpr;
            state.fp = general.fp;
            state.lr = general.lr;
            state.sp = general.sp;
            state.pc = general.pc;
            state.cpsr = general.cpsr;
        }
        StateView13::Exception(exception) => {
            if !allow_exception_set {
                return Err(StateError13::ExceptionSetRefused);
            }
            state.far = exception.far;
            state.esr = exception.esr;
            state.exception = exception.exception;
        }
        StateView13::Neon(neon) => {
            validate_neon13(neon)?;
            state.neon = neon.regs;
            state.fpsr = neon.fpsr;
            state.fpcr = neon.fpcr;
        }
        StateView13::Legacy32(legacy) => {
            if legacy.pc % 4 != 0 {
                return Err(StateError13::MisalignedPc(legacy.pc as u64));
            }
            if legacy.sp % 16 != 0 {
                return Err(StateError13::MisalignedSp(legacy.sp as u64));
            }
            if legacy.cpsr & 0x1f != 0x10 {
                return Err(StateError13::BadLegacyMode(legacy.cpsr & 0x1f));
            }
            for (i, reg) in legacy.r.iter().enumerate() {
                state.gpr[i] = *reg as u64;
            }
            state.sp = legacy.sp as u64;
            state.lr = legacy.lr as u64;
            state.pc = legacy.pc as u64;
            state.cpsr = legacy.cpsr & 0xf000_0000;
        }
        StateView13::Full(full) => {
            validate_general13(&GeneralState13 {
                gpr: full.gpr,
                fp: full.fp,
                lr: full.lr,
                sp: full.sp,
                pc: full.pc,
                cpsr: full.cpsr,
            })?;
            validate_neon13(&NeonState13 {
                regs: full.neon,
                fpsr: full.fpsr,
                fpcr: full.fpcr,
            })?;
            if !allow_exception_set
                && (full.far != state.far
                    || full.esr != state.esr
                    || full.exception != state.exception)
            {
                return Err(StateError13::ExceptionSetRefused);
            }
            *state = (**full).clone();
        }
    }
    Ok(())
}

/// Convert the full state to another flavor's view.
pub fn convert_state13(
    state: &ThreadState13,
    flavor: StateFlavor13,
) -> Result<StateView13, StateError13> {
    get_state13(state, flavor)
}

// ---------- Socket buffer accounting ----------

pub const MBUF_DATA_13: usize = 256;
pub const MBUF_OVERHEAD_13: usize = 32;
pub const CLUSTER_DATA_13: usize = 2048;
pub const SOCKET_BUFFER_MIN_13: usize = 1024;
pub const SOCKET_BUFFER_MAX_13: usize = 1 << 20;

/// Charged bytes for one chunk of `len` payload bytes: small payloads ride
/// in one 256-byte mbuf, larger ones in 2048-byte clusters, each mbuf
/// charging its header overhead against the socket buffer.
pub fn socket_charge13(len: usize) -> (usize, usize) {
    if len <= MBUF_DATA_13 {
        (1, MBUF_DATA_13 + MBUF_OVERHEAD_13)
    } else {
        let clusters = len.div_ceil(CLUSTER_DATA_13);
        (clusters, clusters * (CLUSTER_DATA_13 + MBUF_OVERHEAD_13))
    }
}

#[derive(Debug, Clone)]
struct Chunk13 {
    payload: Vec<u8>,
    charged: usize,
    datagram: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SocketStats13 {
    pub sent_bytes: u64,
    pub received_bytes: u64,
    pub partial_writes: u64,
    pub dropped_datagrams: u64,
    pub resets: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketError13 {
    WouldBlock,
    BrokenPipe,
    Reset,
    Closed,
    MessageTooLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutdown13 {
    Read,
    Write,
    Both,
}

#[derive(Debug)]
struct Endpoint13 {
    snd_capacity: usize,
    rcv_capacity: usize,
    snd_lowat: usize,
    rcv_lowat: usize,
    outbox: VecDeque<Chunk13>,
    shutdown_write: bool,
    shutdown_read: bool,
    closed: bool,
    reset: bool,
    stats: SocketStats13,
}

impl Endpoint13 {
    fn new13(snd_capacity: usize, rcv_capacity: usize) -> Self {
        Self {
            snd_capacity,
            rcv_capacity,
            snd_lowat: 1,
            rcv_lowat: 1,
            outbox: VecDeque::new(),
            shutdown_write: false,
            shutdown_read: false,
            closed: false,
            reset: false,
            stats: SocketStats13::default(),
        }
    }

    fn outbox_charged13(&self) -> usize {
        self.outbox.iter().map(|chunk| chunk.charged).sum()
    }

    fn outbox_payload13(&self) -> usize {
        self.outbox.iter().map(|chunk| chunk.payload.len()).sum()
    }
}

/// A connected socket pair with mbuf-charged send/receive accounting.
/// Data sits in the sender's outbox until the peer reads it, charged
/// against both the sender's send capacity and the peer's receive
/// capacity (the receive window).
#[derive(Debug)]
pub struct SocketBuffer13 {
    endpoints: [Endpoint13; 2],
}

impl SocketBuffer13 {
    pub fn new13(snd_capacity: usize, rcv_capacity: usize) -> Self {
        Self {
            endpoints: [
                Endpoint13::new13(snd_capacity, rcv_capacity),
                Endpoint13::new13(snd_capacity, rcv_capacity),
            ],
        }
    }

    fn peer13(endpoint: usize) -> usize {
        1 - endpoint
    }

    pub fn stats13(&self, endpoint: usize) -> SocketStats13 {
        self.endpoints[endpoint].stats
    }

    pub fn queued_payload13(&self, endpoint: usize) -> usize {
        self.endpoints[endpoint].outbox_payload13()
    }

    pub fn queued_charge13(&self, endpoint: usize) -> usize {
        self.endpoints[endpoint].outbox_charged13()
    }

    /// Free receive window of `endpoint` in charged bytes.
    pub fn receive_window13(&self, endpoint: usize) -> usize {
        let peer = Self::peer13(endpoint);
        self.endpoints[endpoint]
            .rcv_capacity
            .saturating_sub(self.endpoints[peer].outbox_charged13())
    }

    pub fn set_lowat13(&mut self, endpoint: usize, snd_lowat: usize, rcv_lowat: usize) {
        self.endpoints[endpoint].snd_lowat = snd_lowat.max(1);
        self.endpoints[endpoint].rcv_lowat = rcv_lowat.max(1);
    }

    /// Resize buffers: clamped to [min, max] and never below the charge
    /// already queued. Returns the actual (send, receive) capacities.
    pub fn set_buffers13(
        &mut self,
        endpoint: usize,
        snd_capacity: usize,
        rcv_capacity: usize,
    ) -> (usize, usize) {
        let queued = self.endpoints[endpoint].outbox_charged13();
        let peer_queued = self.endpoints[Self::peer13(endpoint)].outbox_charged13();
        let snd = snd_capacity
            .clamp(SOCKET_BUFFER_MIN_13, SOCKET_BUFFER_MAX_13)
            .max(queued);
        let rcv = rcv_capacity
            .clamp(SOCKET_BUFFER_MIN_13, SOCKET_BUFFER_MAX_13)
            .max(peer_queued);
        self.endpoints[endpoint].snd_capacity = snd;
        self.endpoints[endpoint].rcv_capacity = rcv;
        (snd, rcv)
    }

    fn check_sendable13(&self, endpoint: usize) -> Result<(), SocketError13> {
        let peer = Self::peer13(endpoint);
        if self.endpoints[endpoint].closed {
            return Err(SocketError13::Closed);
        }
        if self.endpoints[endpoint].reset {
            return Err(SocketError13::Reset);
        }
        if self.endpoints[endpoint].shutdown_write
            || self.endpoints[peer].closed
            || self.endpoints[peer].shutdown_read
        {
            return Err(SocketError13::BrokenPipe);
        }
        Ok(())
    }

    /// Stream send: queues as many whole 2048-byte chunks as fit in both
    /// the send capacity and the peer's receive window. Returns payload
    /// bytes accepted; a short count is a partial write.
    pub fn send13(&mut self, endpoint: usize, data: &[u8]) -> Result<usize, SocketError13> {
        self.check_sendable13(endpoint)?;
        let peer = Self::peer13(endpoint);
        let mut accepted = 0usize;
        let mut offset = 0usize;
        while offset < data.len() {
            let chunk_len = (data.len() - offset).min(CLUSTER_DATA_13);
            let (_, charged) = socket_charge13(chunk_len);
            let send_used = self.endpoints[endpoint].outbox_charged13();
            let window_used = self.endpoints[endpoint].outbox_charged13();
            if send_used + charged > self.endpoints[endpoint].snd_capacity
                || window_used + charged > self.endpoints[peer].rcv_capacity
            {
                break;
            }
            self.endpoints[endpoint].outbox.push_back(Chunk13 {
                payload: data[offset..offset + chunk_len].to_vec(),
                charged,
                datagram: false,
            });
            accepted += chunk_len;
            offset += chunk_len;
        }
        if accepted == 0 && !data.is_empty() {
            return Err(SocketError13::WouldBlock);
        }
        if accepted < data.len() {
            self.endpoints[endpoint].stats.partial_writes += 1;
        }
        self.endpoints[endpoint].stats.sent_bytes += accepted as u64;
        Ok(accepted)
    }

    /// Datagram send: the whole datagram queues or it drops, counted.
    pub fn send_datagram13(
        &mut self,
        endpoint: usize,
        data: &[u8],
    ) -> Result<usize, SocketError13> {
        self.check_sendable13(endpoint)?;
        let peer = Self::peer13(endpoint);
        let (_, charged) = socket_charge13(data.len());
        if charged > self.endpoints[endpoint].snd_capacity
            || charged > self.endpoints[peer].rcv_capacity
        {
            return Err(SocketError13::MessageTooLarge);
        }
        let used = self.endpoints[endpoint].outbox_charged13();
        if used + charged > self.endpoints[endpoint].snd_capacity
            || used + charged > self.endpoints[peer].rcv_capacity
        {
            self.endpoints[endpoint].stats.dropped_datagrams += 1;
            return Err(SocketError13::WouldBlock);
        }
        self.endpoints[endpoint].outbox.push_back(Chunk13 {
            payload: data.to_vec(),
            charged,
            datagram: true,
        });
        self.endpoints[endpoint].stats.sent_bytes += data.len() as u64;
        Ok(data.len())
    }

    /// Stream receive: up to `max` payload bytes from the peer's outbox.
    /// Ok(0) is EOF (peer shut down writing or closed after draining).
    pub fn recv13(&mut self, endpoint: usize, max: usize) -> Result<Vec<u8>, SocketError13> {
        let peer = Self::peer13(endpoint);
        if self.endpoints[endpoint].reset {
            return Err(SocketError13::Reset);
        }
        if self.endpoints[endpoint].closed || self.endpoints[endpoint].shutdown_read {
            return Err(SocketError13::Closed);
        }
        let mut out = Vec::new();
        while out.len() < max {
            let Some(chunk) = self.endpoints[peer].outbox.front_mut() else {
                break;
            };
            if chunk.datagram {
                break;
            }
            let take = (max - out.len()).min(chunk.payload.len());
            out.extend_from_slice(&chunk.payload[..take]);
            if take == chunk.payload.len() {
                self.endpoints[peer].outbox.pop_front();
            } else {
                chunk.payload.drain(..take);
                // Consumed 256-byte units free their charge; the mbuf
                // overhead stays until the chunk is fully read.
                chunk.charged = chunk.charged.saturating_sub((take / 256) * 256);
            }
        }
        if out.is_empty() {
            if self.endpoints[peer].shutdown_write || self.endpoints[peer].closed {
                return Ok(out);
            }
            return Err(SocketError13::WouldBlock);
        }
        self.endpoints[endpoint].stats.received_bytes += out.len() as u64;
        Ok(out)
    }

    /// Datagram receive: one datagram, truncated to `max` bytes with the
    /// full length reported; the remainder is discarded.
    pub fn recv_datagram13(
        &mut self,
        endpoint: usize,
        max: usize,
    ) -> Result<(Vec<u8>, usize), SocketError13> {
        let peer = Self::peer13(endpoint);
        if self.endpoints[endpoint].reset {
            return Err(SocketError13::Reset);
        }
        let Some(chunk) = self.endpoints[peer].outbox.pop_front() else {
            if self.endpoints[peer].shutdown_write || self.endpoints[peer].closed {
                return Ok((Vec::new(), 0));
            }
            return Err(SocketError13::WouldBlock);
        };
        let full = chunk.payload.len();
        let out = chunk.payload[..full.min(max)].to_vec();
        self.endpoints[endpoint].stats.received_bytes += out.len() as u64;
        Ok((out, full))
    }

    pub fn readable13(&self, endpoint: usize) -> bool {
        let peer = Self::peer13(endpoint);
        let queued = self.endpoints[peer].outbox_payload13();
        queued >= self.endpoints[endpoint].rcv_lowat
            || self.endpoints[peer].shutdown_write
            || self.endpoints[peer].closed
    }

    pub fn writable13(&self, endpoint: usize) -> bool {
        let peer = Self::peer13(endpoint);
        if self.endpoints[endpoint].closed
            || self.endpoints[endpoint].reset
            || self.endpoints[endpoint].shutdown_write
            || self.endpoints[peer].closed
            || self.endpoints[peer].shutdown_read
        {
            return false;
        }
        let used = self.endpoints[endpoint].outbox_charged13();
        let send_space = self.endpoints[endpoint].snd_capacity.saturating_sub(used);
        let window = self.endpoints[peer].rcv_capacity.saturating_sub(used);
        send_space.min(window) >= self.endpoints[endpoint].snd_lowat
    }

    pub fn shutdown13(&mut self, endpoint: usize, how: Shutdown13) {
        let peer = Self::peer13(endpoint);
        match how {
            Shutdown13::Write => self.endpoints[endpoint].shutdown_write = true,
            Shutdown13::Read => {
                self.endpoints[endpoint].shutdown_read = true;
                self.endpoints[peer].outbox.clear();
            }
            Shutdown13::Both => {
                self.endpoints[endpoint].shutdown_write = true;
                self.endpoints[endpoint].shutdown_read = true;
                self.endpoints[peer].outbox.clear();
            }
        }
    }

    /// Close: closing with unread received data resets the peer; a clean
    /// close lets the peer drain, then see EOF.
    pub fn close13(&mut self, endpoint: usize) {
        let peer = Self::peer13(endpoint);
        let unread = self.endpoints[peer].outbox_payload13();
        self.endpoints[endpoint].closed = true;
        if unread > 0 {
            self.endpoints[peer].outbox.clear();
            self.endpoints[peer].reset = true;
            self.endpoints[peer].stats.resets += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message_with_trailer13(
        message: &[u8],
        present_mask: u32,
        seqno: u32,
        sender: [u32; 2],
        audit: [u32; 8],
        context: u64,
        labels: u32,
    ) -> Vec<u8> {
        let mut buffer = vec![0u8; trailer_offset13(message.len())];
        buffer[..message.len()].copy_from_slice(message);
        let trailer = encode_trailer13(present_mask, seqno, sender, audit, context, labels)
            .unwrap();
        buffer.extend_from_slice(&trailer);
        buffer
    }

    #[test]
    fn trailer_sizes_and_offsets13() {
        assert_eq!(trailer_offset13(24), 24);
        assert_eq!(trailer_offset13(25), 28);
        assert_eq!(trailer_size13(0), 8);
        assert_eq!(trailer_size13(TRAILER_KNOWN_MASK_13), 64);
        assert_eq!(trailer_size13(TRAILER_SEQNO_13 | TRAILER_LABELS_13), 16);
        assert_eq!(encode_trailer13(1 << 9, 0, [0; 2], [0; 8], 0, 0),
            Err(TrailerError13::UnknownElementMask(1 << 9)));
    }

    #[test]
    fn trailer_validates_full_elements13() {
        let buffer = message_with_trailer13(
            b"hello",
            TRAILER_KNOWN_MASK_13,
            7,
            [1000, 20],
            [1, 2, 3, 4, 5, 6, 7, 8],
            0xfeed,
            3,
        );
        let expectation = TrailerExpectation13 {
            requested_mask: TRAILER_KNOWN_MASK_13,
            required_mask: TRAILER_SEQNO_13 | TRAILER_SENDER_13,
            sender: Some([1000, 20]),
            audit: Some([1, 2, 3, 4, 5, 6, 7, 8]),
            context: Some(0xfeed),
            labels: Some(3),
        };
        let trailer = validate_trailer13(5, &buffer, TRAILER_KNOWN_MASK_13, &expectation).unwrap();
        assert_eq!(trailer.seqno, Some(7));
        assert_eq!(trailer.size, 64);
        assert_eq!(trailer.sender, Some([1000, 20]));
    }

    #[test]
    fn trailer_rejects_unexpected_and_missing_elements13() {
        let buffer = message_with_trailer13(b"m", TRAILER_SEQNO_13, 1, [0; 2], [0; 8], 0, 0);
        let unexpected = TrailerExpectation13 {
            requested_mask: TRAILER_SENDER_13,
            ..Default::default()
        };
        assert_eq!(
            validate_trailer13(1, &buffer, TRAILER_SEQNO_13, &unexpected),
            Err(TrailerError13::UnexpectedElement(TRAILER_SEQNO_13))
        );
        let missing = TrailerExpectation13 {
            requested_mask: TRAILER_KNOWN_MASK_13,
            required_mask: TRAILER_AUDIT_13,
            ..Default::default()
        };
        assert_eq!(
            validate_trailer13(1, &buffer, TRAILER_SEQNO_13, &missing),
            Err(TrailerError13::MissingElement(TRAILER_AUDIT_13))
        );
        let not_requested = TrailerExpectation13 {
            requested_mask: TRAILER_SEQNO_13,
            required_mask: TRAILER_AUDIT_13,
            ..Default::default()
        };
        assert_eq!(
            validate_trailer13(1, &buffer, TRAILER_SEQNO_13, &not_requested),
            Err(TrailerError13::RequiredNotRequested(TRAILER_AUDIT_13))
        );
    }

    #[test]
    fn trailer_rejects_bad_format_size_and_truncation13() {
        let mut buffer = message_with_trailer13(b"m", TRAILER_SEQNO_13, 1, [0; 2], [0; 8], 0, 0);
        let expectation = TrailerExpectation13 {
            requested_mask: TRAILER_KNOWN_MASK_13,
            ..Default::default()
        };
        buffer[4] = 9;
        assert_eq!(
            validate_trailer13(1, &buffer, TRAILER_SEQNO_13, &expectation),
            Err(TrailerError13::BadFormat(9))
        );
        buffer[4] = 0;
        buffer[8] = 99;
        assert_eq!(
            validate_trailer13(1, &buffer, TRAILER_SEQNO_13, &expectation),
            Err(TrailerError13::SizeMismatch { declared: 99, computed: 12 })
        );
        buffer[8] = 12;
        buffer.truncate(14);
        assert_eq!(
            validate_trailer13(1, &buffer, TRAILER_SEQNO_13, &expectation),
            Err(TrailerError13::Truncated { needed: 16, available: 14 })
        );
    }

    #[test]
    fn trailer_rejects_sender_and_label_mismatch13() {
        let buffer = message_with_trailer13(
            b"m",
            TRAILER_SENDER_13 | TRAILER_LABELS_13,
            0,
            [5, 6],
            [0; 8],
            0,
            2,
        );
        let sender = TrailerExpectation13 {
            requested_mask: TRAILER_KNOWN_MASK_13,
            sender: Some([5, 7]),
            ..Default::default()
        };
        assert_eq!(
            validate_trailer13(1, &buffer, TRAILER_SENDER_13 | TRAILER_LABELS_13, &sender),
            Err(TrailerError13::SenderMismatch { expected: [5, 7], found: [5, 6] })
        );
        let labels = TrailerExpectation13 {
            requested_mask: TRAILER_KNOWN_MASK_13,
            labels: Some(9),
            ..Default::default()
        };
        assert_eq!(
            validate_trailer13(1, &buffer, TRAILER_SENDER_13 | TRAILER_LABELS_13, &labels),
            Err(TrailerError13::LabelMismatch { expected: 9, found: 2 })
        );
    }

    #[test]
    fn trailer_validator_rejects_replays_per_port13() {
        let expectation = TrailerExpectation13 {
            requested_mask: TRAILER_SEQNO_13,
            required_mask: TRAILER_SEQNO_13,
            ..Default::default()
        };
        let mut validator = TrailerValidator13::new13();
        for seqno in [3u32, 4] {
            let buffer = message_with_trailer13(b"m", TRAILER_SEQNO_13, seqno, [0; 2], [0; 8], 0, 0);
            validator.validate13(9, 1, &buffer, TRAILER_SEQNO_13, &expectation).unwrap();
        }
        let replay = message_with_trailer13(b"m", TRAILER_SEQNO_13, 4, [0; 2], [0; 8], 0, 0);
        assert_eq!(
            validator.validate13(9, 1, &replay, TRAILER_SEQNO_13, &expectation),
            Err(TrailerError13::Replay { port: 9, last: 4, seqno: 4 })
        );
        let other_port = message_with_trailer13(b"m", TRAILER_SEQNO_13, 1, [0; 2], [0; 8], 0, 0);
        validator.validate13(10, 1, &other_port, TRAILER_SEQNO_13, &expectation).unwrap();
        assert_eq!(validator.stats.accepted, 3);
        assert_eq!(validator.stats.replays, 1);
        assert_eq!(validator.last_seqno13(9), Some(4));
    }

    fn daemon13() -> PageoutDaemon13 {
        PageoutDaemon13::new13(PageoutPolicy13::default())
    }

    #[test]
    fn pageout_prefers_purgeable_and_speculative13() {
        let mut daemon = daemon13();
        let mut anon = Page13::new13(1, 7, PageKind13::Anonymous);
        anon.dirty = true;
        daemon.add_page13(anon);
        daemon.add_page13(Page13::new13(2, 7, PageKind13::Purgeable));
        daemon.add_page13(Page13::new13(3, 7, PageKind13::Speculative));
        let plan = daemon.plan13(2);
        let pages: Vec<u64> = plan.actions.iter().map(|a| a.page).collect();
        assert_eq!(pages, vec![2, 3]);
        assert_eq!(plan.immediate_freed, 2);
        assert!(plan.target_met);
    }

    #[test]
    fn pageout_promotes_referenced_and_skips_wired13() {
        let mut daemon = daemon13();
        let mut referenced = Page13::new13(1, 7, PageKind13::File);
        referenced.referenced = true;
        daemon.add_page13(referenced);
        let mut wired = Page13::new13(2, 7, PageKind13::File);
        wired.wired = true;
        daemon.add_page13(wired);
        daemon.add_page13(Page13::new13(3, 7, PageKind13::File));
        let plan = daemon.plan13(1);
        assert_eq!(plan.promotions, 1);
        assert_eq!(plan.skipped_wired, 1);
        daemon.apply13(&plan);
        let page = daemon.page13(1).unwrap();
        assert_eq!(page.queue, PageQueue13::Active);
        assert!(!page.referenced);
        assert_eq!(daemon.page13(3).unwrap().state, PageState13::Dropped);
    }

    #[test]
    fn pageout_dirty_file_writeback_then_frees13() {
        let mut daemon = daemon13();
        let mut dirty = Page13::new13(1, 7, PageKind13::File);
        dirty.dirty = true;
        daemon.add_page13(dirty);
        let plan = daemon.plan13(1);
        assert_eq!(plan.pending_freed, 1);
        assert_eq!(plan.immediate_freed, 0);
        daemon.apply13(&plan);
        assert_eq!(daemon.page13(1).unwrap().state, PageState13::WritebackPending);
        assert_eq!(daemon.complete_writeback13(&[1]), 1);
        assert_eq!(daemon.page13(1).unwrap().state, PageState13::Dropped);
        assert!(!daemon.page13(1).unwrap().dirty);
    }

    #[test]
    fn pageout_compresses_then_swaps_when_compressor_full13() {
        let policy = PageoutPolicy13 {
            compressor_capacity_bytes: 8192,
            ..Default::default()
        };
        let mut daemon = PageoutDaemon13::new13(policy);
        for id in [1u64, 2] {
            let mut page = Page13::new13(id, 7, PageKind13::Anonymous);
            page.dirty = true;
            daemon.add_page13(page);
        }
        let plan = daemon.plan13(2);
        assert_eq!(plan.actions[0].action, PageoutAction13::Compress);
        assert_eq!(plan.actions[1].action, PageoutAction13::Swap);
        assert_eq!(plan.compressor_bytes_after, 8192);
        daemon.apply13(&plan);
        assert_eq!(daemon.compressor_used13(), 8192);
    }

    #[test]
    fn pageout_fairness_cap_then_second_pass13() {
        let policy = PageoutPolicy13 {
            max_share_per_owner: 1,
            ..Default::default()
        };
        let mut daemon = PageoutDaemon13::new13(policy);
        for id in [1u64, 2, 3] {
            daemon.add_page13(Page13::new13(id, 7, PageKind13::File));
        }
        daemon.add_page13(Page13::new13(4, 8, PageKind13::File));
        let plan = daemon.plan13(2);
        let pages: Vec<u64> = plan.actions.iter().map(|a| a.page).collect();
        assert_eq!(pages, vec![1, 4]);
        let plan = daemon.plan13(4);
        assert_eq!(plan.actions.len(), 4);
        assert!(plan.target_met);
    }

    #[test]
    fn pageout_fault_counts_refault_and_thrash13() {
        let mut daemon = daemon13();
        let mut page = Page13::new13(1, 7, PageKind13::Anonymous);
        page.dirty = true;
        daemon.add_page13(page);
        daemon.tick13(100);
        let plan = daemon.plan13(1);
        daemon.apply13(&plan);
        daemon.tick13(3);
        assert!(daemon.fault13(1));
        assert_eq!(daemon.stats.refaults, 1);
        assert_eq!(daemon.stats.thrash, 1);
        assert_eq!(daemon.compressor_used13(), 0);
        daemon.tick13(100);
        // The faulted page is active and referenced: one pass ages it
        // to inactive, the next reclaims it.
        let plan = daemon.plan13(1);
        assert_eq!(plan.demotions, 1);
        daemon.apply13(&plan);
        let plan = daemon.plan13(1);
        daemon.apply13(&plan);
        daemon.tick13(50);
        assert!(daemon.fault13(1));
        assert_eq!(daemon.stats.thrash, 1);
    }

    #[test]
    fn pageout_unmet_target_reported13() {
        let mut daemon = daemon13();
        daemon.add_page13(Page13::new13(1, 7, PageKind13::File));
        let plan = daemon.plan13(5);
        assert!(!plan.target_met);
        assert_eq!(plan.immediate_freed, 1);
    }

    #[test]
    fn thread_state_flavors_merge_and_preserve13() {
        let mut state = ThreadState13 {
            pc: 0x1000,
            sp: 0x8000,
            ..Default::default()
        };
        state.gpr[0] = 42;
        let mut neon = NeonState13 {
            regs: [[0; 16]; 32],
            fpsr: 0,
            fpcr: 0x0040_0000,
        };
        neon.regs[3][0] = 0xab;
        set_state13(&mut state, &StateView13::Neon(Box::new(neon)), false).unwrap();
        assert_eq!(state.gpr[0], 42);
        assert_eq!(state.neon[3][0], 0xab);
        match get_state13(&state, StateFlavor13::General).unwrap() {
            StateView13::General(general) => assert_eq!(general.pc, 0x1000),
            other => panic!("wrong flavor {other:?}"),
        }
        assert_eq!(state_size13(StateFlavor13::General), 272);
        assert_eq!(state_size13(StateFlavor13::Neon), 520);
    }

    #[test]
    fn thread_state_refuses_bad_sets_atomically13() {
        let mut state = ThreadState13 {
            pc: 0x1000,
            sp: 0x8000,
            ..Default::default()
        };
        let bad = GeneralState13 {
            gpr: [9; 29],
            fp: 0,
            lr: 0,
            sp: 0x8001,
            pc: 0x1002,
            cpsr: 0,
        };
        assert_eq!(
            set_state13(&mut state, &StateView13::General(bad), false),
            Err(StateError13::MisalignedPc(0x1002))
        );
        assert_eq!(state.pc, 0x1000);
        assert_eq!(state.gpr[0], 0);
        let reserved = GeneralState13 {
            gpr: [0; 29],
            fp: 0,
            lr: 0,
            sp: 0x8000,
            pc: 0x1000,
            cpsr: 1 << 12,
        };
        assert_eq!(
            set_state13(&mut state, &StateView13::General(reserved), false),
            Err(StateError13::ReservedCpsrBits(1 << 12))
        );
    }

    #[test]
    fn thread_state_exception_set_gated13() {
        let mut state = ThreadState13::default();
        let exception = ExceptionState13 { far: 0xdead, esr: 0x9600_0000, exception: 1 };
        assert_eq!(
            set_state13(&mut state, &StateView13::Exception(exception), false),
            Err(StateError13::ExceptionSetRefused)
        );
        set_state13(&mut state, &StateView13::Exception(exception), true).unwrap();
        assert_eq!(state.far, 0xdead);
    }

    #[test]
    fn thread_state_legacy32_round_trip13() {
        let mut state = ThreadState13 {
            pc: 0x2000,
            sp: 0x9000,
            lr: 0x2100,
            cpsr: 0xa000_0000,
            ..Default::default()
        };
        state.gpr[0] = 0x1_0000_0005;
        state.gpr[20] = 77;
        let legacy = match convert_state13(&state, StateFlavor13::Legacy32).unwrap() {
            StateView13::Legacy32(legacy) => legacy,
            other => panic!("wrong flavor {other:?}"),
        };
        assert_eq!(legacy.r[0], 5);
        assert_eq!(legacy.cpsr, 0xa000_0010);
        set_state13(&mut state, &StateView13::Legacy32(legacy), false).unwrap();
        assert_eq!(state.gpr[0], 5);
        assert_eq!(state.gpr[20], 77);
        assert_eq!(state.cpsr, 0xa000_0000);
        state.pc = 0x1_0000_0000;
        assert_eq!(
            convert_state13(&state, StateFlavor13::Legacy32),
            Err(StateError13::AddressTooLarge { field: "pc", value: 0x1_0000_0000 })
        );
    }

    #[test]
    fn thread_state_neon_reserved_bits_refused13() {
        let mut state = ThreadState13::default();
        let neon = NeonState13 {
            regs: [[0; 16]; 32],
            fpsr: 1 << 20,
            fpcr: 0,
        };
        assert_eq!(
            set_state13(&mut state, &StateView13::Neon(Box::new(neon)), false),
            Err(StateError13::ReservedFpsrBits(1 << 20))
        );
    }

    #[test]
    fn socket_charge_math13() {
        assert_eq!(socket_charge13(0), (1, 288));
        assert_eq!(socket_charge13(256), (1, 288));
        assert_eq!(socket_charge13(257), (1, 2080));
        assert_eq!(socket_charge13(4096), (2, 4160));
    }

    #[test]
    fn socket_stream_partial_write_and_window13() {
        let mut pair = SocketBuffer13::new13(1 << 16, 2080);
        let data = vec![7u8; 4096];
        let sent = pair.send13(0, &data).unwrap();
        assert_eq!(sent, 2048);
        assert_eq!(pair.stats13(0).partial_writes, 1);
        assert_eq!(pair.receive_window13(1), 0);
        assert!(!pair.writable13(0));
        assert_eq!(pair.send13(0, b"x"), Err(SocketError13::WouldBlock));
        let received = pair.recv13(1, 1024).unwrap();
        assert_eq!(received.len(), 1024);
        assert!(pair.writable13(0));
        let rest = pair.recv13(1, 4096).unwrap();
        assert_eq!(rest.len(), 1024);
        assert_eq!(pair.recv13(1, 16), Err(SocketError13::WouldBlock));
    }

    #[test]
    fn socket_datagram_atomic_and_truncation13() {
        let mut pair = SocketBuffer13::new13(2080, 2080);
        pair.send_datagram13(0, &vec![1u8; 2000]).unwrap();
        assert_eq!(pair.send_datagram13(0, b"second"), Err(SocketError13::WouldBlock));
        assert_eq!(pair.stats13(0).dropped_datagrams, 1);
        let (data, full) = pair.recv_datagram13(1, 100).unwrap();
        assert_eq!(data.len(), 100);
        assert_eq!(full, 2000);
        assert_eq!(
            pair.send_datagram13(0, &vec![0u8; 100_000]),
            Err(SocketError13::MessageTooLarge)
        );
    }

    #[test]
    fn socket_lowat_readable_writable13() {
        let mut pair = SocketBuffer13::new13(1 << 16, 1 << 16);
        pair.set_lowat13(1, 1, 10);
        pair.send13(0, b"12345").unwrap();
        assert!(!pair.readable13(1));
        pair.send13(0, b"67890").unwrap();
        assert!(pair.readable13(1));
        pair.set_lowat13(0, 3000, 1);
        assert!(pair.writable13(0));
        pair.send13(0, &vec![0u8; 60_000]).unwrap();
        assert!(!pair.writable13(0));
    }

    #[test]
    fn socket_shutdown_write_eof_after_drain13() {
        let mut pair = SocketBuffer13::new13(1 << 16, 1 << 16);
        pair.send13(0, b"bye").unwrap();
        pair.shutdown13(0, Shutdown13::Write);
        assert_eq!(pair.send13(0, b"x"), Err(SocketError13::BrokenPipe));
        assert_eq!(pair.recv13(1, 16).unwrap(), b"bye");
        assert_eq!(pair.recv13(1, 16).unwrap(), Vec::<u8>::new());
        assert!(pair.readable13(1));
    }

    #[test]
    fn socket_close_with_unread_resets_peer13() {
        let mut pair = SocketBuffer13::new13(1 << 16, 1 << 16);
        pair.send13(0, b"unread").unwrap();
        pair.close13(1);
        assert_eq!(pair.send13(0, b"x"), Err(SocketError13::Reset));
        assert_eq!(pair.recv13(0, 4), Err(SocketError13::Reset));
        assert_eq!(pair.stats13(0).resets, 1);
    }

    #[test]
    fn socket_resize_never_below_queued13() {
        let mut pair = SocketBuffer13::new13(1 << 16, 1 << 16);
        pair.send13(0, &vec![0u8; 2048]).unwrap();
        let (snd, rcv) = pair.set_buffers13(0, 10, 10);
        assert_eq!(snd, 2080);
        assert_eq!(rcv, SOCKET_BUFFER_MIN_13);
        let (snd, _) = pair.set_buffers13(0, usize::MAX, 4096);
        assert_eq!(snd, SOCKET_BUFFER_MAX_13);
    }

    #[test]
    fn socket_shutdown_read_discards_and_breaks_pipe13() {
        let mut pair = SocketBuffer13::new13(1 << 16, 1 << 16);
        pair.send13(0, b"data").unwrap();
        pair.shutdown13(1, Shutdown13::Read);
        assert_eq!(pair.queued_payload13(0), 0);
        assert_eq!(pair.send13(0, b"x"), Err(SocketError13::BrokenPipe));
    }
}
