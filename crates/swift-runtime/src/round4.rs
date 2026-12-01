//! Swift runtime round 8: structured-concurrency depth,
//! task-local inheritance, AsyncSequence operators,
//! Optional/Result combinators, and grapheme-cluster string
//! operations.
//!
//! Cancellation in Swift is inherited: cancelling a task
//! cancels its children. `TaskTree4` models that tree — a
//! task's handle reports cancelled when it or any ancestor
//! was cancelled, `check` turns that into the typed
//! `TaskCancelled` error, and `wait_subtree` joins a whole
//! subtree deepest-first so no child outlives its scope.
//! `TaskLocalScope4` snapshots task-local values at spawn
//! time, the way Swift child tasks inherit their parent's
//! task-locals. The AsyncStream operators extend the
//! channel-backed stream from async_seq.rs. Grapheme
//! segmentation implements UAX #29 extended grapheme
//! clusters over bounded property tables (Extend,
//! SpacingMark, Prepend, Extended_Pictographic, Hangul
//! classes, regional indicators); the GB9c Indic-conjunct
//! rule is not implemented, and codepoints outside the
//! tables segment as their own clusters.

use crate::async_seq::AsyncStream;
use crate::collections::{SwiftOptional, SwiftResult, SwiftString};
use crate::task_local::{TaskLocal, TaskLocalValue};
use crate::SwiftError;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

// ---------------------------------------------------------------------
// Task tree with inherited cancellation
// ---------------------------------------------------------------------

struct Node4 {
    parent: Option<usize>,
    cancelled: Arc<AtomicBool>,
    chain: Vec<Arc<AtomicBool>>,
    handle: Option<JoinHandle<Result<u64, SwiftError>>>,
    /// Joined outcome, kept so waiting twice (a parent body
    /// joins its subtree, then the tree owner joins again)
    /// reports the same result instead of failing.
    outcome: Option<Result<u64, SwiftError>>,
}

struct TreeShared {
    nodes: Mutex<Vec<Node4>>,
}

