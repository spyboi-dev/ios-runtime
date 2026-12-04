//! Media Player round 12: remote-command session
//! arbitration.
//!
//! Round 9 routes one command at a time from an
//! unnamed source. A real `MPRemoteCommandCenter` has
//! several surfaces pressing buttons at once — the lock
//! screen, Control Center, headphones, CarPlay, a
//! watch — plus app-registered handler targets, and
//! the system reports a handler status back to
//! whichever surface asked. `CommandArbiter12` is that
//! layer over round 9's router:
//!
//! * surfaces register with capabilities (preferred
//!   skip intervals, feedback support) and one surface
//!   owns the now-playing session; transport commands
//!   from any surface apply and transfer ownership,
//!   feedback commands (like, dislike, rating,
//!   bookmark) only apply from the owner or a
//!   feedback-capable surface;
//! * a press-and-release seek belongs to the surface
//!   that started it; another surface's seek press or
//!   release during it is refused, naming the owner;
//! * submissions queue and flush under coalescing
//!   rules: toggle bursts collapse to their parity,
//!   repeated skips accumulate into one position
//!   change, position scrubs keep only the last value,
//!   contradictory play/pause pairs keep the last, and
//!   track skips never coalesce;
//! * handler targets run in priority order ahead of
//!   the default routing: a target answering Success
//!   handles the command, NoSuchContent falls through
//!   to the next target, and the final status maps
//!   round 9's refusals onto
//!   `MPRemoteCommandHandlerStatus` values.

use crate::round9::{CommandOutcome9, Refusal9, RemoteCommand9, RemoteRouter9};
use crate::MPMusicPlayerController;
use std::collections::HashMap;

/// A surface that can press remote commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandSurface12 {
    LockScreen,
    ControlCenter,
    Headphones,
    CarPlay,
    Watch,
    AppInterface,
}

/// What one surface can do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceProfile12 {
    /// Preferred skip-forward interval, seconds.
    pub skip_forward_secs: f64,
    /// Preferred skip-backward interval, seconds.
    pub skip_backward_secs: f64,
    /// The surface can send like/dislike/rating/
    /// bookmark commands.
    pub feedback: bool,
}

impl SurfaceProfile12 {
    pub fn standard12(surface: CommandSurface12) -> Self {
        match surface {
            CommandSurface12::Headphones => Self {
                skip_forward_secs: 30.0,
                skip_backward_secs: 30.0,
                feedback: false,
            },
            CommandSurface12::CarPlay => Self {
                skip_forward_secs: 15.0,
                skip_backward_secs: 15.0,
                feedback: true,
            },
            CommandSurface12::Watch => Self {
                skip_forward_secs: 15.0,
                skip_backward_secs: 15.0,
                feedback: true,
            },
            _ => Self {
                skip_forward_secs: 15.0,
                skip_backward_secs: 15.0,
                feedback: true,
            },
        }
    }
}

/// `MPRemoteCommandHandlerStatus`, as reported back
/// to the asking surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerStatus12 {
    Success,
    NoSuchContent,
    NoActionableNowPlayingItem,
    CommandFailed,
}

/// Map a round 9 outcome onto the handler status the
/// system reports.
pub fn handler_status12(command: RemoteCommand9, outcome: &CommandOutcome9) -> HandlerStatus12 {
    if outcome.applied {
        return HandlerStatus12::Success;
    }
    match outcome.refusal {
        Some(Refusal9::NoQueue) | Some(Refusal9::NoCurrentItem) => {
            HandlerStatus12::NoActionableNowPlayingItem
        }
        Some(Refusal9::Disabled) => match command {
            // Next past the end and seek past the edge
            // are "no such content", not failures.
            RemoteCommand9::NextTrack
            | RemoteCommand9::PreviousTrack
            | RemoteCommand9::SkipForward
            | RemoteCommand9::SkipBackward => HandlerStatus12::NoSuchContent,
            _ => HandlerStatus12::NoActionableNowPlayingItem,
        },
        Some(Refusal9::InvalidValue) | Some(Refusal9::NotSeeking) | None => {
            HandlerStatus12::CommandFailed
        }
    }
}

