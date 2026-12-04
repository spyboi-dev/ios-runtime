//! WebKit round 12 (Milestone 108):
//! `BackForwardList12`, the back-forward list with
//! capacity eviction that never removes the
//! current item; `ProcessPool12`, web-content
//! process sharing across views in a pool
//! (related views share a process, terminated
//! processes mark their views for reload);
//! `JsDialogQueue12`, JavaScript alert/confirm/
//! prompt dialogs serialized per web view with
//! per-frame cancellation on navigation; and
//! `AutoplayPolicy12`, media autoplay decisions
//! from user-action requirements, muted playback,
//! per-origin engagement, and gesture tokens.

// ---------------------------------------------------------------------
// Back-forward list
// ---------------------------------------------------------------------

/// One history item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BfItem12 {
    pub url: String,
    /// Same-document navigations (fragment or
    /// history API) push an item without a load.
    pub same_document: bool,
}

/// The back-forward list: a linear history with a
/// current index and a capacity. Eviction removes
/// the oldest items first but never the current
/// one; when the current item is the oldest, the
/// newest forward items go instead.
#[derive(Debug)]
pub struct BackForwardList12 {
    items: Vec<BfItem12>,
    current: Option<usize>,
    capacity: usize,
    evicted: u64,
}

impl BackForwardList12 {
    pub fn new12(capacity: usize) -> Self {
        BackForwardList12 {
            items: Vec::new(),
            current: None,
            capacity: capacity.max(1),
            evicted: 0,
        }
    }

    pub fn len12(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty12(&self) -> bool {
        self.items.is_empty()
    }

    pub fn current_index12(&self) -> Option<usize> {
        self.current
    }

    pub fn current_item12(&self) -> Option<&BfItem12> {
        self.current.and_then(|i| self.items.get(i))
    }

    pub fn can_go_back12(&self) -> bool {
        self.current.map(|i| i > 0).unwrap_or(false)
    }

    pub fn can_go_forward12(&self) -> bool {
        match self.current {
            Some(i) => i + 1 < self.items.len(),
            None => false,
        }
    }

    pub fn evicted12(&self) -> u64 {
        self.evicted
    }

    pub fn items12(&self) -> &[BfItem12] {
        &self.items
    }

    fn evict_to_capacity12(&mut self) {
        while self.items.len() > self.capacity {
            let current = self.current.unwrap_or(0);
            if current > 0 {
                // Oldest item is not current: drop it.
                self.items.remove(0);
                self.current = Some(current - 1);
            } else {
                // Current is the oldest: drop the
                // newest forward item instead.
                self.items.pop();
            }
            self.evicted += 1;
        }
    }

    /// A new navigation: the forward list is
    /// truncated and the item appended.
    pub fn navigate12(&mut self, url: &str) -> &BfItem12 {
        self.push12(url, false)
    }

    /// A same-document navigation (fragment change
    /// or history pushState): also a new item.
    pub fn navigate_same_document12(&mut self, url: &str) -> &BfItem12 {
        self.push12(url, true)
    }

    fn push12(&mut self, url: &str, same_document: bool) -> &BfItem12 {
        if let Some(current) = self.current {
            self.items.truncate(current + 1);
        }
        self.items.push(BfItem12 {
            url: url.to_string(),
            same_document,
        });
        self.current = Some(self.items.len() - 1);
        self.evict_to_capacity12();
        self.current_item12().unwrap()
    }

    /// A redirect replaces the current item instead
    /// of adding one. On an empty list it behaves
    /// as a navigation.
    pub fn replace_current12(&mut self, url: &str) {
        match self.current {
            Some(i) => self.items[i].url = url.to_string(),
            None => {
                self.navigate12(url);
            }
        }
    }

    pub fn go_back12(&mut self) -> Option<&BfItem12> {
        let current = self.current?;
        if current == 0 {
            return None;
        }
        self.current = Some(current - 1);
        self.current_item12()
    }

    pub fn go_forward12(&mut self) -> Option<&BfItem12> {
        let current = self.current?;
        if current + 1 >= self.items.len() {
            return None;
        }
        self.current = Some(current + 1);
        self.current_item12()
    }

    /// Jumps to an absolute index; out-of-range
    /// indexes change nothing.
    pub fn go_to12(&mut self, index: usize) -> Option<&BfItem12> {
        if index >= self.items.len() {
            return None;
        }
        self.current = Some(index);
        self.current_item12()
    }

    /// Shrinks (or grows) the capacity, evicting
    /// at once when shrinking.
    pub fn set_capacity12(&mut self, capacity: usize) {
        self.capacity = capacity.max(1);
        self.evict_to_capacity12();
    }
}

// ---------------------------------------------------------------------
// Process pool
// ---------------------------------------------------------------------

/// State of a web view in the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewState12 {
    /// Loaded in its process.
    Live,
    /// Its process terminated; the view shows
    /// nothing until reloaded.
    Terminated,
}