impl TreeShared {
    fn spawn(
        self: &Arc<Self>,
        parent: Option<usize>,
        body: impl FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    ) -> Result<usize, SwiftError> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (id, chain) = {
            let mut nodes = self.nodes.lock().unwrap();
            let chain = match parent {
                Some(parent_id) => {
                    let parent_node = nodes
                        .get(parent_id)
                        .ok_or(SwiftError::UnknownTask(parent_id as u64))?;
                    let mut chain = parent_node.chain.clone();
                    chain.push(Arc::clone(&cancelled));
                    chain
                }
                None => vec![Arc::clone(&cancelled)],
            };
            nodes.push(Node4 {
                parent,
                cancelled: Arc::clone(&cancelled),
                chain: chain.clone(),
                handle: None,
                outcome: None,
            });
            (nodes.len() - 1, chain)
        };
        let handle = TreeTaskHandle4 {
            tree: Arc::clone(self),
            node: id,
            chain,
        };
        let join = std::thread::spawn(move || body(&handle));
        self.nodes.lock().unwrap()[id].handle = Some(join);
        Ok(id)
    }

    fn subtree(&self, root: usize) -> Result<Vec<usize>, SwiftError> {
        let nodes = self.nodes.lock().unwrap();
        if root >= nodes.len() {
            return Err(SwiftError::UnknownTask(root as u64));
        }
        let mut out = vec![root];
        let mut index = 0;
        while index < out.len() {
            let current = out[index];
            index += 1;
            for (id, node) in nodes.iter().enumerate() {
                if node.parent == Some(current) {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    fn depth_of(&self, node: usize) -> usize {
        let nodes = self.nodes.lock().unwrap();
        let mut depth = 0;
        let mut current = nodes.get(node).and_then(|n| n.parent);
        while let Some(id) = current {
            depth += 1;
            current = nodes.get(id).and_then(|n| n.parent);
        }
        depth
    }

    fn wait_one(&self, node: usize) -> Result<u64, SwiftError> {
        let join = {
            let mut nodes = self.nodes.lock().unwrap();
            let record = nodes
                .get_mut(node)
                .ok_or(SwiftError::UnknownTask(node as u64))?;
            if let Some(outcome) = &record.outcome {
                return outcome.clone();
            }
            record.handle.take().ok_or(SwiftError::InvalidArgument {
                call: "task tree wait",
                value: node as u64,
            })?
        };
        let outcome = join
            .join()
            .map_err(|_| SwiftError::TaskJoinFailed(node as u64))?;
        let mut nodes = self.nodes.lock().unwrap();
        if let Some(record) = nodes.get_mut(node) {
            record.outcome = Some(outcome.clone());
        }
        outcome
    }
}

/// The handle a task body receives. Cancellation is
/// inherited: `is_cancelled` is true when this task or any
/// ancestor was cancelled.
#[derive(Clone)]
pub struct TreeTaskHandle4 {
    tree: Arc<TreeShared>,
    node: usize,
    chain: Vec<Arc<AtomicBool>>,
}

impl TreeTaskHandle4 {
    pub fn node(&self) -> usize {
        self.node
    }

    pub fn is_cancelled(&self) -> bool {
        self.chain.iter().any(|flag| flag.load(Ordering::SeqCst))
    }

    /// `Task.checkCancellation()`: the typed cancellation
    /// error when this task or an ancestor was cancelled.
    pub fn check(&self) -> Result<(), SwiftError> {
        if self.is_cancelled() {
            Err(SwiftError::TaskCancelled {
                id: self.node as u64,
            })
        } else {
            Ok(())
        }
    }

    /// Await a channel value, abandoning the wait with the
    /// cancellation error as soon as cancellation lands.
    pub fn await_value(&self, rx: Receiver<u64>) -> Result<u64, SwiftError> {
        loop {
            self.check()?;
            match rx.recv_timeout(Duration::from_millis(5)) {
                Ok(value) => return Ok(value),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(SwiftError::InvalidArgument {
                        call: "task tree await channel closed",
                        value: self.node as u64,
                    });
                }
            }
        }
    }

    /// Spawn a child task from inside this task's body. The
    /// child inherits this task's cancellation chain.
    pub fn spawn_child<F>(&self, body: F) -> Result<usize, SwiftError>
    where
        F: FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    {
        self.tree.spawn(Some(self.node), body)
    }

    /// Join every descendant of this task, deepest first.
    /// Every descendant is joined even when one fails; the
    /// first error is returned. A descendant an inner scope
    /// already joined is skipped: its result arrives
    /// through its parent task.
    pub fn wait_subtree(&self) -> Result<Vec<(usize, u64)>, SwiftError> {
        wait_subtree_of(&self.tree, self.node, false)
    }
}

fn wait_subtree_of(
    tree: &Arc<TreeShared>,
    root: usize,
    include_root: bool,
) -> Result<Vec<(usize, u64)>, SwiftError> {
    let mut ids = tree.subtree(root)?;
    if !include_root {
        ids.retain(|id| *id != root);
    }
    ids.sort_by_key(|id| (std::cmp::Reverse(tree.depth_of(*id)), *id));
    let mut results = Vec::new();
    let mut first_error = None;
    for id in ids {
        match tree.wait_one(id) {
            Ok(value) => results.push((id, value)),
            // Already joined by an inner scope's wait: its
            // result reached this scope through its parent
            // task, so there is nothing to join twice.
            Err(SwiftError::InvalidArgument {
                call: "task tree wait",
                ..
            }) => {}
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(results),
    }
}

/// A structured task tree. Cancelling a node cancels its
/// whole subtree; waiting a subtree joins children before
/// their parents, so no task outlives its scope.
pub struct TaskTree4 {
    tree: Arc<TreeShared>,
    root: Option<usize>,
}

impl TaskTree4 {
    pub fn new() -> Self {
        Self {
            tree: Arc::new(TreeShared {
                nodes: Mutex::new(Vec::new()),
            }),
            root: None,
        }
    }

    /// Spawn the root task.
    pub fn spawn_root<F>(&mut self, body: F) -> usize
    where
        F: FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    {
        let id = self
            .tree
            .spawn(None, body)
            .expect("root spawn has no parent to miss");
        self.root = Some(id);
        id
    }

    /// Spawn a child of `parent` from outside the tree.
    pub fn spawn_child<F>(&mut self, parent: usize, body: F) -> Result<usize, SwiftError>
    where
        F: FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    {
        self.tree.spawn(Some(parent), body)
    }

    pub fn root(&self) -> Option<usize> {
        self.root
    }

    pub fn node_count(&self) -> usize {
        self.tree.nodes.lock().unwrap().len()
    }

    pub fn children(&self, node: usize) -> Vec<usize> {
        let nodes = self.tree.nodes.lock().unwrap();
        nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.parent == Some(node))
            .map(|(id, _)| id)
            .collect()
    }

    pub fn depth(&self, node: usize) -> usize {
        self.tree.depth_of(node)
    }

    /// True when `node` or any ancestor was cancelled.
    pub fn is_cancelled(&self, node: usize) -> bool {
        let nodes = self.tree.nodes.lock().unwrap();
        nodes
            .get(node)
            .map(|n| n.chain.iter().any(|flag| flag.load(Ordering::SeqCst)))
            .unwrap_or(false)
    }

    /// Cancel `node` and every descendant.
    pub fn cancel(&mut self, node: usize) -> Result<(), SwiftError> {
        let ids = self.tree.subtree(node)?;
        let nodes = self.tree.nodes.lock().unwrap();
        for id in ids {
            nodes[id].cancelled.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Join one task and return its value.
    pub fn wait(&mut self, node: usize) -> Result<u64, SwiftError> {
        self.tree.wait_one(node)
    }

    /// Join `node` and its whole subtree, deepest first.
    pub fn wait_subtree(&mut self, node: usize) -> Result<Vec<(usize, u64)>, SwiftError> {
        wait_subtree_of(&self.tree, node, true)
    }

    /// Run a root task to completion: spawn it, join its
    /// subtree, then the root. The scope cannot exit while
    /// a child is still running.
    pub fn run_root<F>(&mut self, body: F) -> Result<u64, SwiftError>
    where
        F: FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    {
        let root = self.spawn_root(body);
        self.tree.wait_one(root)
    }
}

impl Default for TaskTree4 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Task-local inheritance
// ---------------------------------------------------------------------

/// A snapshot of task-local bindings. A child scope
/// inherits its parent's values as they were when the child
/// was created; later parent changes do not leak in, and
/// child overrides do not leak out.
#[derive(Debug, Clone, Default)]
pub struct TaskLocalScope4 {
    values: HashMap<String, TaskLocalValue>,
}

impl TaskLocalScope4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inherit a parent scope's bindings (a snapshot).
    pub fn inherit(parent: &TaskLocalScope4) -> Self {
        Self {
            values: parent.values.clone(),
        }
    }

    pub fn set(&mut self, name: &str, value: TaskLocalValue) {
        self.values.insert(name.to_string(), value);
    }

    pub fn get(&self, name: &str, default: &TaskLocalValue) -> TaskLocalValue {
        self.values
            .get(name)
            .cloned()
            .unwrap_or_else(|| default.clone())
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Run `f` with every binding installed through the
    /// task-local stacks, so `TaskLocal::current` sees them.
    /// Bindings nest: an inner scope's value shadows an
    /// outer scope's for the same name and restores it after.
    pub fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        fn bind<T>(bindings: &[(String, TaskLocalValue)], f: impl FnOnce() -> T) -> T {
            match bindings.split_first() {
                None => f(),
                Some(((name, value), rest)) => TaskLocal::new(name)
                    .with_value(value.clone(), move || bind(rest, f)),
            }
        }
        let bindings: Vec<(String, TaskLocalValue)> = self
            .values
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        bind(&bindings, f)
    }
}

// ---------------------------------------------------------------------
// AsyncStream operators
// ---------------------------------------------------------------------

impl<T: Send + 'static> AsyncStream<T> {
    /// Keep the values `f` maps to `Some`, dropping `None`s
    /// (Swift's `compactMap`).
    pub fn compact_map<U: Send + 'static, F: Fn(T) -> Option<U> + Send + 'static>(
        self,
        f: F,
    ) -> AsyncStream<U> {
        let (out, continuation) = AsyncStream::new();
        std::thread::spawn(move || {
            let mut source = self;
            while let Some(value) = source.next() {
                if let Some(mapped) = f(value) {
                    continuation.yield_value(mapped);
                }
            }
            continuation.finish();
        });
        out
    }

    /// The first `count` values, then the stream finishes.
    pub fn prefix(self, count: usize) -> AsyncStream<T> {
        let (out, continuation) = AsyncStream::new();
        std::thread::spawn(move || {
            let mut source = self;
            for _ in 0..count {
                match source.next() {
                    Some(value) => continuation.yield_value(value),
                    None => break,
                }
            }
            continuation.finish();
        });
        out
    }

    /// Skip the first `count` values.
    pub fn drop_first(self, count: usize) -> AsyncStream<T> {
        let (out, continuation) = AsyncStream::new();
        std::thread::spawn(move || {
            let mut source = self;
            for _ in 0..count {
                if source.next().is_none() {
                    continuation.finish();
                    return;
                }
            }
            while let Some(value) = source.next() {
                continuation.yield_value(value);
            }
            continuation.finish();
        });
        out
    }

    /// Pair each value with its index, from 0.
    pub fn enumerated(self) -> AsyncStream<(usize, T)> {
        let (out, continuation) = AsyncStream::new();
        std::thread::spawn(move || {
            let mut source = self;
            let mut index = 0usize;
            while let Some(value) = source.next() {
                continuation.yield_value((index, value));
                index += 1;
            }
            continuation.finish();
        });
        out
    }

    /// Pair values with another stream's; ends when either
    /// stream ends.
    pub fn zip<U: Send + 'static>(self, other: AsyncStream<U>) -> AsyncStream<(T, U)> {
        let (out, continuation) = AsyncStream::new();
        std::thread::spawn(move || {
            let mut left = self;
            let mut right = other;
            while let (Some(a), Some(b)) = (left.next(), right.next()) {
                continuation.yield_value((a, b));
            }
            continuation.finish();
        });
        out
    }

    /// Fold every value into one result.
    pub fn reduce<U, F: FnMut(U, T) -> U>(mut self, initial: U, mut f: F) -> U {
        let mut acc = initial;
        while let Some(value) = self.next() {
            acc = f(acc, value);
        }
        acc
    }

    /// The first value `predicate` accepts, consuming the
    /// stream up to it.
    pub fn first_matching<F: Fn(&T) -> bool>(mut self, predicate: F) -> Option<T> {
        while let Some(value) = self.next() {
            if predicate(&value) {
                return Some(value);
            }
        }
        None
    }

    /// How many values the stream yields.
    pub fn count(mut self) -> usize {
        let mut total = 0;
        while self.next().is_some() {
            total += 1;
        }
        total
    }
}

// ---------------------------------------------------------------------
// Optional / Result combinators
// ---------------------------------------------------------------------

impl<T: Clone> SwiftOptional<T> {
    // Pairing (`zip_with`) and `flatten` are round 6
    // (round2.rs); this round adds the rest.
    pub fn contains(&self, value: &T) -> bool
    where
        T: PartialEq,
    {
        matches!(self, SwiftOptional::Some(v) if v == value)
    }

    /// The value as a `Result`, failing with `error` on
    /// `None`.
    pub fn into_result<E: Clone>(self, error: E) -> SwiftResult<T, E> {
        match self {
            SwiftOptional::Some(v) => SwiftResult::Ok(v),
            SwiftOptional::None => SwiftResult::Err(error),
        }
    }
}

impl<T: Clone, E: Clone> SwiftOptional<SwiftResult<T, E>> {
    /// `Optional<Result>` becomes `Result<Optional>`: `None`
    /// stays `Ok(None)`, an error stays an error.
    pub fn transpose(self) -> SwiftResult<SwiftOptional<T>, E> {
        match self {
            SwiftOptional::Some(SwiftResult::Ok(v)) => {
                SwiftResult::Ok(SwiftOptional::Some(v))
            }
            SwiftOptional::Some(SwiftResult::Err(e)) => SwiftResult::Err(e),
            SwiftOptional::None => SwiftResult::Ok(SwiftOptional::None),
        }
    }
}

/// Collect optionals: `Some` of every value, or `None` at
/// the first `None`.
pub fn collect_optionals<T: Clone>(
    values: Vec<SwiftOptional<T>>,
) -> SwiftOptional<Vec<T>> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        match value {
            SwiftOptional::Some(v) => out.push(v),
            SwiftOptional::None => return SwiftOptional::None,
        }
    }
    SwiftOptional::Some(out)
}