/// One submitted command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandEvent12 {
    pub surface: CommandSurface12,
    pub command: RemoteCommand9,
    /// Position or rating payload, when the command
    /// carries one.
    pub value: Option<f64>,
    /// Caller-clock submission time.
    pub at: f64,
}

impl CommandEvent12 {
    pub fn new12(surface: CommandSurface12, command: RemoteCommand9, at: f64) -> Self {
        Self {
            surface,
            command,
            value: None,
            at,
        }
    }

    pub fn with_value12(mut self, value: f64) -> Self {
        self.value = Some(value);
        self
    }

    fn is_feedback12(&self) -> bool {
        matches!(
            self.command,
            RemoteCommand9::Like
                | RemoteCommand9::Dislike
                | RemoteCommand9::Rating
                | RemoteCommand9::Bookmark
        )
    }

    fn is_transport12(&self) -> bool {
        matches!(
            self.command,
            RemoteCommand9::Play
                | RemoteCommand9::Pause
                | RemoteCommand9::TogglePlayPause
                | RemoteCommand9::NextTrack
                | RemoteCommand9::PreviousTrack
        )
    }
}

/// How one flushed command ended.
#[derive(Debug, Clone, PartialEq)]
pub enum ArbitrationOutcome12 {
    /// Routed through round 9 (possibly after handler
    /// targets); carries the handler status.
    Routed {
        status: HandlerStatus12,
        outcome: CommandOutcome9,
        /// Handler targets consulted, in order.
        targets_tried: Vec<String>,
    },
    /// Folded into another command by coalescing.
    Coalesced { into: RemoteCommand9 },
    /// Refused by arbitration before routing.
    Refused { reason: ArbitrationRefusal12 },
}

/// Why arbitration refused a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArbitrationRefusal12 {
    /// Feedback from a surface that neither owns the
    /// session nor supports feedback.
    NotSessionOwner { owner: Option<CommandSurface12> },
    /// A seek is in flight from another surface.
    SeekOwnedByOther { owner: CommandSurface12 },
    /// A seek release with no seek in flight.
    NoSeekInFlight,
    /// The surface never registered.
    UnknownSurface,
}

/// One arbitration journal line.
#[derive(Debug, Clone, PartialEq)]
pub struct ArbitrationRecord12 {
    pub sequence: u64,
    pub event: CommandEvent12,
    pub outcome: ArbitrationOutcome12,
}

struct HandlerTarget12 {
    name: String,
    priority: i32,
    commands: Vec<RemoteCommand9>,
    handler: Box<dyn FnMut(&CommandEvent12) -> HandlerStatus12>,
}

/// The session arbiter over a round 9 router.
pub struct CommandArbiter12 {
    router: RemoteRouter9,
    surfaces: HashMap<CommandSurface12, SurfaceProfile12>,
    owner: Option<CommandSurface12>,
    seek_owner: Option<CommandSurface12>,
    queue: Vec<CommandEvent12>,
    targets: Vec<HandlerTarget12>,
    coalesce_window_secs: f64,
    journal: Vec<ArbitrationRecord12>,
}

impl CommandArbiter12 {
    pub fn new12(router: RemoteRouter9) -> Self {
        Self {
            router,
            surfaces: HashMap::new(),
            owner: None,
            seek_owner: None,
            queue: Vec::new(),
            targets: Vec::new(),
            coalesce_window_secs: 0.35,
            journal: Vec::new(),
        }
    }

    pub fn with_coalesce_window12(mut self, secs: f64) -> Self {
        if secs.is_finite() {
            self.coalesce_window_secs = secs.max(0.0);
        }
        self
    }

    pub fn router12(&self) -> &RemoteRouter9 {
        &self.router
    }

    pub fn router_mut12(&mut self) -> &mut RemoteRouter9 {
        &mut self.router
    }

    pub fn owner12(&self) -> Option<CommandSurface12> {
        self.owner
    }

    pub fn seek_owner12(&self) -> Option<CommandSurface12> {
        self.seek_owner
    }

    pub fn journal12(&self) -> &[ArbitrationRecord12] {
        &self.journal
    }

    pub fn queued_count12(&self) -> usize {
        self.queue.len()
    }