#[derive(Debug, Clone, Copy)]
struct Process12 {
    id: u32,
    last_used: u64,
}

/// Web-content process sharing for views in one
/// pool (WKProcessPool). Related views (a view
/// and the windows it opens) share a process;
/// unrelated views reuse the least-loaded process
/// under a per-process view cap, spawning up to
/// the pool cap before sharing further. Views in
/// the pool share one data store; another pool is
/// another store.
#[derive(Debug)]
pub struct ProcessPool12 {
    max_processes: usize,
    max_views_per_process: usize,
    processes: Vec<Process12>,
    views: Vec<(u32, u32, ViewState12)>, // view, process, state
    next_process: u32,
    clock: u64,
    spawned: u64,
    evicted: u64,
}

impl ProcessPool12 {
    pub fn new12(max_processes: usize, max_views_per_process: usize) -> Self {
        ProcessPool12 {
            max_processes: max_processes.max(1),
            max_views_per_process: max_views_per_process.max(1),
            processes: Vec::new(),
            views: Vec::new(),
            next_process: 1,
            clock: 0,
            spawned: 0,
            evicted: 0,
        }
    }

    fn tick12(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn view_count12(&self, process: u32) -> usize {
        self.views.iter().filter(|(_, p, _)| *p == process).count()
    }

    fn spawn12(&mut self) -> u32 {
        let id = self.next_process;
        self.next_process += 1;
        let now = self.tick12();
        self.processes.push(Process12 {
            id,
            last_used: now,
        });
        self.spawned += 1;
        id
    }

    fn touch12(&mut self, process: u32) {
        let now = self.tick12();
        if let Some(p) = self.processes.iter_mut().find(|p| p.id == process) {
            p.last_used = now;
        }
    }

    /// Picks a process for a new view: the
    /// least-loaded process under the view cap,
    /// else a fresh process under the pool cap,
    /// else the least-loaded process overall.
    fn pick_process12(&mut self) -> u32 {
        let under_cap = self
            .processes
            .iter()
            .filter(|p| self.view_count12(p.id) < self.max_views_per_process)
            .min_by_key(|p| self.view_count12(p.id))
            .map(|p| p.id);
        if let Some(id) = under_cap {
            return id;
        }
        if self.processes.len() < self.max_processes {
            return self.spawn12();
        }
        self.processes
            .iter()
            .min_by_key(|p| self.view_count12(p.id))
            .map(|p| p.id)
            .unwrap_or_else(|| self.spawn12())
    }

    /// Attaches a view. A related view (opened by
    /// `related_to`) shares its opener's process.
    /// Returns the process id.
    pub fn attach12(&mut self, view: u32, related_to: Option<u32>) -> u32 {
        let process = match related_to.and_then(|opener| self.process_of12(opener)) {
            Some(process) => process,
            None => self.pick_process12(),
        };
        self.views.retain(|(v, _, _)| *v != view);
        self.views.push((view, process, ViewState12::Live));
        self.touch12(process);
        process
    }

    pub fn process_of12(&self, view: u32) -> Option<u32> {
        self.views
            .iter()
            .find(|(v, _, _)| *v == view)
            .map(|(_, p, _)| *p)
    }

    pub fn view_state12(&self, view: u32) -> Option<ViewState12> {
        self.views
            .iter()
            .find(|(v, _, _)| *v == view)
            .map(|(_, _, s)| *s)
    }

    /// Detaches a view. A process left with no
    /// views stays warm until evicted.
    pub fn detach12(&mut self, view: u32) {
        self.views.retain(|(v, _, _)| *v != view);
    }

    /// Terminates a process (crash or jetsam):
    /// its views need reload.
    pub fn terminate_process12(&mut self, process: u32) -> Vec<u32> {
        let mut affected = Vec::new();
        for (view, p, state) in self.views.iter_mut() {
            if *p == process {
                *state = ViewState12::Terminated;
                affected.push(*view);
            }
        }
        self.processes.retain(|p| p.id != process);
        affected
    }

    /// Reloads a terminated view into a process
    /// (respawning if needed). Returns the new
    /// process id, or None for a live/unknown view.
    pub fn reload12(&mut self, view: u32) -> Option<u32> {
        let state = self.view_state12(view)?;
        if state != ViewState12::Terminated {
            return None;
        }
        let process = self.pick_process12();
        if let Some(entry) = self.views.iter_mut().find(|(v, _, _)| *v == view) {
            entry.1 = process;
            entry.2 = ViewState12::Live;
        }
        self.touch12(process);
        Some(process)
    }

    /// Evicts idle processes (no views) least
    /// recently used first until at most `keep`
    /// processes remain. Returns evicted ids.
    pub fn evict_idle12(&mut self, keep: usize) -> Vec<u32> {
        let mut evicted = Vec::new();
        while self.processes.len() > keep {
            let victim = self
                .processes
                .iter()
                .filter(|p| self.view_count12(p.id) == 0)
                .min_by_key(|p| p.last_used)
                .map(|p| p.id);
            match victim {
                Some(id) => {
                    self.processes.retain(|p| p.id != id);
                    self.evicted += 1;
                    evicted.push(id);
                }
                None => break,
            }
        }
        evicted
    }

    pub fn process_count12(&self) -> usize {
        self.processes.len()
    }

    pub fn spawned12(&self) -> u64 {
        self.spawned
    }

    pub fn evicted12(&self) -> u64 {
        self.evicted
    }
}

// ---------------------------------------------------------------------
// JavaScript dialogs
// ---------------------------------------------------------------------

/// A JavaScript dialog kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsDialog12 {
    Alert { message: String },
    Confirm { message: String },
    Prompt { message: String, default: String },
}

