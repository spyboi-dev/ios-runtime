//! Native executor round 2 (Milestone 66).
//!
//! Second pass over signals, setjmp, exceptions, symbols, TLS,
//! and contexts: a masked signal dispatcher, a jump-buffer
//! stack, an exception journal, a name-indexed symbol table, a
//! per-thread TLS map, and a register diff between two guest
//! contexts.

use crate::context::{CallStack, GuestContext};
use crate::exceptions::ExceptionDispatcher;
use crate::setjmp::{self, JmpBuf};
use crate::signals::SignalTable;
use crate::{ExceptionKind, ExecutorError, GuestException, GuestState};
use std::collections::{HashMap, HashSet};

/// A signal mask: blocked signals stay pending instead of being
/// delivered to the guest.
#[derive(Debug, Default, Clone)]
pub struct SignalMask {
    blocked: HashSet<i32>,
}

impl SignalMask {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn block(&mut self, signum: i32) {
        self.blocked.insert(signum);
    }

    pub fn unblock(&mut self, signum: i32) {
        self.blocked.remove(&signum);
    }

    pub fn is_blocked(&self, signum: i32) -> bool {
        self.blocked.contains(&signum)
    }

    pub fn blocked_list(&self) -> Vec<i32> {
        let mut list: Vec<i32> = self.blocked.iter().copied().collect();
        list.sort_unstable();
        list
    }
}

/// Delivers signals through a `SignalTable`, holding blocked
/// ones in a pending queue until they are unblocked. No `Debug`:
/// `SignalTable` holds host closures.
#[derive(Default)]
pub struct SignalDispatcher {
    table: SignalTable,
    mask: SignalMask,
    pending: Vec<i32>,
    delivered_count: u64,
}

impl SignalDispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn table(&mut self) -> &mut SignalTable {
        &mut self.table
    }

    pub fn mask(&mut self) -> &mut SignalMask {
        &mut self.mask
    }

    /// Raise a signal: blocked signals queue, the rest go to the
    /// table immediately.
    pub fn raise(&mut self, signum: i32) {
        if self.mask.is_blocked(signum) {
            self.pending.push(signum);
        } else {
            self.table.raise(signum);
            self.delivered_count += 1;
        }
    }

    /// Unblock a signal and flush its queued raises into the
    /// table, in arrival order.
    pub fn unblock(&mut self, signum: i32) {
        self.mask.unblock(signum);
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i] == signum {
                self.pending.remove(i);
                self.table.raise(signum);
                self.delivered_count += 1;
            } else {
                i += 1;
            }
        }
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn pending_for(&self, signum: i32) -> usize {
        self.pending.iter().filter(|&&s| s == signum).count()
    }

    pub fn delivered_count(&self) -> u64 {
        self.delivered_count
    }
}

/// A stack of jump buffers: nested `setjmp` sites, unwound one
/// level at a time with `longjmp`.
#[derive(Debug, Default)]
pub struct JmpBufStack {
    stack: Vec<JmpBuf>,
}

impl JmpBufStack {
    pub fn new() -> Self {
        Self::default()
    }

    /// Capture the current state and push it.
    pub fn push(&mut self, state: &GuestState) {
        self.stack.push(setjmp::capture(state));
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// Pop the top buffer and restore it into `state` with
    /// `value` in x0. Returns the depth after the pop.
    pub fn longjmp(
        &mut self,
        state: &mut GuestState,
        value: u64,
    ) -> Result<usize, ExecutorError> {
        let buf = self
            .stack
            .pop()
            .ok_or_else(|| ExecutorError::InvalidState("longjmp with an empty jump stack".to_string()))?;
        setjmp::restore(state, &buf, value)?;
        Ok(self.stack.len())
    }

    /// The return address of the top buffer, if any.
    pub fn top_pc(&self) -> Option<u64> {
        self.stack.last().map(|b| b.pc)
    }
}

/// A journal of guest exceptions: what faulted, where, and in
/// what order, on top of the dispatcher's counts.
#[derive(Debug, Default)]
pub struct ExceptionJournal {
    entries: Vec<GuestException>,
}

impl ExceptionJournal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an exception and run it through the dispatcher.
    pub fn raise(
        &mut self,
        dispatcher: &mut ExceptionDispatcher,
        exc: GuestException,
    ) -> crate::exceptions::ExceptionDisposition {
        let disposition = dispatcher.raise(&exc);
        self.entries.push(exc);
        disposition
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }

    pub fn count_by_kind(&self, kind: ExceptionKind) -> usize {
        self.entries.iter().filter(|e| e.kind == kind).count()
    }