    /// Register a surface with its profile.
    pub fn register_surface12(&mut self, surface: CommandSurface12, profile: SurfaceProfile12) {
        self.surfaces.insert(surface, profile);
    }

    /// Register a surface with its standard profile.
    pub fn register_standard_surface12(&mut self, surface: CommandSurface12) {
        self.register_surface12(surface, SurfaceProfile12::standard12(surface));
    }

    /// Make a surface the session owner outright (the
    /// user picked it as the output).
    pub fn activate_session12(&mut self, surface: CommandSurface12) -> bool {
        if self.surfaces.contains_key(&surface) {
            self.owner = Some(surface);
            true
        } else {
            false
        }
    }

    /// Register a handler target. Targets run in
    /// descending priority for the commands they claim;
    /// Success handles the command (default routing
    /// still applies the playback effect), NoSuchContent
    /// falls through, any other status stops the chain
    /// with that status.
    pub fn register_target12(
        &mut self,
        name: &str,
        priority: i32,
        commands: Vec<RemoteCommand9>,
        handler: Box<dyn FnMut(&CommandEvent12) -> HandlerStatus12>,
    ) {
        self.targets.push(HandlerTarget12 {
            name: name.to_string(),
            priority,
            commands,
            handler,
        });
        self.targets.sort_by(|a, b| b.priority.cmp(&a.priority));
    }

    /// Queue one command for the next flush.
    pub fn submit12(&mut self, event: CommandEvent12) {
        self.queue.push(event);
    }

    fn record12(&mut self, event: CommandEvent12, outcome: ArbitrationOutcome12) {
        self.journal.push(ArbitrationRecord12 {
            sequence: self.journal.len() as u64 + 1,
            event,
            outcome,
        });
    }

    /// Route one event through handler targets and the
    /// round 9 router, applying the surface's skip
    /// intervals first.
    fn route12(
        &mut self,
        event: CommandEvent12,
        player: &mut MPMusicPlayerController,
    ) -> ArbitrationOutcome12 {
        let mut targets_tried: Vec<String> = Vec::new();
        let mut chain_status: Option<HandlerStatus12> = None;
        for target in &mut self.targets {
            if !target.commands.contains(&event.command) {
                continue;
            }
            targets_tried.push(target.name.clone());
            match (target.handler)(&event) {
                HandlerStatus12::Success => {
                    chain_status = Some(HandlerStatus12::Success);
                    break;
                }
                HandlerStatus12::NoSuchContent => continue,
                other => {
                    chain_status = Some(other);
                    break;
                }
            }
        }
        if let Some(status) = chain_status {
            if status != HandlerStatus12::Success {
                // A target stopped the chain: report its
                // status without routing.
                let outcome = CommandOutcome9 {
                    command: event.command,
                    applied: false,
                    refusal: Some(Refusal9::Disabled),
                    state_after: player.playback_state(),
                    item_id_after: player.now_playing_item().map(|i| i.id),
                    position_after: player.current_playback_time(),
                    skip_outcome: None,
                    chapter_index_after: None,
                    like_state_after: None,
                    rating_after: None,
                };
                return ArbitrationOutcome12::Routed {
                    status,
                    outcome,
                    targets_tried,
                };
            }
        }
        if let Some(profile) = self.surfaces.get(&event.surface) {
            self.router
                .set_skip_intervals9(profile.skip_forward_secs, profile.skip_backward_secs);
        }
        let now = event.at;
        let outcome = match event.command {
            RemoteCommand9::Play => self.router.play9(player, now),
            RemoteCommand9::Pause => self.router.pause9(player, now),
            RemoteCommand9::TogglePlayPause => self.router.toggle_play_pause9(player, now),
            RemoteCommand9::NextTrack => self.router.next_track9(player, now),
            RemoteCommand9::PreviousTrack => self.router.previous_track9(player, now),
            RemoteCommand9::SkipForward => self.router.skip_forward9(player, now),
            RemoteCommand9::SkipBackward => self.router.skip_backward9(player, now),
            RemoteCommand9::SeekForward => self.router.begin_seek_forward9(player, now),
            RemoteCommand9::SeekBackward => self.router.begin_seek_backward9(player, now),
            RemoteCommand9::ChangePlaybackPosition => {
                self.router.change_position9(player, now, event.value.unwrap_or(f64::NAN))
            }
            RemoteCommand9::Like => self.router.like9(player, now),
            RemoteCommand9::Dislike => self.router.dislike9(player, now),
            RemoteCommand9::Rating => {
                self.router.set_rating9(player, now, event.value.unwrap_or(f64::NAN))
            }
            RemoteCommand9::Bookmark => self.router.bookmark9(player, now),
        };
        let status = handler_status12(event.command, &outcome);
        ArbitrationOutcome12::Routed {
            status,
            outcome,
            targets_tried,
        }
    }