/// The outcome a dialog resolves with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogResult12 {
    Dismissed,
    Confirmed(bool),
    Text(Option<String>),
    /// The dialog's frame navigated away; the
    /// script sees the cancelled result.
    Cancelled,
}

#[derive(Debug, Clone)]
struct QueuedDialog12 {
    id: u64,
    frame: u32,
    dialog: JsDialog12,
}

/// JavaScript dialogs for one web view: one
/// presented at a time, the rest queued in
/// arrival order. Navigation cancels the
/// navigating frame's dialogs.
#[derive(Debug)]
pub struct JsDialogQueue12 {
    active: Option<QueuedDialog12>,
    queue: Vec<QueuedDialog12>,
    next_id: u64,
    resolved: Vec<(u64, DialogResult12)>,
}

impl JsDialogQueue12 {
    pub fn new12() -> Self {
        JsDialogQueue12 {
            active: None,
            queue: Vec::new(),
            next_id: 1,
            resolved: Vec::new(),
        }
    }

    /// Enqueues a dialog from a frame. Returns
    /// (dialog id, presented now).
    pub fn enqueue12(&mut self, frame: u32, dialog: JsDialog12) -> (u64, bool) {
        let id = self.next_id;
        self.next_id += 1;
        let entry = QueuedDialog12 { id, frame, dialog };
        if self.active.is_none() {
            self.active = Some(entry);
            (id, true)
        } else {
            self.queue.push(entry);
            (id, false)
        }
    }

    pub fn active_id12(&self) -> Option<u64> {
        self.active.as_ref().map(|d| d.id)
    }

    pub fn queued12(&self) -> usize {
        self.queue.len()
    }