    /// PC of the most recent exception of this kind, if any.
    pub fn last_pc(&self, kind: ExceptionKind) -> Option<u64> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.kind == kind)
            .map(|e| e.pc)
    }

    pub fn entries(&self) -> &[GuestException] {
        &self.entries
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// A name-indexed symbol table: resolve a name to an address,
/// and an address to the nearest symbol at or below it.
#[derive(Debug, Default, Clone)]
pub struct SymbolIndex {
    by_name: HashMap<String, (u64, u64)>,
}

impl SymbolIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, name: &str, addr: u64, size: u64) {
        self.by_name.insert(name.to_string(), (addr, size));
    }

    pub fn resolve(&self, name: &str) -> Option<u64> {
        self.by_name.get(name).map(|(addr, _)| *addr)
    }

    pub fn size_of(&self, name: &str) -> Option<u64> {
        self.by_name.get(name).map(|(_, size)| *size)
    }

    /// The symbol with the largest address at or below `addr`.
    pub fn by_address(&self, addr: u64) -> Option<(&str, u64)> {
        self.by_name
            .iter()
            .filter(|(_, (a, _))| *a <= addr)
            .max_by_key(|(_, (a, _))| *a)
            .map(|(name, (a, _))| (name.as_str(), *a))
    }

    pub fn names_sorted(&self) -> Vec<String> {
        let mut names: Vec<String> = self.by_name.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

/// Thread-local values keyed by thread id and pthread key:
/// each thread sees only its own values for a key.
#[derive(Debug, Default)]
pub struct ThreadTls {
    threads: HashMap<u64, HashMap<u32, u64>>,
}

impl ThreadTls {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, thread_id: u64, key: u32, value: u64) {
        self.threads
            .entry(thread_id)
            .or_default()
            .insert(key, value);
    }

    pub fn get(&self, thread_id: u64, key: u32) -> Option<u64> {
        self.threads
            .get(&thread_id)
            .and_then(|keys| keys.get(&key).copied())
    }

    pub fn clear_thread(&mut self, thread_id: u64) {
        self.threads.remove(&thread_id);
    }

    pub fn thread_count(&self) -> usize {
        self.threads.len()
    }

    pub fn key_count(&self, thread_id: u64) -> usize {
        self.threads
            .get(&thread_id)
            .map(|keys| keys.len())
            .unwrap_or(0)
    }
}

/// The registers that differ between two guest contexts, as
/// ("x3", before, after) triples plus sp/pc/tpidrro_el0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterChange {
    pub name: String,
    pub before: u64,
    pub after: u64,
}

pub fn context_diff(before: &GuestContext, after: &GuestContext) -> Vec<RegisterChange> {
    let mut changes = Vec::new();
    for i in 0..31 {
        if before.regs[i] != after.regs[i] {
            changes.push(RegisterChange {
                name: format!("x{i}"),
                before: before.regs[i],
                after: after.regs[i],
            });
        }
    }
    if before.sp != after.sp {
        changes.push(RegisterChange {
            name: "sp".to_string(),
            before: before.sp,
            after: after.sp,
        });
    }
    if before.pc != after.pc {
        changes.push(RegisterChange {
            name: "pc".to_string(),
            before: before.pc,
            after: after.pc,
        });
    }
    if before.tpidrro_el0 != after.tpidrro_el0 {
        changes.push(RegisterChange {
            name: "tpidrro_el0".to_string(),
            before: before.tpidrro_el0,
            after: after.tpidrro_el0,
        });
    }
    changes
}