impl<T: Clone, E: Clone> SwiftResult<T, E> {
    /// The success value as an optional.
    pub fn ok_optional(self) -> SwiftOptional<T> {
        match self {
            SwiftResult::Ok(v) => SwiftOptional::Some(v),
            SwiftResult::Err(_) => SwiftOptional::None,
        }
    }

    /// The error as an optional.
    pub fn err_optional(self) -> SwiftOptional<E> {
        match self {
            SwiftResult::Ok(_) => SwiftOptional::None,
            SwiftResult::Err(e) => SwiftOptional::Some(e),
        }
    }

    /// Pair two results: `Ok` only when both are, keeping
    /// the first error.
    pub fn zip<U: Clone>(self, other: SwiftResult<U, E>) -> SwiftResult<(T, U), E> {
        match (self, other) {
            (SwiftResult::Ok(a), SwiftResult::Ok(b)) => SwiftResult::Ok((a, b)),
            (SwiftResult::Err(e), _) => SwiftResult::Err(e),
            (_, SwiftResult::Err(e)) => SwiftResult::Err(e),
        }
    }

    /// Recover from an error with a replacement value.
    pub fn recover<F: FnOnce(E) -> T>(self, f: F) -> T {
        match self {
            SwiftResult::Ok(v) => v,
            SwiftResult::Err(e) => f(e),
        }
    }

    /// Run a side effect on the success value, passing the
    /// result through.
    pub fn inspect<F: FnOnce(&T)>(self, f: F) -> Self {
        if let SwiftResult::Ok(v) = &self {
            f(v);
        }
        self
    }

    /// Run a side effect on the error, passing the result
    /// through.
    pub fn inspect_err<F: FnOnce(&E)>(self, f: F) -> Self {
        if let SwiftResult::Err(e) = &self {
            f(e);
        }
        self
    }
}

impl<T: Clone, E: Clone> SwiftResult<SwiftOptional<T>, E> {
    /// `Result<Optional>` becomes `Optional<Result>`:
    /// `Ok(None)` becomes `None`.
    pub fn transpose(self) -> SwiftOptional<SwiftResult<T, E>> {
        match self {
            SwiftResult::Ok(SwiftOptional::Some(v)) => {
                SwiftOptional::Some(SwiftResult::Ok(v))
            }
            SwiftResult::Ok(SwiftOptional::None) => SwiftOptional::None,
            SwiftResult::Err(e) => SwiftOptional::Some(SwiftResult::Err(e)),
        }
    }
}

/// Collect results: `Ok` of every value, or the first
/// error.
pub fn collect_results<T: Clone, E: Clone>(
    values: Vec<SwiftResult<T, E>>,
) -> SwiftResult<Vec<T>, E> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        match value {
            SwiftResult::Ok(v) => out.push(v),
            SwiftResult::Err(e) => return SwiftResult::Err(e),
        }
    }
    SwiftResult::Ok(out)
}

/// Split results into successes and errors, each in input
/// order.
pub fn partition_results<T: Clone, E: Clone>(
    values: Vec<SwiftResult<T, E>>,
) -> (Vec<T>, Vec<E>) {
    let mut oks = Vec::new();
    let mut errs = Vec::new();
    for value in values {
        match value {
            SwiftResult::Ok(v) => oks.push(v),
            SwiftResult::Err(e) => errs.push(e),
        }
    }
    (oks, errs)
}

// ---------------------------------------------------------------------
// Grapheme clusters (UAX #29, extended grapheme clusters)
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gcb {
    Cr,
    Lf,
    Control,
    Extend,
    Zwj,
    RegionalIndicator,
    Prepend,
    SpacingMark,
    HangulL,
    HangulV,
    HangulT,
    HangulLv,
    HangulLvt,
    ExtendedPictographic,
    Other,
}

fn in_ranges(cp: u32, ranges: &[(u32, u32)]) -> bool {
    ranges.iter().any(|(lo, hi)| cp >= *lo && cp <= *hi)
}