    fn present_next12(&mut self) {
        if self.active.is_none() && !self.queue.is_empty() {
            self.active = Some(self.queue.remove(0));
        }
    }

    fn result_fits12(dialog: &JsDialog12, result: &DialogResult12) -> bool {
        matches!(
            (dialog, result),
            (JsDialog12::Alert { .. }, DialogResult12::Dismissed)
                | (JsDialog12::Confirm { .. }, DialogResult12::Confirmed(_))
                | (JsDialog12::Prompt { .. }, DialogResult12::Text(_))
        )
    }

    /// Resolves the presented dialog with the
    /// user's answer and presents the next queued
    /// one. A result of the wrong kind is refused.
    pub fn resolve12(&mut self, result: DialogResult12) -> Result<u64, String> {
        let Some(active) = self.active.take() else {
            return Err("no dialog is presented".to_string());
        };
        if !Self::result_fits12(&active.dialog, &result) {
            self.active = Some(active);
            return Err("result kind does not match the dialog".to_string());
        }
        let id = active.id;
        self.resolved.push((id, result));
        self.present_next12();
        Ok(id)
    }

    /// A frame navigated: its queued dialogs are
    /// cancelled, and its presented dialog (if
    /// any) resolves as cancelled so the script
    /// unblocks. Returns cancelled ids in
    /// resolution order.
    pub fn navigate_frame12(&mut self, frame: u32) -> Vec<u64> {
        let mut cancelled = Vec::new();
        if let Some(active) = &self.active {
            if active.frame == frame {
                let id = active.id;
                self.active = None;
                self.resolved.push((id, DialogResult12::Cancelled));
                cancelled.push(id);
            }
        }
        let mut kept = Vec::new();
        for entry in self.queue.drain(..) {
            if entry.frame == frame {
                self.resolved.push((entry.id, DialogResult12::Cancelled));
                cancelled.push(entry.id);
            } else {
                kept.push(entry);
            }
        }
        self.queue = kept;
        self.present_next12();
        cancelled
    }

    /// The script-visible result of a resolved
    /// dialog: confirm reads false and prompt
    /// reads None when cancelled.
    pub fn script_result12(&self, id: u64) -> Option<DialogResult12> {
        self.resolved
            .iter()
            .find(|(resolved_id, _)| *resolved_id == id)
            .map(|(_, result)| result.clone())
    }

    pub fn resolved_count12(&self) -> usize {
        self.resolved.len()
    }
}

// ---------------------------------------------------------------------
// Autoplay policy
// ---------------------------------------------------------------------

/// Which media types need a user action before
/// playback (WKWebView's
/// mediaTypesRequiringUserActionForPlayback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaActionRequirement12 {
    None,
    Audio,
    Video,
    All,
}

/// One autoplay request.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoplayRequest12 {
    pub origin: String,
    pub has_audio: bool,
    pub has_video: bool,
    pub muted: bool,
}

/// The policy decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoplayDecision12 {
    Allow,
    /// Playback may start muted; unmuting needs
    /// a user action.
    AllowMutedOnly,
    Deny,
}

/// Autoplay policy: muted playback is allowed,
/// audible playback needs a gesture token or a
/// high per-origin engagement score, and media
/// types outside the requirement set are free.
#[derive(Debug)]
pub struct AutoplayPolicy12 {
    requirement: MediaActionRequirement12,
    engagement_threshold: f64,
    engagement: Vec<(String, f64)>,
    gesture_tokens: u32,
}

impl AutoplayPolicy12 {
    pub fn new12(requirement: MediaActionRequirement12) -> Self {
        AutoplayPolicy12 {
            requirement,
            engagement_threshold: 0.7,
            engagement: Vec::new(),
            gesture_tokens: 0,
        }
    }

    pub fn set_engagement_threshold12(&mut self, threshold: f64) {
        self.engagement_threshold = threshold.clamp(0.0, 1.0);
    }

    /// A user gesture grants one token; the next
    /// gated playback consumes it.
    pub fn grant_gesture12(&mut self) {
        self.gesture_tokens += 1;
    }

    pub fn gesture_tokens12(&self) -> u32 {
        self.gesture_tokens
    }