/// Unwind a call stack into its frame names, innermost last.
pub fn unwind_names(stack: &CallStack) -> Vec<String> {
    stack
        .frames()
        .iter()
        .map(|f| f.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::CallFrame;

    fn state_with(pc: u64, sp: u64, x0: u64) -> GuestState {
        let mut s = GuestState::default();
        s.pc = pc;
        s.sp = sp;
        s.set_x(0, x0);
        s.set_x(30, pc + 4);
        s
    }

    #[test]
    fn signal_mask_blocks_and_flushes_in_order() {
        let mut dispatcher = SignalDispatcher::new();
        dispatcher.mask().block(11);
        dispatcher.raise(11);
        dispatcher.raise(10);
        dispatcher.raise(11);
        assert_eq!(dispatcher.pending_count(), 2);
        assert_eq!(dispatcher.pending_for(11), 2);
        assert_eq!(dispatcher.delivered_count(), 1);
        assert_eq!(dispatcher.table().pending(10), 1);
        dispatcher.unblock(11);
        assert_eq!(dispatcher.pending_count(), 0);
        assert_eq!(dispatcher.delivered_count(), 3);
        assert_eq!(dispatcher.table().pending(11), 2);
        assert_eq!(dispatcher.mask().blocked_list(), Vec::<i32>::new());
    }

    #[test]
    fn jmpbuf_stack_unwinds_one_level_at_a_time() {
        let mut stack = JmpBufStack::new();
        let mut state = state_with(0x1000, 0x8000, 0);
        stack.push(&state);
        state.pc = 0x2000;
        state.sp = 0x7000;
        state.set_x(30, 0x2004);
        stack.push(&state);
        assert_eq!(stack.depth(), 2);
        assert_eq!(stack.top_pc(), Some(0x2004));
        let depth = stack.longjmp(&mut state, 42).unwrap();
        assert_eq!(depth, 1);
        assert_eq!(state.pc, 0x2004);
        assert_eq!(state.sp, 0x7000);
        assert_eq!(state.x(0), 42);
        let depth = stack.longjmp(&mut state, 1).unwrap();
        assert_eq!(depth, 0);
        assert_eq!(state.pc, 0x1004);
        assert!(stack.longjmp(&mut state, 1).is_err());
    }

    #[test]
    fn exception_journal_counts_by_kind() {
        let mut dispatcher = ExceptionDispatcher::new();
        let mut journal = ExceptionJournal::new();
        for i in 0..21 {
            journal.raise(
                &mut dispatcher,
                GuestException::new(ExceptionKind::SegmentationFault, 0x1000 + i, 11, "segv"),
            );
        }
        journal.raise(
            &mut dispatcher,
            GuestException::new(ExceptionKind::Trap, 0x5000, 5, "trap"),
        );
        assert_eq!(journal.count(), 22);
        assert_eq!(journal.count_by_kind(ExceptionKind::SegmentationFault), 21);
        assert_eq!(journal.count_by_kind(ExceptionKind::Trap), 1);
        assert_eq!(journal.last_pc(ExceptionKind::SegmentationFault), Some(0x1014));
        assert_eq!(dispatcher.raise_count(ExceptionKind::SegmentationFault), 21);
    }

    #[test]
    fn symbol_index_resolves_both_ways() {
        let mut index = SymbolIndex::new();
        index.add("main", 0x1000, 64);
        index.add("draw", 0x1040, 32);
        index.add("layout", 0x1080, 16);
        assert_eq!(index.resolve("draw"), Some(0x1040));
        assert_eq!(index.size_of("main"), Some(64));
        assert_eq!(index.resolve("missing"), None);
        assert_eq!(index.by_address(0x1048), Some(("draw", 0x1040)));
        assert_eq!(index.by_address(0x0fff), None);
        assert_eq!(index.names_sorted(), vec!["draw", "layout", "main"]);
        assert_eq!(index.len(), 3);
    }

    #[test]
    fn thread_tls_isolates_threads() {
        let mut tls = ThreadTls::new();
        tls.set(1, 0, 0x1000);
        tls.set(2, 0, 0x2000);
        tls.set(1, 1, 42);
        assert_eq!(tls.get(1, 0), Some(0x1000));
        assert_eq!(tls.get(2, 0), Some(0x2000));
        assert_eq!(tls.get(1, 1), Some(42));
        assert_eq!(tls.get(2, 1), None);
        assert_eq!(tls.thread_count(), 2);
        assert_eq!(tls.key_count(1), 2);
        tls.clear_thread(1);
        assert_eq!(tls.get(1, 0), None);
        assert_eq!(tls.thread_count(), 1);
    }

    #[test]
    fn context_diff_lists_changed_registers() {
        let before = GuestContext::capture(&state_with(0x1000, 0x8000, 1));
        let mut after_state = state_with(0x2000, 0x8000, 2);
        after_state.set_x(5, 99);
        let after = GuestContext::capture(&after_state);
        let diff = context_diff(&before, &after);
        let names: Vec<&str> = diff.iter().map(|c| c.name.as_str()).collect();
        // x30 moves with pc: state_with sets the link register to pc + 4.
        assert_eq!(names, vec!["x0", "x5", "x30", "pc"]);
        let x0 = diff.iter().find(|c| c.name == "x0").unwrap();
        assert_eq!((x0.before, x0.after), (1, 2));
        let same = context_diff(&before, &before);
        assert!(same.is_empty());
    }

    #[test]
    fn call_stack_unwinds_21_frames() {
        let mut stack = CallStack::new();
        for i in 0..21 {
            let ctx = GuestContext::capture(&state_with(0x1000 + i * 4, 0x8000, i));
            stack.push(CallFrame::new(ctx, &format!("frame{i}"))).unwrap();
        }
        assert_eq!(stack.depth(), 21);
        let names = unwind_names(&stack);
        assert_eq!(names.len(), 21);
        assert_eq!(names[0], "frame0");
        assert_eq!(names[20], "frame20");
        assert_eq!(stack.return_addresses().len(), 21);
    }
}