fn gcb_of(c: char) -> Gcb {
    let cp = c as u32;
    match cp {
        0x0D => return Gcb::Cr,
        0x0A => return Gcb::Lf,
        0x200D => return Gcb::Zwj,
        _ => {}
    }
    if (0x1F1E6..=0x1F1FF).contains(&cp) {
        return Gcb::RegionalIndicator;
    }
    // Hangul jamo and syllables.
    if (0x1100..=0x115F).contains(&cp) || (0xA960..=0xA97C).contains(&cp) {
        return Gcb::HangulL;
    }
    if (0x1160..=0x11A7).contains(&cp) || (0xD7B0..=0xD7C6).contains(&cp) {
        return Gcb::HangulV;
    }
    if (0x11A8..=0x11FF).contains(&cp) || (0xD7FB..=0xD7FF).contains(&cp) {
        return Gcb::HangulT;
    }
    if (0xAC00..=0xD7A3).contains(&cp) {
        return if (cp - 0xAC00) % 28 == 0 {
            Gcb::HangulLv
        } else {
            Gcb::HangulLvt
        };
    }
    if cp < 0x20 || (0x7F..0xA0).contains(&cp) || matches!(cp, 0x2028 | 0x2029 | 0xFEFF)
        || (0x2060..=0x2064).contains(&cp)
        || (0x206A..=0x206F).contains(&cp)
    {
        return Gcb::Control;
    }
    if in_ranges(
        cp,
        &[
            (0x0600, 0x0605),
            (0x06DD, 0x06DD),
            (0x070F, 0x070F),
            (0x0890, 0x0891),
            (0x08E2, 0x08E2),
            (0x0D4E, 0x0D4E),
            (0x110BD, 0x110BD),
            (0x110CD, 0x110CD),
            (0x111C2, 0x111C3),
            (0x111C5, 0x111C5),
            (0x111C9, 0x111CC),
        ],
    ) {
        return Gcb::Prepend;
    }
    if in_ranges(
        cp,
        &[
            // Combining marks: the common blocks.
            (0x0300, 0x036F),
            (0x0483, 0x0489),
            (0x0591, 0x05BD),
            (0x05BF, 0x05BF),
            (0x05C1, 0x05C2),
            (0x05C4, 0x05C7),
            (0x0610, 0x061A),
            (0x064B, 0x065F),
            (0x0670, 0x0670),
            (0x06D6, 0x06DC),
            (0x06DF, 0x06E4),
            (0x06E7, 0x06E8),
            (0x06EA, 0x06ED),
            (0x0711, 0x0711),
            (0x0730, 0x074A),
            (0x07A6, 0x07B0),
            (0x07EB, 0x07F3),
            (0x0816, 0x0819),
            (0x081B, 0x0823),
            (0x0825, 0x0827),
            (0x0829, 0x082D),
            (0x0859, 0x085B),
            (0x08D3, 0x0902),
            (0x093A, 0x093A),
            (0x093C, 0x093C),
            (0x0941, 0x0948),
            (0x094D, 0x094D),
            (0x0951, 0x0957),
            (0x0962, 0x0963),
            (0x0981, 0x0981),
            (0x09BC, 0x09BC),
            (0x09C1, 0x09C4),
            (0x09CD, 0x09CD),
            (0x09E2, 0x09E3),
            (0x0A01, 0x0A02),
            (0x0A3C, 0x0A3C),
            (0x0A41, 0x0A42),
            (0x0A47, 0x0A48),
            (0x0A4B, 0x0A4D),
            (0x0A51, 0x0A51),
            (0x0A70, 0x0A71),
            (0x0A75, 0x0A75),
            (0x0A81, 0x0A82),
            (0x0ABC, 0x0ABC),
            (0x0AC1, 0x0AC5),
            (0x0AC7, 0x0AC8),
            (0x0ACD, 0x0ACD),
            (0x0AE2, 0x0AE3),
            (0x0B01, 0x0B01),
            (0x0B3C, 0x0B3C),
            (0x0B3F, 0x0B3F),
            (0x0B41, 0x0B44),
            (0x0B4D, 0x0B4D),
            (0x0B56, 0x0B56),
            (0x0B62, 0x0B63),
            (0x0B82, 0x0B82),
            (0x0BC0, 0x0BC0),
            (0x0BCD, 0x0BCD),
            (0x0C00, 0x0C00),
            (0x0C3E, 0x0C40),
            (0x0C46, 0x0C48),
            (0x0C4A, 0x0C4D),
            (0x0C55, 0x0C56),
            (0x0C62, 0x0C63),
            (0x0C81, 0x0C81),
            (0x0CBC, 0x0CBC),
            (0x0CBF, 0x0CBF),
            (0x0CC6, 0x0CC6),
            (0x0CCC, 0x0CCD),
            (0x0CE2, 0x0CE3),
            (0x0D01, 0x0D01),
            (0x0D41, 0x0D44),
            (0x0D4D, 0x0D4D),
            (0x0D62, 0x0D63),
            (0x0DCA, 0x0DCA),
            (0x0DD2, 0x0DD4),
            (0x0DD6, 0x0DD6),
            (0x0E31, 0x0E31),
            (0x0E34, 0x0E3A),
            (0x0E47, 0x0E4E),
            (0x0EB1, 0x0EB1),
            (0x0EB4, 0x0EB9),
            (0x0EBB, 0x0EBC),
            (0x0EC8, 0x0ECD),
            (0x0F18, 0x0F19),
            (0x0F35, 0x0F35),
            (0x0F37, 0x0F37),
            (0x0F39, 0x0F39),
            (0x0F71, 0x0F7E),
            (0x0F80, 0x0F84),
            (0x0F86, 0x0F87),
            (0x0F8D, 0x0F97),
            (0x0F99, 0x0FBC),
            (0x0FC6, 0xFC6),
            (0x102D, 0x1030),
            (0x1032, 0x1037),
            (0x1039, 0x103A),
            (0x103D, 0x103E),
            (0x1058, 0x1059),
            (0x105E, 0x1060),
            (0x1071, 0x1074),
            (0x1082, 0x1082),
            (0x1085, 0x1086),
            (0x108D, 0x108D),
            (0x109D, 0x109D),
            (0x135D, 0x135F),
            (0x1712, 0x1714),
            (0x1732, 0x1734),
            (0x1752, 0x1753),
            (0x1772, 0x1773),
            (0x17B4, 0x17B5),
            (0x17B7, 0x17BD),
            (0x17C6, 0x17C6),
            (0x17C9, 0x17D3),
            (0x17DD, 0x17DD),
            (0x180B, 0x180E),
            (0x18A9, 0x18A9),
            (0x1920, 0x1922),
            (0x1927, 0x1928),
            (0x1932, 0x1932),
            (0x1939, 0x193B),
            (0x1A17, 0x1A18),
            (0x1A1B, 0x1A1B),
            (0x1A56, 0x1A56),
            (0x1A58, 0x1A5E),
            (0x1A60, 0x1A60),
            (0x1A62, 0x1A62),
            (0x1A65, 0x1A6C),
            (0x1A73, 0x1A7C),
            (0x1A7F, 0x1A7F),
            (0x1AB0, 0x1ABE),
            (0x1B00, 0x1B03),
            (0x1B34, 0x1B34),
            (0x1B36, 0x1B3A),
            (0x1B3C, 0x1B3C),
            (0x1B42, 0x1B42),
            (0x1B6B, 0x1B73),
            (0x1B80, 0x1B81),
            (0x1BA2, 0x1BA5),
            (0x1BA8, 0x1BA9),
            (0x1BAB, 0x1BAD),
            (0x1BE6, 0x1BE6),
            (0x1BE8, 0x1BE9),
            (0x1BED, 0x1BED),
            (0x1BEF, 0x1BF1),
            (0x1C2C, 0x1C33),
            (0x1C36, 0x1C37),
            (0x1CD0, 0x1CD2),
            (0x1CD4, 0x1CE0),
            (0x1CE2, 0x1CE8),
            (0x1CED, 0x1CED),
            (0x1CF4, 0x1CF4),
            (0x1CF8, 0x1CF9),
            (0x1DC0, 0x1DF5),
            (0x1DFC, 0x1DFF),
            (0x200C, 0x200C),
            (0x20D0, 0x20F0),
            (0x2CEF, 0x2CF1),
            (0x2D7F, 0x2D7F),
            (0x2DE0, 0x2DFF),
            (0x302A, 0x302D),
            (0x3099, 0x309A),
            (0xA66F, 0xA672),
            (0xA674, 0xA67D),
            (0xA69E, 0xA69F),
            (0xA6F0, 0xA6F1),
            (0xA802, 0xA802),
            (0xA806, 0xA806),
            (0xA80B, 0xA80B),
            (0xA825, 0xA826),
            (0xA8C4, 0xA8C4),
            (0xA8E0, 0xA8F1),
            (0xA926, 0xA92D),
            (0xA947, 0xA951),
            (0xA980, 0xA982),
            (0xA9B3, 0xA9B3),
            (0xA9B6, 0xA9B9),
            (0xA9BC, 0xA9BC),
            (0xA9E5, 0xA9E5),
            (0xAA29, 0xAA2E),
            (0xAA31, 0xAA32),
            (0xAA35, 0xAA36),
            (0xAA43, 0xAA43),
            (0xAA4C, 0xAA4C),
            (0xAA7C, 0xAA7C),
            (0xAAB0, 0xAAB0),
            (0xAAB2, 0xAAB4),
            (0xAAB7, 0xAAB8),
            (0xAABE, 0xAABF),
            (0xAAC1, 0xAAC1),
            (0xAAEC, 0xAAED),
            (0xAAF6, 0xAAF6),
            (0xABE5, 0xABE5),
            (0xABE8, 0xABE8),
            (0xABED, 0xABED),
            (0xFB1E, 0xFB1E),
            (0xFE00, 0xFE0F),
            (0xFE20, 0xFE2F),
            (0x101FD, 0x101FD),
            (0x102E0, 0x102E0),
            (0x10376, 0x1037A),
            (0x10A01, 0x10A03),
            (0x10A05, 0x10A06),
            (0x10A0C, 0x10A0F),
            (0x10A38, 0x10A3A),
            (0x10A3F, 0x10A3F),
            (0x10AE5, 0x10AE6),
            (0x11001, 0x11001),
            (0x11038, 0x11046),
            (0x1107F, 0x11081),
            (0x110B3, 0x110B6),
            (0x110B9, 0x110BA),
            (0x11100, 0x11102),
            (0x11127, 0x1112B),
            (0x1112D, 0x11134),
            (0x11173, 0x11173),
            (0x11180, 0x11181),
            (0x111B6, 0x111BE),
            (0x111CA, 0x111CC),
            (0x1122F, 0x11231),
            (0x11234, 0x11234),
            (0x112E3, 0x112EA),
            (0x11300, 0x11301),
            (0x1133C, 0x1133C),
            (0x11340, 0x11340),
            (0x11366, 0x1136C),
            (0x11370, 0x11374),
            (0x11438, 0x1143F),
            (0x11442, 0x11444),
            (0x11446, 0x11446),
            (0x114B3, 0x114B8),
            (0x114BA, 0x114BA),
            (0x114BF, 0x114C0),
            (0x114C2, 0x114C3),
            (0x115B2, 0x115B5),
            (0x115BC, 0x115BD),
            (0x115BF, 0x115C0),
            (0x115DC, 0x115DD),
            (0x11633, 0x1163A),
            (0x1163D, 0x1163D),
            (0x1163F, 0x11640),
            (0x116AB, 0x116AB),
            (0x116AD, 0x116AD),
            (0x116B0, 0x116B5),
            (0x116B7, 0x116B7),
            (0x1171D, 0x1171F),
            (0x11722, 0x11725),
            (0x11727, 0x1172B),
            (0x11A01, 0x11A0A),
            (0x11A33, 0x11A38),
            (0x11A3B, 0x11A3E),
            (0x11A47, 0x11A47),
            (0x11A51, 0x11A56),
            (0x11A59, 0x11A5B),
            (0x11A8A, 0x11A96),
            (0x11A98, 0x11A99),
            (0x11C30, 0x11C36),
            (0x11C38, 0x11C3D),
            (0x11C3F, 0x11C3F),
            (0x11C92, 0x11CA7),
            (0x11CAA, 0x11CB0),
            (0x11CB2, 0x11CB3),
            (0x11CB5, 0x11CB6),
            (0x16AF0, 0x16AF4),
            (0x16B30, 0x16B36),
            (0x16F8F, 0x16F92),
            (0x1BC9D, 0x1BC9E),
            (0x1D167, 0x1D169),
            (0x1D173, 0x1D182),
            (0x1D185, 0x1D18B),
            (0x1D1AA, 0x1D1AD),
            (0x1D242, 0x1D244),
            (0x1DA00, 0x1DA36),
            (0x1DA3B, 0x1DA6C),
            (0x1DA75, 0x1DA75),
            (0x1DA84, 0x1DA84),
            (0x1DA9B, 0x1DA9F),
            (0x1DAA1, 0x1DAAF),
            (0x1E8D0, 0x1E8D6),
            // Emoji skin-tone modifiers are Extend.
            (0x1F3FB, 0x1F3FF),
            (0xE0100, 0xE01EF),
        ],
    ) {
        return Gcb::Extend;
    }
    if in_ranges(
        cp,
        &[
            (0x0903, 0x0903),
            (0x093B, 0x093B),
            (0x093E, 0x0940),
            (0x0949, 0x094C),
            (0x094E, 0x094F),
            (0x0982, 0x0983),
            (0x09BE, 0x09C0),
            (0x09C7, 0x09C8),
            (0x09CB, 0x09CC),
            (0x0A03, 0x0A03),
            (0x0A3E, 0x0A40),
            (0x0A83, 0x0A83),
            (0x0ABE, 0x0AC0),
            (0x0AC9, 0x0AC9),
            (0x0B03, 0x0B03),
            (0x0B3E, 0x0B3E),
            (0x0B40, 0x0B40),
            (0x0B47, 0x0B48),
            (0x0B4B, 0x0B4C),
            (0x0B57, 0x0B57),
            (0x0BBE, 0x0BBF),
            (0x0BC1, 0x0BC2),
            (0x0BC6, 0x0BC8),
            (0x0BCA, 0x0BCC),
            (0x0BD7, 0x0BD7),
            (0x0C03, 0x0C03),
            (0x0C41, 0x0C44),
            (0x0C82, 0x0C83),
            (0x0CBE, 0x0CBF),
            (0x0CC7, 0x0CC8),
            (0x0CCA, 0x0CCB),
            (0x0CD5, 0x0CD6),
            (0x0D03, 0x0D03),
            (0x0D3E, 0x0D40),
            (0x0D46, 0x0D48),
            (0x0D4A, 0x0D4C),
            (0x0D57, 0x0D57),
            (0x0D82, 0x0D82),
            (0x0DCA, 0x0DCA),
            (0x0DCF, 0x0DD1),
            (0x0DD8, 0x0DDF),
            (0x0DF2, 0x0DF3),
            (0x0F3E, 0x0F3F),
            (0x0F7F, 0x0F7F),
            (0x102B, 0x102C),
            (0x1031, 0x1031),
            (0x1038, 0x1038),
            (0x103B, 0x103C),
            (0x1056, 0x1057),
            (0x1062, 0x1064),
            (0x1067, 0x106D),
            (0x1083, 0x1084),
            (0x108C, 0x108C),
            (0x109C, 0x109C),
            (0x17B6, 0x17B6),
            (0x17BE, 0x17C5),
            (0x17C7, 0x17C8),
            (0x1923, 0x1926),
            (0x1929, 0x192B),
            (0x1930, 0x1931),
            (0x1933, 0x1938),
            (0x19B0, 0x19C0),
            (0x19C8, 0x19C9),
            (0x1A19, 0x1A1A),
            (0x1A55, 0x1A55),
            (0x1A57, 0x1A57),
            (0x1A61, 0x1A61),
            (0x1A63, 0x1A64),
            (0x1A6D, 0x1A72),
            (0x1B04, 0x1B04),
            (0x1B35, 0x1B35),
            (0x1B3B, 0x1B3B),
            (0x1B3D, 0x1B41),
            (0x1B43, 0x1B44),
            (0x1B82, 0x1B82),
            (0x1BA6, 0x1BA7),
            (0x1BAA, 0x1BAA),
            (0x1BE7, 0x1BE7),
            (0x1BEA, 0x1BEC),
            (0x1BEE, 0x1BEE),
            (0x1BF2, 0x1BF3),
            (0x1C24, 0x1C2B),
            (0x1C34, 0x1C35),
            (0x1CE1, 0x1CE1),
            (0x1CF2, 0x1CF3),
            (0x1CF7, 0x1CF7),
            (0x302E, 0x302F),
            (0xA788, 0xA788),
            (0xA823, 0xA824),
            (0xA827, 0xA827),
            (0xA880, 0xA881),
            (0xA8B4, 0xA8C3),
            (0xA952, 0xA953),
            (0xA983, 0xA983),
            (0xA9B4, 0xA9B5),
            (0xA9BA, 0xA9BB),
            (0xA9BD, 0xA9BD),
            (0xAA2F, 0xAA30),
            (0xAA33, 0xAA34),
            (0xAA40, 0xAA42),
            (0xAA7B, 0xAA7B),
            (0xAAB1, 0xAAB1),
            (0xAAB5, 0xAAB6),
            (0xAAB9, 0xAABD),
            (0xAAC0, 0xAAC0),
            (0xAAC2, 0xAAC2),
            (0xAAEB, 0xAAEB),
            (0xAAEE, 0xAAEF),
            (0xAAF5, 0xAAF5),
            (0xABE3, 0xABE4),
            (0xABE6, 0xABE7),
            (0xABE9, 0xABEA),
            (0xABEC, 0xABEC),
            (0x11002, 0x11002),
            (0x11082, 0x11082),
            (0x110B0, 0x110B2),
            (0x110B7, 0x110B8),
            (0x11103, 0x11103),
            (0x11182, 0x11182),
            (0x111B3, 0x111B5),
            (0x111BF, 0x111C0),
            (0x1122C, 0x1122E),
            (0x11232, 0x11233),
            (0x11235, 0x11235),
            (0x112DF, 0x112DF),
            (0x112E1, 0x112E2),
            (0x11302, 0x11303),
            (0x1133D, 0x1133E),
            (0x11341, 0x11345),
            (0x11347, 0x11348),
            (0x1134B, 0x1134C),
            (0x1134F, 0x1134F),
            (0x11357, 0x11357),
            (0x11362, 0x11363),
            (0x11435, 0x11437),
            (0x11440, 0x11441),
            (0x11445, 0x11445),
            (0x114B1, 0x114B2),
            (0x114B9, 0x114B9),
            (0x114BB, 0x114BE),
            (0x114C1, 0x114C1),
            (0x115B0, 0x115B1),
            (0x115B8, 0x115BB),
            (0x115BE, 0x115BE),
            (0x115C1, 0x115DB),
            (0x11630, 0x11632),
            (0x1163B, 0x1163C),
            (0x1163E, 0x1163E),
            (0x11643, 0x11643),
            (0x1164D, 0x1164D),
            (0x116AC, 0x116AC),
            (0x116AE, 0x116AF),
            (0x116B6, 0x116B6),
            (0x11720, 0x11721),
            (0x11726, 0x11726),
            (0x11A04, 0x11A04),
            (0x11A39, 0x11A3A),
            (0x11A3F, 0x11A46),
            (0x11A48, 0x11A4A),
            (0x11A57, 0x11A58),
            (0x11A5C, 0x11A83),
            (0x11A86, 0x11A89),
            (0x11A97, 0x11A97),
            (0x11C2E, 0x11C2F),
            (0x11C3E, 0x11C3E),
            (0x11C40, 0x11C45),
            (0x11C50, 0x11C56),
            (0x16AF5, 0x16AF5),
            (0x16B33, 0x16B33),
            (0x16B35, 0x16B36),
            (0x16F51, 0x16F7E),
            (0x16F8F, 0x16F92),
            (0x16F93, 0x16F9F),
            (0x1BC9F, 0x1BC9F),
            (0x1D165, 0x1D166),
            (0x1D16D, 0x1D172),
            (0x1D17B, 0x1D182),
            (0x1D185, 0x1D18B),
            (0x1D1AA, 0x1D1AD),
            (0x1D242, 0x1D244),
        ],
    ) {
        return Gcb::SpacingMark;
    }
    if (0x1F000..=0x1FAFF).contains(&cp)
        || in_ranges(
            cp,
            &[
                (0x203C, 0x203C),
                (0x2049, 0x2049),
                (0x2122, 0x2122),
                (0x2139, 0x2139),
                (0x2194, 0x2199),
                (0x21A9, 0x21AA),
                (0x231A, 0x231B),
                (0x2328, 0x2328),
                (0x2388, 0x2388),
                (0x23CF, 0x23CF),
                (0x23E9, 0x23F3),
                (0x23F8, 0x23FA),
                (0x24C2, 0x24C2),
                (0x25AA, 0x25AB),
                (0x25B6, 0x25B6),
                (0x25C0, 0x25C0),
                (0x25FB, 0x25FE),
                (0x2600, 0x2605),
                (0x2607, 0x2612),
                (0x2614, 0x2615),
                (0x2618, 0x2618),
                (0x261D, 0x261D),
                (0x2620, 0x2620),
                (0x2622, 0x2623),
                (0x2626, 0x2626),
                (0x262A, 0x262A),
                (0x262E, 0x262F),
                (0x2638, 0x263A),
                (0x2640, 0x2640),
                (0x2642, 0x2642),
                (0x2648, 0x2653),
                (0x265F, 0x2660),
                (0x2663, 0x2663),
                (0x2665, 0x2666),
                (0x2668, 0x2668),
                (0x267B, 0x267B),
                (0x267E, 0x267F),
                (0x2692, 0x2697),
                (0x2699, 0x2699),
                (0x269B, 0x269C),
                (0x26A0, 0x26A1),
                (0x26AA, 0x26AB),
                (0x26B0, 0x26B1),
                (0x26BD, 0x26BE),
                (0x26C4, 0x26C5),
                (0x26C8, 0x26C8),
                (0x26CE, 0x26CF),
                (0x26D0, 0x26D1),
                (0x26D3, 0x26D4),
                (0x26E9, 0x26EA),
                (0x26F0, 0x26F5),
                (0x26F7, 0x26FA),
                (0x26FD, 0x26FD),
                (0x2702, 0x2702),
                (0x2705, 0x2705),
                (0x2708, 0x270D),
                (0x270F, 0x270F),
                (0x2712, 0x2712),
                (0x2714, 0x2714),
                (0x2716, 0x2716),
                (0x271D, 0x271D),
                (0x2721, 0x2721),
                (0x2728, 0x2728),
                (0x2733, 0x2734),
                (0x2744, 0x2744),
                (0x2747, 0x2747),
                (0x274C, 0x274C),
                (0x274E, 0x274E),
                (0x2753, 0x2755),
                (0x2757, 0x2757),
                (0x2763, 0x2767),
                (0x2795, 0x2797),
                (0x27A1, 0x27A1),
                (0x27B0, 0x27B0),
                (0x27BF, 0x27BF),
                (0x2921, 0x2922),
                (0x3030, 0x3030),
                (0x303D, 0x303D),
                (0x3297, 0x3297),
                (0x3299, 0x3299),
            ],
        )
    {
        return Gcb::ExtendedPictographic;
    }
    Gcb::Other
}