    /// Arbitrate one event immediately (no coalescing).
    pub fn dispatch12(
        &mut self,
        event: CommandEvent12,
        player: &mut MPMusicPlayerController,
    ) -> ArbitrationOutcome12 {
        let outcome = self.arbitrate12(event, player);
        self.record12(event, outcome.clone());
        outcome
    }

    fn arbitrate12(
        &mut self,
        event: CommandEvent12,
        player: &mut MPMusicPlayerController,
    ) -> ArbitrationOutcome12 {
        let Some(profile) = self.surfaces.get(&event.surface).copied() else {
            return ArbitrationOutcome12::Refused {
                reason: ArbitrationRefusal12::UnknownSurface,
            };
        };
        // Seek ownership: presses and releases belong
        // to the surface holding the seek.
        match event.command {
            RemoteCommand9::SeekForward | RemoteCommand9::SeekBackward => {
                if let Some(owner) = self.seek_owner {
                    if owner != event.surface {
                        return ArbitrationOutcome12::Refused {
                            reason: ArbitrationRefusal12::SeekOwnedByOther { owner },
                        };
                    }
                }
            }
            _ => {}
        }
        if event.is_feedback12() && !profile.feedback && self.owner != Some(event.surface) {
            return ArbitrationOutcome12::Refused {
                reason: ArbitrationRefusal12::NotSessionOwner { owner: self.owner },
            };
        }
        let outcome = self.route12(event, player);
        if let ArbitrationOutcome12::Routed { outcome: routed, .. } = &outcome {
            if routed.applied {
                if event.is_transport12() {
                    self.owner = Some(event.surface);
                }
                match event.command {
                    RemoteCommand9::SeekForward | RemoteCommand9::SeekBackward => {
                        self.seek_owner = Some(event.surface);
                    }
                    _ => {}
                }
            }
        }
        outcome
    }