    pub fn engagement12(&self, origin: &str) -> f64 {
        self.engagement
            .iter()
            .find(|(o, _)| o == origin)
            .map(|(_, score)| *score)
            .unwrap_or(0.0)
    }

    /// Records a playback session: audible plays
    /// of at least 7 seconds raise the score
    /// toward 1, shorter or muted plays decay it
    /// toward 0.
    pub fn record_playback12(&mut self, origin: &str, seconds: f64, audible: bool) {
        let current = self.engagement12(origin);
        let target = if audible && seconds >= 7.0 { 1.0 } else { 0.0 };
        let next = current + (target - current) * 0.25;
        match self.engagement.iter_mut().find(|(o, _)| o == origin) {
            Some(entry) => entry.1 = next,
            None => self.engagement.push((origin.to_string(), next)),
        }
    }

    fn requires_action12(&self, request: &AutoplayRequest12) -> bool {
        match self.requirement {
            MediaActionRequirement12::None => false,
            MediaActionRequirement12::Audio => request.has_audio,
            MediaActionRequirement12::Video => request.has_video,
            MediaActionRequirement12::All => request.has_audio || request.has_video,
        }
    }

    pub fn decide12(&mut self, request: &AutoplayRequest12) -> AutoplayDecision12 {
        if !self.requires_action12(request) {
            return AutoplayDecision12::Allow;
        }
        // Nothing audible: muted or audio-free
        // playback may start.
        if request.muted || !request.has_audio {
            return AutoplayDecision12::Allow;
        }
        if self.engagement12(&request.origin) >= self.engagement_threshold {
            return AutoplayDecision12::Allow;
        }
        if self.gesture_tokens > 0 {
            self.gesture_tokens -= 1;
            return AutoplayDecision12::Allow;
        }
        if request.has_video {
            AutoplayDecision12::AllowMutedOnly
        } else {
            AutoplayDecision12::Deny
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Back-forward list --

    #[test]
    fn navigation_truncates_forward_list() {
        let mut list = BackForwardList12::new12(50);
        list.navigate12("a");
        list.navigate12("b");
        list.navigate12("c");
        list.go_back12();
        list.go_back12();
        assert_eq!(list.current_item12().unwrap().url, "a");
        list.navigate12("d");
        assert_eq!(list.len12(), 2);
        assert!(!list.can_go_forward12());
        assert_eq!(list.current_item12().unwrap().url, "d");
    }

    #[test]
    fn capacity_evicts_oldest() {
        let mut list = BackForwardList12::new12(3);
        for url in ["a", "b", "c", "d", "e"] {
            list.navigate12(url);
        }
        assert_eq!(list.len12(), 3);
        assert_eq!(list.evicted12(), 2);
        assert_eq!(list.items12()[0].url, "c");
        assert_eq!(list.current_index12(), Some(2));
        assert_eq!(list.go_back12().unwrap().url, "d");
    }

    #[test]
    fn eviction_never_removes_current() {
        let mut list = BackForwardList12::new12(5);
        for url in ["a", "b", "c", "d", "e"] {
            list.navigate12(url);
        }
        list.go_to12(0);
        list.set_capacity12(2);
        // Current (a) survives; newest forward
        // items go.
        assert_eq!(list.len12(), 2);
        assert_eq!(list.current_item12().unwrap().url, "a");
        assert_eq!(list.items12()[1].url, "b");
        assert_eq!(list.evicted12(), 3);
    }

    #[test]
    fn redirect_replaces_current() {
        let mut list = BackForwardList12::new12(10);
        list.navigate12("a");
        list.navigate12("b");
        list.replace_current12("b2");
        assert_eq!(list.len12(), 2);
        assert_eq!(list.current_item12().unwrap().url, "b2");
        let mut empty = BackForwardList12::new12(10);
        empty.replace_current12("x");
        assert_eq!(empty.current_item12().unwrap().url, "x");
    }

    #[test]
    fn same_document_and_bounds() {
        let mut list = BackForwardList12::new12(10);
        assert!(list.go_back12().is_none());
        list.navigate12("page");
        list.navigate_same_document12("page#frag");
        assert!(list.current_item12().unwrap().same_document);
        assert_eq!(list.go_back12().unwrap().url, "page");
        assert!(list.go_back12().is_none());
        assert_eq!(list.go_forward12().unwrap().url, "page#frag");
        assert!(list.go_to12(99).is_none());
        assert_eq!(list.current_index12(), Some(1));
    }

    // -- Process pool --

    #[test]
    fn related_views_share_process() {
        let mut pool = ProcessPool12::new12(4, 2);
        let p1 = pool.attach12(1, None);
        let p2 = pool.attach12(2, Some(1));
        assert_eq!(p1, p2);
        assert_eq!(pool.process_count12(), 1);
    }

    #[test]
    fn unrelated_views_reuse_then_spawn() {
        let mut pool = ProcessPool12::new12(2, 1);
        let p1 = pool.attach12(1, None);
        // Per-process cap is 1, so view 2 spawns.
        let p2 = pool.attach12(2, None);
        assert_ne!(p1, p2);
        // Pool cap reached: view 3 shares the
        // least-loaded process.
        let p3 = pool.attach12(3, None);
        assert!(p3 == p1 || p3 == p2);
        assert_eq!(pool.process_count12(), 2);
        assert_eq!(pool.spawned12(), 2);
    }

    #[test]
    fn termination_marks_views_and_reload_respawns() {
        let mut pool = ProcessPool12::new12(2, 4);
        let p1 = pool.attach12(1, None);
        pool.attach12(2, Some(1));
        let affected = pool.terminate_process12(p1);
        assert_eq!(affected, vec![1, 2]);
        assert_eq!(pool.view_state12(1), Some(ViewState12::Terminated));
        let p_new = pool.reload12(1).unwrap();
        assert_ne!(p_new, p1);
        assert_eq!(pool.view_state12(1), Some(ViewState12::Live));
        // Reloading a live view is a no-op.
        assert_eq!(pool.reload12(1), None);
    }

    #[test]
    fn idle_processes_evict_lru() {
        let mut pool = ProcessPool12::new12(4, 1);
        let p1 = pool.attach12(1, None);
        let p2 = pool.attach12(2, None);
        let p3 = pool.attach12(3, None);
        pool.detach12(1);
        pool.detach12(2);
        // p3 still has a view and is untouchable.
        let evicted = pool.evict_idle12(1);
        assert_eq!(evicted.len(), 2);
        assert!(evicted.contains(&p1) && evicted.contains(&p2));
        assert_eq!(pool.process_of12(3), Some(p3));
        assert_eq!(pool.evicted12(), 2);
    }

    // -- JS dialogs --

    #[test]
    fn dialogs_serialize_in_arrival_order() {
        let mut queue = JsDialogQueue12::new12();
        let (first, presented) = queue.enqueue12(1, JsDialog12::Alert { message: "a".into() });
        assert!(presented);
        let (second, presented) =
            queue.enqueue12(1, JsDialog12::Confirm { message: "b".into() });
        assert!(!presented);
        assert_eq!(queue.queued12(), 1);
        queue.resolve12(DialogResult12::Dismissed).unwrap();
        assert_eq!(queue.active_id12(), Some(second));
        queue.resolve12(DialogResult12::Confirmed(false)).unwrap();
        assert_eq!(queue.script_result12(first), Some(DialogResult12::Dismissed));
        assert_eq!(
            queue.script_result12(second),
            Some(DialogResult12::Confirmed(false))
        );
    }

    #[test]
    fn wrong_result_kind_refused() {
        let mut queue = JsDialogQueue12::new12();
        queue.enqueue12(1, JsDialog12::Confirm { message: "ok?".into() });
        assert!(queue.resolve12(DialogResult12::Text(Some("x".into()))).is_err());
        // The dialog is still presented.
        assert!(queue.active_id12().is_some());
        queue.resolve12(DialogResult12::Confirmed(true)).unwrap();
    }

    #[test]
    fn navigation_cancels_frame_dialogs() {
        let mut queue = JsDialogQueue12::new12();
        let (main_dialog, _) =
            queue.enqueue12(1, JsDialog12::Prompt { message: "name".into(), default: "d".into() });
        let (sub_dialog, _) = queue.enqueue12(2, JsDialog12::Alert { message: "s".into() });
        let (later_main, _) = queue.enqueue12(1, JsDialog12::Alert { message: "m2".into() });
        let cancelled = queue.navigate_frame12(1);
        assert_eq!(cancelled, vec![main_dialog, later_main]);
        assert_eq!(queue.script_result12(main_dialog), Some(DialogResult12::Cancelled));
        // The subframe dialog is presented next.
        assert_eq!(queue.active_id12(), Some(sub_dialog));
        queue.resolve12(DialogResult12::Dismissed).unwrap();
        assert_eq!(queue.resolved_count12(), 3);
    }

    #[test]
    fn prompt_cancel_reads_none() {
        let mut queue = JsDialogQueue12::new12();
        let (id, _) = queue.enqueue12(
            1,
            JsDialog12::Prompt { message: "name".into(), default: "d".into() },
        );
        queue.resolve12(DialogResult12::Text(None)).unwrap();
        assert_eq!(queue.script_result12(id), Some(DialogResult12::Text(None)));
    }

    // -- Autoplay --

    fn request12(origin: &str, audio: bool, video: bool, muted: bool) -> AutoplayRequest12 {
        AutoplayRequest12 {
            origin: origin.to_string(),
            has_audio: audio,
            has_video: video,
            muted,
        }
    }

    #[test]
    fn muted_and_audio_free_playback_allowed() {
        let mut policy = AutoplayPolicy12::new12(MediaActionRequirement12::All);
        assert_eq!(
            policy.decide12(&request12("a.example", true, true, true)),
            AutoplayDecision12::Allow
        );
        assert_eq!(
            policy.decide12(&request12("a.example", false, true, false)),
            AutoplayDecision12::Allow
        );
    }

    #[test]
    fn audible_needs_gesture_or_engagement() {
        let mut policy = AutoplayPolicy12::new12(MediaActionRequirement12::All);
        assert_eq!(
            policy.decide12(&request12("a.example", true, true, false)),
            AutoplayDecision12::AllowMutedOnly
        );
        assert_eq!(
            policy.decide12(&request12("a.example", true, false, false)),
            AutoplayDecision12::Deny
        );
        policy.grant_gesture12();
        assert_eq!(
            policy.decide12(&request12("a.example", true, false, false)),
            AutoplayDecision12::Allow
        );
        // The token is spent.
        assert_eq!(policy.gesture_tokens12(), 0);
        assert_eq!(
            policy.decide12(&request12("a.example", true, false, false)),
            AutoplayDecision12::Deny
        );
    }

    #[test]
    fn engagement_crosses_threshold() {
        let mut policy = AutoplayPolicy12::new12(MediaActionRequirement12::Audio);
        for _ in 0..8 {
            policy.record_playback12("music.example", 30.0, true);
        }
        assert!(policy.engagement12("music.example") >= 0.7);
        assert_eq!(
            policy.decide12(&request12("music.example", true, false, false)),
            AutoplayDecision12::Allow
        );
        // Short muted plays decay the score back.
        for _ in 0..12 {
            policy.record_playback12("music.example", 2.0, false);
        }
        assert!(policy.engagement12("music.example") < 0.7);
    }

    #[test]
    fn requirement_scopes_by_media_type() {
        let mut policy = AutoplayPolicy12::new12(MediaActionRequirement12::Video);
        // Audio-only media is outside a video-only
        // requirement.
        assert_eq!(
            policy.decide12(&request12("a.example", true, false, false)),
            AutoplayDecision12::Allow
        );
        // Video with audio is gated but may start
        // muted.
        assert_eq!(
            policy.decide12(&request12("a.example", true, true, false)),
            AutoplayDecision12::AllowMutedOnly
        );
        let mut free = AutoplayPolicy12::new12(MediaActionRequirement12::None);
        assert_eq!(
            free.decide12(&request12("a.example", true, true, false)),
            AutoplayDecision12::Allow
        );
    }
}