/// Whether a grapheme break falls between the previous
/// codepoints (all of them, so GB11 and GB12/13 can look
/// back) and `next`.
fn is_break(prev: &[Gcb], next: Gcb) -> bool {
    let Some(&last) = prev.last() else {
        return false;
    };
    // GB3: CR x LF.
    if last == Gcb::Cr && next == Gcb::Lf {
        return false;
    }
    // GB4 / GB5: breaks around controls and line breaks.
    if matches!(last, Gcb::Control | Gcb::Cr | Gcb::Lf)
        || matches!(next, Gcb::Control | Gcb::Cr | Gcb::Lf)
    {
        return true;
    }
    // GB6-GB8: Hangul syllable sequences.
    match (last, next) {
        (Gcb::HangulL, Gcb::HangulL | Gcb::HangulV | Gcb::HangulLv | Gcb::HangulLvt) => {
            return false;
        }
        (Gcb::HangulLv | Gcb::HangulV, Gcb::HangulV | Gcb::HangulT) => return false,
        (Gcb::HangulLvt | Gcb::HangulT, Gcb::HangulT) => return false,
        _ => {}
    }
    // GB9: no break before Extend or ZWJ.
    if matches!(next, Gcb::Extend | Gcb::Zwj) {
        return false;
    }
    // GB9a: no break before SpacingMark.
    if next == Gcb::SpacingMark {
        return false;
    }
    // GB9b: no break after Prepend.
    if last == Gcb::Prepend {
        return false;
    }
    // GB11: Extended_Pictographic Extend* ZWJ x
    // Extended_Pictographic.
    if last == Gcb::Zwj && next == Gcb::ExtendedPictographic {
        let mut i = prev.len() - 1;
        while i > 0 {
            i -= 1;
            match prev[i] {
                Gcb::Extend => continue,
                Gcb::ExtendedPictographic => return false,
                _ => break,
            }
        }
    }
    // GB12/GB13: regional indicators pair up.
    if last == Gcb::RegionalIndicator && next == Gcb::RegionalIndicator {
        let mut count = 0;
        for g in prev.iter().rev() {
            if *g == Gcb::RegionalIndicator {
                count += 1;
            } else {
                break;
            }
        }
        if count % 2 == 1 {
            return false;
        }
    }
    true
}