    /// Release the in-flight seek from its owning
    /// surface. Another surface's release is refused.
    pub fn end_seek12(
        &mut self,
        surface: CommandSurface12,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> ArbitrationOutcome12 {
        let event = CommandEvent12::new12(surface, RemoteCommand9::SeekForward, now);
        let outcome = match self.seek_owner {
            None => ArbitrationOutcome12::Refused {
                reason: ArbitrationRefusal12::NoSeekInFlight,
            },
            Some(owner) if owner != surface => ArbitrationOutcome12::Refused {
                reason: ArbitrationRefusal12::SeekOwnedByOther { owner },
            },
            Some(_) => {
                self.seek_owner = None;
                let routed = self.router.end_seek9(player, now);
                let status = handler_status12(routed.command, &routed);
                ArbitrationOutcome12::Routed {
                    status,
                    outcome: routed,
                    targets_tried: Vec::new(),
                }
            }
        };
        self.record12(event, outcome.clone());
        outcome
    }

    /// Flush the queue: coalesce bursts inside the
    /// coalesce window, then arbitrate what survives in
    /// submission order. Returns one outcome per
    /// submitted event, in submission order.
    pub fn flush12(
        &mut self,
        player: &mut MPMusicPlayerController,
    ) -> Vec<(CommandEvent12, ArbitrationOutcome12)> {
        let queued: Vec<CommandEvent12> = self.queue.drain(..).collect();
        let mut plan: Vec<Option<ArbitrationOutcome12>> = vec![None; queued.len()];
        let mut survivors: Vec<usize> = Vec::new();
        // Combined events (accumulated skips) arbitrate
        // in survivor order, not at plan time, so their
        // target position sees earlier survivors applied.
        let mut combined: HashMap<usize, CommandEvent12> = HashMap::new();
        // Same-category events inside the window from an
        // event's own submission time coalesce with it.
        let group = |from: usize, matches: &dyn Fn(RemoteCommand9) -> bool| -> Vec<usize> {
            queued
                .iter()
                .enumerate()
                .skip(from)
                .take_while(|(_, e)| e.at - queued[from].at <= self.coalesce_window_secs)
                .filter(|(_, e)| matches(e.command))
                .map(|(index, _)| index)
                .collect()
        };
        for i in 0..queued.len() {
            if plan[i].is_some() || survivors.contains(&i) {
                continue;
            }
            let event = queued[i];
            match event.command {
                RemoteCommand9::TogglePlayPause => {
                    let toggles = group(i, &|c| c == RemoteCommand9::TogglePlayPause);
                    if toggles.len() % 2 == 1 {
                        survivors.push(toggles[0]);
                    }
                    for index in &toggles {
                        if !survivors.contains(index) {
                            plan[*index] = Some(ArbitrationOutcome12::Coalesced {
                                into: RemoteCommand9::TogglePlayPause,
                            });
                        }
                    }
                }
                RemoteCommand9::SkipForward | RemoteCommand9::SkipBackward => {
                    let skips = group(i, &|c| c == event.command);
                    if skips.len() > 1 {
                        let profile = self
                            .surfaces
                            .get(&event.surface)
                            .copied()
                            .unwrap_or_else(|| SurfaceProfile12::standard12(event.surface));
                        let interval = if event.command == RemoteCommand9::SkipForward {
                            profile.skip_forward_secs
                        } else {
                            profile.skip_backward_secs
                        };
                        let direction = if event.command == RemoteCommand9::SkipForward {
                            1.0
                        } else {
                            -1.0
                        };
                        // The summed delta rides on the
                        // first skip's slot; the target is
                        // computed when it arbitrates.
                        combined.insert(
                            skips[0],
                            CommandEvent12::new12(
                                event.surface,
                                RemoteCommand9::ChangePlaybackPosition,
                                event.at,
                            )
                            .with_value12(direction * interval * skips.len() as f64),
                        );
                        survivors.push(skips[0]);
                        for index in &skips[1..] {
                            plan[*index] = Some(ArbitrationOutcome12::Coalesced {
                                into: RemoteCommand9::ChangePlaybackPosition,
                            });
                        }
                    } else {
                        survivors.push(i);
                    }
                }
                RemoteCommand9::ChangePlaybackPosition => {
                    let scrubs = group(i, &|c| c == RemoteCommand9::ChangePlaybackPosition);
                    survivors.push(*scrubs.last().unwrap());
                    for index in &scrubs[..scrubs.len() - 1] {
                        plan[*index] = Some(ArbitrationOutcome12::Coalesced {
                            into: RemoteCommand9::ChangePlaybackPosition,
                        });
                    }
                }
                RemoteCommand9::Play | RemoteCommand9::Pause => {
                    let pair = group(i, &|c| {
                        matches!(c, RemoteCommand9::Play | RemoteCommand9::Pause)
                    });
                    let last = *pair.last().unwrap();
                    survivors.push(last);
                    for index in &pair[..pair.len() - 1] {
                        plan[*index] = Some(ArbitrationOutcome12::Coalesced {
                            into: queued[last].command,
                        });
                    }
                }
                _ => survivors.push(i),
            }
        }
        survivors.sort();
        for index in survivors {
            let event = match combined.get(&index) {
                Some(delta_event) => {
                    let target =
                        player.current_playback_time() + delta_event.value.unwrap_or(0.0);
                    CommandEvent12::new12(
                        delta_event.surface,
                        RemoteCommand9::ChangePlaybackPosition,
                        delta_event.at,
                    )
                    .with_value12(target)
                }
                None => queued[index],
            };
            let outcome = self.arbitrate12(event, player);
            plan[index] = Some(outcome);
        }
        let mut results = Vec::new();
        for (index, event) in queued.into_iter().enumerate() {
            let outcome = plan[index].take().unwrap_or(ArbitrationOutcome12::Coalesced {
                into: event.command,
            });
            self.record12(event, outcome.clone());
            results.push((event, outcome));
        }
        results
    }

    /// Applied commands across the journal.
    pub fn applied_count12(&self) -> usize {
        self.journal
            .iter()
            .filter(|record| {
                matches!(
                    &record.outcome,
                    ArbitrationOutcome12::Routed { outcome, .. } if outcome.applied
                )
            })
            .count()
    }

    /// Commands coalescing folded away.
    pub fn coalesced_count12(&self) -> usize {
        self.journal
            .iter()
            .filter(|record| matches!(record.outcome, ArbitrationOutcome12::Coalesced { .. }))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MPMediaItem, MPMusicPlaybackState};

    fn player12(durations: &[f64]) -> MPMusicPlayerController {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(
            durations
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let mut item =
                        MPMediaItem::new(i as u64 + 1, &format!("Song {}", i + 1), "Artist", *d);
                    item.album_title = "Album".to_string();
                    item
                })
                .collect(),
        );
        player
    }

    fn arbiter12() -> CommandArbiter12 {
        let mut arbiter = CommandArbiter12::new12(RemoteRouter9::new9());
        arbiter.register_standard_surface12(CommandSurface12::LockScreen);
        arbiter.register_standard_surface12(CommandSurface12::Headphones);
        arbiter.register_standard_surface12(CommandSurface12::Watch);
        arbiter
    }

    fn event12(surface: CommandSurface12, command: RemoteCommand9, at: f64) -> CommandEvent12 {
        CommandEvent12::new12(surface, command, at)
    }

    #[test]
    fn transport_applies_and_transfers_ownership() {
        let mut player = player12(&[100.0, 100.0]);
        let mut arbiter = arbiter12();
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::Headphones, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        assert!(matches!(
            outcome,
            ArbitrationOutcome12::Routed {
                status: HandlerStatus12::Success,
                ..
            }
        ));
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        assert_eq!(arbiter.owner12(), Some(CommandSurface12::Headphones));
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Pause, 1.0),
            &mut player,
        );
        assert!(matches!(outcome, ArbitrationOutcome12::Routed { .. }));
        assert_eq!(arbiter.owner12(), Some(CommandSurface12::LockScreen));
    }

    #[test]
    fn feedback_needs_the_owner_or_a_capable_surface() {
        let mut player = player12(&[100.0]);
        let mut arbiter = arbiter12();
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        // Headphones have no feedback capability and do
        // not own the session.
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::Headphones, RemoteCommand9::Like, 1.0),
            &mut player,
        );
        assert_eq!(
            outcome,
            ArbitrationOutcome12::Refused {
                reason: ArbitrationRefusal12::NotSessionOwner {
                    owner: Some(CommandSurface12::LockScreen),
                },
            }
        );
        // The watch is feedback-capable: it may like
        // without owning.
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::Watch, RemoteCommand9::Like, 2.0),
            &mut player,
        );
        assert!(matches!(outcome, ArbitrationOutcome12::Routed { .. }));
        assert_eq!(arbiter.router12().like_state9(1), crate::round9::LikeState9::Liked);
        // Ownership transfers to headphones; now its
        // feedback applies too.
        arbiter.dispatch12(
            event12(CommandSurface12::Headphones, RemoteCommand9::Pause, 3.0),
            &mut player,
        );
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::Headphones, RemoteCommand9::Bookmark, 4.0),
            &mut player,
        );
        assert!(matches!(outcome, ArbitrationOutcome12::Routed { .. }));
    }

    #[test]
    fn seek_belongs_to_its_surface() {
        let mut player = player12(&[100.0]);
        let mut arbiter = arbiter12();
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        player.seek_to_time(50.0).unwrap();
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::SeekForward, 1.0),
            &mut player,
        );
        assert!(matches!(outcome, ArbitrationOutcome12::Routed { .. }));
        assert_eq!(arbiter.seek_owner12(), Some(CommandSurface12::LockScreen));
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::Watch, RemoteCommand9::SeekBackward, 1.5),
            &mut player,
        );
        assert_eq!(
            outcome,
            ArbitrationOutcome12::Refused {
                reason: ArbitrationRefusal12::SeekOwnedByOther {
                    owner: CommandSurface12::LockScreen,
                },
            }
        );
        let outcome = arbiter.end_seek12(CommandSurface12::Watch, &mut player, 2.0);
        assert!(matches!(outcome, ArbitrationOutcome12::Refused { .. }));
        let outcome = arbiter.end_seek12(CommandSurface12::LockScreen, &mut player, 2.0);
        assert!(matches!(outcome, ArbitrationOutcome12::Routed { .. }));
        assert_eq!(arbiter.seek_owner12(), None);
        // A second release has nothing to release.
        let outcome = arbiter.end_seek12(CommandSurface12::LockScreen, &mut player, 3.0);
        assert_eq!(
            outcome,
            ArbitrationOutcome12::Refused {
                reason: ArbitrationRefusal12::NoSeekInFlight,
            }
        );
    }

    #[test]
    fn toggle_bursts_collapse_to_parity() {
        let mut player = player12(&[100.0]);
        let mut arbiter = arbiter12();
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        // Two toggles inside the window: net nothing.
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::TogglePlayPause, 1.0));
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::TogglePlayPause, 1.1));
        let results = arbiter.flush12(&mut player);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        assert!(results
            .iter()
            .all(|(_, o)| matches!(o, ArbitrationOutcome12::Coalesced { .. })));
        // Three toggles: one applies.
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::TogglePlayPause, 2.0));
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::TogglePlayPause, 2.1));
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::TogglePlayPause, 2.2));
        arbiter.flush12(&mut player);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Paused);
        assert_eq!(arbiter.coalesced_count12(), 4);
    }

    #[test]
    fn repeated_skips_accumulate_into_one_seek() {
        let mut player = player12(&[200.0]);
        let mut arbiter = arbiter12();
        arbiter.dispatch12(
            event12(CommandSurface12::Headphones, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        // Headphones skip 30 s; three presses = 90 s.
        for i in 0..3 {
            arbiter.submit12(event12(
                CommandSurface12::Headphones,
                RemoteCommand9::SkipForward,
                1.0 + i as f64 * 0.1,
            ));
        }
        let results = arbiter.flush12(&mut player);
        assert_eq!(player.current_playback_time(), 90.0);
        assert!(matches!(results[0].1, ArbitrationOutcome12::Routed { .. }));
        assert!(matches!(results[1].1, ArbitrationOutcome12::Coalesced { .. }));
        assert!(matches!(results[2].1, ArbitrationOutcome12::Coalesced { .. }));
    }

    #[test]
    fn scrubs_and_play_pause_pairs_keep_the_last() {
        let mut player = player12(&[200.0]);
        let mut arbiter = arbiter12();
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        arbiter.submit12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::ChangePlaybackPosition, 1.0)
                .with_value12(10.0),
        );
        arbiter.submit12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::ChangePlaybackPosition, 1.1)
                .with_value12(40.0),
        );
        arbiter.submit12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::ChangePlaybackPosition, 1.2)
                .with_value12(25.0),
        );
        arbiter.flush12(&mut player);
        assert_eq!(player.current_playback_time(), 25.0);
        // Play then Pause inside the window: Pause wins.
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 2.0));
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::Pause, 2.1));
        arbiter.flush12(&mut player);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Paused);
    }

    #[test]
    fn track_skips_never_coalesce() {
        let mut player = player12(&[100.0, 100.0, 100.0]);
        let mut arbiter = arbiter12();
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::NextTrack, 1.0));
        arbiter.submit12(event12(CommandSurface12::LockScreen, RemoteCommand9::NextTrack, 1.1));
        let results = arbiter.flush12(&mut player);
        assert!(results
            .iter()
            .all(|(_, o)| matches!(o, ArbitrationOutcome12::Routed { .. })));
        assert_eq!(player.now_playing_item().unwrap().id, 3);
    }

    #[test]
    fn handler_targets_run_in_priority_order() {
        let mut player = player12(&[100.0, 100.0]);
        let mut arbiter = arbiter12();
        arbiter.register_target12(
            "low",
            1,
            vec![RemoteCommand9::NextTrack],
            Box::new(|_| HandlerStatus12::Success),
        );
        arbiter.register_target12(
            "high",
            10,
            vec![RemoteCommand9::NextTrack],
            Box::new(|_| HandlerStatus12::NoSuchContent),
        );
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::NextTrack, 1.0),
            &mut player,
        );
        match outcome {
            ArbitrationOutcome12::Routed {
                status,
                targets_tried,
                ..
            } => {
                assert_eq!(status, HandlerStatus12::Success);
                assert_eq!(targets_tried, vec!["high".to_string(), "low".to_string()]);
            }
            other => panic!("expected routed, got {other:?}"),
        }
        assert_eq!(player.now_playing_item().unwrap().id, 2);
    }

    #[test]
    fn a_target_can_stop_the_chain() {
        let mut player = player12(&[100.0, 100.0]);
        let mut arbiter = arbiter12();
        arbiter.register_target12(
            "guard",
            5,
            vec![RemoteCommand9::NextTrack],
            Box::new(|_| HandlerStatus12::CommandFailed),
        );
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::NextTrack, 1.0),
            &mut player,
        );
        assert!(matches!(
            outcome,
            ArbitrationOutcome12::Routed {
                status: HandlerStatus12::CommandFailed,
                ..
            }
        ));
        assert_eq!(player.now_playing_item().unwrap().id, 1);
    }

    #[test]
    fn statuses_map_refusals_for_the_asking_surface() {
        let mut player = player12(&[100.0]);
        let mut arbiter = arbiter12();
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        // Next past the only track: NoSuchContent.
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::NextTrack, 1.0),
            &mut player,
        );
        assert!(matches!(
            outcome,
            ArbitrationOutcome12::Routed {
                status: HandlerStatus12::NoSuchContent,
                ..
            }
        ));
        // An invalid rating: CommandFailed.
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Rating, 2.0)
                .with_value12(f64::NAN),
            &mut player,
        );
        assert!(matches!(
            outcome,
            ArbitrationOutcome12::Routed {
                status: HandlerStatus12::CommandFailed,
                ..
            }
        ));
        // No queue at all: NoActionableNowPlayingItem.
        let mut empty = MPMusicPlayerController::application_music_player();
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 3.0),
            &mut empty,
        );
        assert!(matches!(
            outcome,
            ArbitrationOutcome12::Routed {
                status: HandlerStatus12::NoActionableNowPlayingItem,
                ..
            }
        ));
    }

    #[test]
    fn unknown_surfaces_and_session_activation() {
        let mut player = player12(&[100.0]);
        let mut arbiter = arbiter12();
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::CarPlay, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        assert_eq!(
            outcome,
            ArbitrationOutcome12::Refused {
                reason: ArbitrationRefusal12::UnknownSurface,
            }
        );
        assert!(!arbiter.activate_session12(CommandSurface12::CarPlay));
        arbiter.register_standard_surface12(CommandSurface12::CarPlay);
        assert!(arbiter.activate_session12(CommandSurface12::CarPlay));
        assert_eq!(arbiter.owner12(), Some(CommandSurface12::CarPlay));
        let outcome = arbiter.dispatch12(
            event12(CommandSurface12::CarPlay, RemoteCommand9::Play, 1.0),
            &mut player,
        );
        assert!(matches!(outcome, ArbitrationOutcome12::Routed { .. }));
        assert_eq!(arbiter.applied_count12(), 1);
        assert_eq!(arbiter.journal12().len(), 2);
    }

    #[test]
    fn surface_skip_intervals_apply_per_surface() {
        let mut player = player12(&[200.0]);
        let mut arbiter = arbiter12();
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::Play, 0.0),
            &mut player,
        );
        // Lock screen skips 15 s.
        arbiter.dispatch12(
            event12(CommandSurface12::LockScreen, RemoteCommand9::SkipForward, 1.0),
            &mut player,
        );
        assert_eq!(player.current_playback_time(), 15.0);
        // Headphones skip 30 s.
        arbiter.dispatch12(
            event12(CommandSurface12::Headphones, RemoteCommand9::SkipForward, 2.0),
            &mut player,
        );
        assert_eq!(player.current_playback_time(), 45.0);
        assert_eq!(arbiter.router12().skip_intervals9(), (30.0, 30.0));
    }
}