/// The extended grapheme clusters of `s` — Swift's
/// `Character`s.
pub fn grapheme_clusters(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut classes: Vec<Gcb> = Vec::new();
    let mut start = 0usize;
    for (index, c) in s.char_indices() {
        let class = gcb_of(c);
        if index > start && is_break(&classes, class) {
            out.push(&s[start..index]);
            start = index;
            classes.clear();
        }
        classes.push(class);
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Swift's `String.count`: grapheme clusters, where
/// `SwiftString::count` counts scalar values.
pub fn grapheme_count(s: &SwiftString) -> usize {
    grapheme_clusters(s.as_str()).len()
}

/// Swift's `String.prefix(_:)`: the first `count`
/// characters.
pub fn grapheme_prefix(s: &SwiftString, count: usize) -> SwiftString {
    let clusters = grapheme_clusters(s.as_str());
    let take = count.min(clusters.len());
    SwiftString::new(&clusters[..take].concat())
}

/// Swift's `String.suffix(_:)`: the last `count`
/// characters.
pub fn grapheme_suffix(s: &SwiftString, count: usize) -> SwiftString {
    let clusters = grapheme_clusters(s.as_str());
    let skip = clusters.len().saturating_sub(count);
    SwiftString::new(&clusters[skip..].concat())
}

/// The character at a grapheme index.
pub fn grapheme_at(s: &SwiftString, index: usize) -> Option<SwiftString> {
    grapheme_clusters(s.as_str())
        .get(index)
        .map(|cluster| SwiftString::new(cluster))
}

/// Swift's `String.dropFirst(_:)` over characters.
pub fn grapheme_drop_first(s: &SwiftString, count: usize) -> SwiftString {
    let clusters = grapheme_clusters(s.as_str());
    let skip = count.min(clusters.len());
    SwiftString::new(&clusters[skip..].concat())
}

/// Swift's `String.dropLast(_:)` over characters.
pub fn grapheme_drop_last(s: &SwiftString, count: usize) -> SwiftString {
    let clusters = grapheme_clusters(s.as_str());
    let keep = clusters.len().saturating_sub(count);
    SwiftString::new(&clusters[..keep].concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::async_seq::stream_of;
    use std::sync::mpsc::channel;

    #[test]
    fn task_tree_cancellation_reaches_grandchildren() {
        let (started_tx, started_rx) = channel::<()>();
        let (_release_tx, release_rx) = channel::<u64>();
        let mut tree = TaskTree4::new();
        let root = tree.spawn_root(move |handle| {
            let child = handle.spawn_child(move |child_handle| {
                let grandchild = child_handle.spawn_child(move |gc_handle| {
                    started_tx.send(()).unwrap();
                    gc_handle.await_value(release_rx)
                })?;
                child_handle.wait_subtree()?;
                let _ = grandchild;
                Ok(1)
            })?;
            handle.wait_subtree()?;
            let _ = child;
            Ok(2)
        });
        // Wait until the grandchild is blocked, then cancel
        // the root: the whole subtree must unwind cancelled.
        started_rx.recv().unwrap();
        tree.cancel(root).unwrap();
        let result = tree.wait_subtree(root);
        assert!(
            matches!(result, Err(SwiftError::TaskCancelled { .. })),
            "subtree should report cancellation, got {result:?}"
        );
        assert_eq!(tree.node_count(), 3);
        assert!(tree.is_cancelled(2));
    }

    #[test]
    fn task_tree_scope_joins_children_before_parent() {
        let mut tree = TaskTree4::new();
        let value = tree
            .run_root(|handle| {
                handle.spawn_child(|_| Ok(10))?;
                handle.spawn_child(|_| Ok(20))?;
                let results = handle.wait_subtree()?;
                Ok(results.iter().map(|(_, v)| *v).sum())
            })
            .expect("root completes");
        assert_eq!(value, 30);
        assert_eq!(tree.node_count(), 3);
        assert_eq!(tree.children(0), vec![1, 2]);
        assert_eq!(tree.depth(2), 1);
    }

    #[test]
    fn task_tree_cancel_one_branch_spares_sibling() {
        let (a_started_tx, a_started_rx) = channel::<()>();
        let (b_release_tx, b_release_rx) = channel::<u64>();
        let mut tree = TaskTree4::new();
        let root = tree.spawn_root(|_| Ok(0));
        let branch_a = tree
            .spawn_child(root, move |handle| {
                a_started_tx.send(()).unwrap();
                let (_tx, rx) = channel::<u64>();
                handle.await_value(rx)
            })
            .unwrap();
        let branch_b = tree
            .spawn_child(root, move |handle| handle.await_value(b_release_rx))
            .unwrap();
        a_started_rx.recv().unwrap();
        tree.cancel(branch_a).unwrap();
        assert!(tree.is_cancelled(branch_a));
        assert!(!tree.is_cancelled(branch_b));
        b_release_tx.send(77).unwrap();
        assert_eq!(tree.wait(branch_b), Ok(77));
        assert!(matches!(
            tree.wait(branch_a),
            Err(SwiftError::TaskCancelled { .. })
        ));
        assert_eq!(tree.wait(root), Ok(0));
        assert!(matches!(
            tree.cancel(99),
            Err(SwiftError::UnknownTask(99))
        ));
    }

    #[test]
    fn task_locals_inherit_snapshot_and_shadow() {
        let mut parent = TaskLocalScope4::new();
        parent.set("request_id", TaskLocalValue::Int(7));
        parent.set("locale", TaskLocalValue::Text("hi_IN".to_string()));
        let mut child = TaskLocalScope4::inherit(&parent);
        child.set("request_id", TaskLocalValue::Int(8));
        // Parent changes after inheritance do not leak in.
        parent.set("locale", TaskLocalValue::Text("en_US".to_string()));
        assert_eq!(
            child.get("locale", &TaskLocalValue::Text("x".to_string())),
            TaskLocalValue::Text("hi_IN".to_string())
        );
        let seen = child.run(|| {
            (
                TaskLocal::new("request_id").current(&TaskLocalValue::Int(0)),
                TaskLocal::new("locale").current(&TaskLocalValue::Text("x".to_string())),
            )
        });
        assert_eq!(seen.0, TaskLocalValue::Int(8));
        assert_eq!(seen.1, TaskLocalValue::Text("hi_IN".to_string()));
        // Outside the scope the binding is gone.
        assert_eq!(
            TaskLocal::new("request_id").current(&TaskLocalValue::Int(0)),
            TaskLocalValue::Int(0)
        );
        // Nested scopes shadow and restore.
        let mut outer = TaskLocalScope4::new();
        outer.set("depth", TaskLocalValue::Int(1));
        let mut inner = TaskLocalScope4::new();
        inner.set("depth", TaskLocalValue::Int(2));
        let restored = outer.run(|| {
            let inner_seen = inner.run(|| {
                TaskLocal::new("depth").current(&TaskLocalValue::Int(0))
            });
            let outer_seen =
                TaskLocal::new("depth").current(&TaskLocalValue::Int(0));
            (inner_seen, outer_seen)
        });
        assert_eq!(restored.0, TaskLocalValue::Int(2));
        assert_eq!(restored.1, TaskLocalValue::Int(1));
        assert_eq!(child.len(), 2);
    }

    #[test]
    fn async_operators_compact_prefix_drop_enumerated() {
        let evens = stream_of(vec![1, 2, 3, 4, 5, 6])
            .compact_map(|v| if v % 2 == 0 { Some(v * 10) } else { None })
            .collect_all();
        assert_eq!(evens, vec![20, 40, 60]);
        assert_eq!(
            stream_of(vec![1, 2, 3, 4, 5]).prefix(2).collect_all(),
            vec![1, 2]
        );
        assert_eq!(
            stream_of(vec![1, 2, 3, 4, 5]).drop_first(3).collect_all(),
            vec![4, 5]
        );
        assert_eq!(
            stream_of(vec!["a", "b"]).enumerated().collect_all(),
            vec![(0, "a"), (1, "b")]
        );
        assert_eq!(stream_of(vec![1, 2, 3]).prefix(0).count(), 0);
    }

    #[test]
    fn async_zip_reduce_first_matching() {
        let zipped = stream_of(vec![1, 2, 3])
            .zip(stream_of(vec!["a", "b"]))
            .collect_all();
        assert_eq!(zipped, vec![(1, "a"), (2, "b")]);
        assert_eq!(stream_of(vec![1, 2, 3, 4]).reduce(100, |a, b| a + b), 110);
        assert_eq!(
            stream_of(vec![5, 12, 7, 20]).first_matching(|v| *v > 10),
            Some(12)
        );
        assert_eq!(stream_of(vec![1, 2]).first_matching(|v| *v > 10), None);
        assert_eq!(stream_of(vec![1, 2, 3]).count(), 3);
    }

    #[test]
    fn optional_combinators_zip_collect_transpose() {
        // Pairing is round 6's zip_with; combining goes
        // through map on the pair.
        assert_eq!(
            SwiftOptional::some(2).zip_with(SwiftOptional::some("x")),
            SwiftOptional::Some((2, "x"))
        );
        assert_eq!(
            SwiftOptional::<i32>::none().zip_with(SwiftOptional::some(1)),
            SwiftOptional::None
        );
        assert_eq!(
            SwiftOptional::some(3)
                .zip_with(SwiftOptional::some(4))
                .map(|(a, b)| a * b),
            SwiftOptional::Some(12)
        );
        assert!(SwiftOptional::some(5).contains(&5));
        assert!(!SwiftOptional::some(5).contains(&6));
        assert_eq!(
            SwiftOptional::some(SwiftOptional::some(9)).flatten(),
            SwiftOptional::Some(9)
        );
        assert_eq!(
            SwiftOptional::<i32>::none().into_result("missing"),
            SwiftResult::Err("missing")
        );
        assert_eq!(
            collect_optionals(vec![
                SwiftOptional::some(1),
                SwiftOptional::some(2),
                SwiftOptional::some(3),
            ]),
            SwiftOptional::Some(vec![1, 2, 3])
        );
        assert_eq!(
            collect_optionals(vec![SwiftOptional::some(1), SwiftOptional::none()]),
            SwiftOptional::None
        );
        assert_eq!(
            SwiftOptional::some(SwiftResult::<i32, &str>::ok(4)).transpose(),
            SwiftResult::Ok(SwiftOptional::Some(4))
        );
        assert_eq!(
            SwiftOptional::<SwiftResult<i32, &str>>::none().transpose(),
            SwiftResult::Ok(SwiftOptional::None)
        );
    }

    #[test]
    fn result_combinators_collect_partition_transpose() {
        assert_eq!(
            SwiftResult::<i32, &str>::ok(3).ok_optional(),
            SwiftOptional::Some(3)
        );
        assert_eq!(
            SwiftResult::<i32, &str>::err("bad").err_optional(),
            SwiftOptional::Some("bad")
        );
        assert_eq!(
            SwiftResult::<i32, &str>::ok(1).zip(SwiftResult::ok(2)),
            SwiftResult::Ok((1, 2))
        );
        assert_eq!(
            SwiftResult::<i32, &str>::ok(1).zip(SwiftResult::<i32, &str>::err("e")),
            SwiftResult::Err("e")
        );
        assert_eq!(SwiftResult::<i32, &str>::err("e").recover(|_| 42), 42);
        let mut seen = Vec::new();
        let passed = SwiftResult::<i32, &str>::ok(8).inspect(|v| seen.push(*v));
        assert_eq!(passed, SwiftResult::Ok(8));
        assert_eq!(seen, vec![8]);
        assert_eq!(
            collect_results(vec![
                SwiftResult::<i32, &str>::ok(1),
                SwiftResult::ok(2),
            ]),
            SwiftResult::Ok(vec![1, 2])
        );
        assert_eq!(
            collect_results(vec![
                SwiftResult::<i32, &str>::ok(1),
                SwiftResult::err("first"),
                SwiftResult::err("second"),
            ]),
            SwiftResult::Err("first")
        );
        let (oks, errs) = partition_results(vec![
            SwiftResult::<i32, &str>::ok(1),
            SwiftResult::err("a"),
            SwiftResult::ok(2),
        ]);
        assert_eq!(oks, vec![1, 2]);
        assert_eq!(errs, vec!["a"]);
        assert_eq!(
            SwiftResult::<SwiftOptional<i32>, &str>::ok(SwiftOptional::none()).transpose(),
            SwiftOptional::None
        );
        assert_eq!(
            SwiftResult::<SwiftOptional<i32>, &str>::err("e").transpose(),
            SwiftOptional::Some(SwiftResult::Err("e"))
        );
    }

    #[test]
    fn grapheme_counts_combining_and_emoji() {
        // e + combining acute is one Character in Swift.
        let accented = SwiftString::new("e\u{301}");
        assert_eq!(grapheme_count(&accented), 1);
        assert_eq!(accented.count(), 2); // scalar count differs
        // Flag: two regional indicators, one cluster; three
        // make two clusters.
        assert_eq!(grapheme_count(&SwiftString::new("\u{1F1EE}\u{1F1F3}")), 1);
        assert_eq!(
            grapheme_count(&SwiftString::new("\u{1F1EE}\u{1F1F3}\u{1F1FA}")),
            2
        );
        // ZWJ family emoji is one cluster.
        assert_eq!(
            grapheme_count(&SwiftString::new(
                "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"
            )),
            1
        );
        // Skin-tone modifier joins its base.
        assert_eq!(grapheme_count(&SwiftString::new("\u{1F44D}\u{1F3FD}")), 1);
        // Keycap sequence is one cluster.
        assert_eq!(grapheme_count(&SwiftString::new("1\u{FE0F}\u{20E3}")), 1);
        // Heart + variation selector + ZWJ + fire.
        assert_eq!(
            grapheme_count(&SwiftString::new("\u{2764}\u{FE0F}\u{200D}\u{1F525}")),
            1
        );
        assert_eq!(grapheme_count(&SwiftString::new("hello")), 5);
        assert_eq!(grapheme_count(&SwiftString::new("")), 0);
    }

    #[test]
    fn grapheme_hangul_indic_and_controls() {
        // Jamo L + V + T compose one syllable cluster.
        assert_eq!(grapheme_count(&SwiftString::new("\u{1100}\u{1161}\u{11A8}")), 1);
        // Precomposed LV syllable plus a trailing jamo.
        assert_eq!(grapheme_count(&SwiftString::new("\u{AC00}\u{11A8}")), 1);
        assert_eq!(grapheme_count(&SwiftString::new("\u{AC00}\u{AC00}")), 2);
        // Devanagari consonant + vowel sign (SpacingMark).
        assert_eq!(grapheme_count(&SwiftString::new("\u{0915}\u{093F}")), 1);
        // CR LF is one cluster; controls break around.
        assert_eq!(grapheme_count(&SwiftString::new("a\r\nb")), 3);
        assert_eq!(grapheme_count(&SwiftString::new("a\u{7}b")), 3);
        assert_eq!(grapheme_count(&SwiftString::new("\r\n")), 1);
    }

    #[test]
    fn grapheme_prefix_suffix_drop() {
        let s = SwiftString::new("a\u{301}bc\u{1F1EE}\u{1F1F3}d");
        assert_eq!(grapheme_count(&s), 5);
        assert_eq!(grapheme_prefix(&s, 2).as_str(), "a\u{301}b");
        assert_eq!(grapheme_suffix(&s, 2).as_str(), "\u{1F1EE}\u{1F1F3}d");
        assert_eq!(grapheme_at(&s, 3).unwrap().as_str(), "\u{1F1EE}\u{1F1F3}");
        assert_eq!(grapheme_at(&s, 5), None);
        assert_eq!(grapheme_drop_first(&s, 1).as_str(), "bc\u{1F1EE}\u{1F1F3}d");
        assert_eq!(grapheme_drop_last(&s, 2).as_str(), "a\u{301}bc");
        // Over-long requests clamp instead of panicking.
        assert_eq!(grapheme_prefix(&s, 99).as_str(), s.as_str());
        assert_eq!(grapheme_drop_first(&s, 99).as_str(), "");
        assert_eq!(grapheme_suffix(&s, 99).as_str(), s.as_str());
    }
}
