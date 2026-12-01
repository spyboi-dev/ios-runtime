//! GameCenter: local player auth, leaderboards, achievements.
//!
//! Scores and achievements live in memory; there is no server.
//! The clock is caller-controlled so score dates are
//! deterministic. Submitting a score or reporting an
//! achievement before authentication is a typed error.

use crate::FrameworkError;
use std::collections::HashMap;

/// The local player.
#[derive(Debug, Clone, PartialEq)]
pub struct GKLocalPlayer {
    pub game_player_id: String,
    pub alias: String,
    pub authenticated: bool,
}

impl GKLocalPlayer {
    pub fn new() -> Self {
        Self {
            game_player_id: "player-1".to_string(),
            alias: "Player".to_string(),
            authenticated: false,
        }
    }

    pub fn authenticate(&mut self) {
        self.authenticated = true;
    }

    pub fn is_authenticated(&self) -> bool {
        self.authenticated
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GKScore {
    pub player_id: String,
    pub value: i64,
    /// Seconds since 1970, on the caller-controlled clock.
    pub date: f64,
    pub leaderboard_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GKLeaderboard {
    pub id: String,
    pub title: String,
    pub scores: Vec<GKScore>,
}

impl GKLeaderboard {
    pub fn new(id: &str, title: &str) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            scores: Vec::new(),
        }
    }

    /// Top `n` scores, highest first.
    pub fn top_scores(&self, n: usize) -> Vec<&GKScore> {
        let mut scores: Vec<&GKScore> = self.scores.iter().collect();
        scores.sort_by(|a, b| b.value.cmp(&a.value));
        scores.truncate(n);
        scores
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GKAchievement {
    pub id: String,
    pub percent_complete: f64,
    pub completed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GKGameCenterViewState {
    Default,
    Leaderboards,
    Achievements,
    Challenges,
}

/// `GKGameCenterViewController`: which Game Center screen is up.
#[derive(Debug, Clone, PartialEq)]
pub struct GKGameCenterViewController {
    pub view_state: GKGameCenterViewState,
    pub leaderboard_id: Option<String>,
}

impl GKGameCenterViewController {
    pub fn new() -> Self {
        Self {
            view_state: GKGameCenterViewState::Default,
            leaderboard_id: None,
        }
    }

    pub fn show_leaderboard(&mut self, leaderboard_id: &str) {
        self.view_state = GKGameCenterViewState::Leaderboards;
        self.leaderboard_id = Some(leaderboard_id.to_string());
    }

    pub fn show_achievements(&mut self) {
        self.view_state = GKGameCenterViewState::Achievements;
        self.leaderboard_id = None;
    }

    pub fn dismiss(&mut self) {
        self.view_state = GKGameCenterViewState::Default;
        self.leaderboard_id = None;
    }
}

/// Game Center state: local player, leaderboards, achievements.
#[derive(Debug)]
pub struct GKGameCenter {
    local_player: GKLocalPlayer,
    leaderboards: HashMap<String, GKLeaderboard>,
    achievements: HashMap<String, GKAchievement>,
    clock: f64,
}

impl GKGameCenter {
    pub fn new() -> Self {
        Self {
            local_player: GKLocalPlayer::new(),
            leaderboards: HashMap::new(),
            achievements: HashMap::new(),
            clock: 0.0,
        }
    }

    pub fn authenticate_local_player(&mut self) {
        self.local_player.authenticate();
    }

    pub fn local_player(&self) -> &GKLocalPlayer {
        &self.local_player
    }

    pub fn advance_time(&mut self, dt: f64) {
        self.clock += dt;
    }

    fn require_auth(&self) -> Result<(), FrameworkError> {
        if !self.local_player.authenticated {
            return Err(FrameworkError::NotAuthorized(
                "local player is not authenticated".to_string(),
            ));
        }
        Ok(())
    }

    pub fn submit_score(&mut self, leaderboard_id: &str, value: i64) -> Result<(), FrameworkError> {
        self.require_auth()?;
        let board = self
            .leaderboards
            .entry(leaderboard_id.to_string())
            .or_insert_with(|| GKLeaderboard::new(leaderboard_id, leaderboard_id));
        board.scores.push(GKScore {
            player_id: self.local_player.game_player_id.clone(),
            value,
            date: self.clock,
            leaderboard_id: leaderboard_id.to_string(),
        });
        Ok(())
    }

    pub fn leaderboard(&self, id: &str) -> Option<&GKLeaderboard> {
        self.leaderboards.get(id)
    }

    pub fn top_scores(
        &self,
        leaderboard_id: &str,
        n: usize,
    ) -> Result<Vec<&GKScore>, FrameworkError> {
        match self.leaderboards.get(leaderboard_id) {
            Some(board) => Ok(board.top_scores(n)),
            None => Err(FrameworkError::NotFound(format!(
                "leaderboard {leaderboard_id} not found"
            ))),
        }
    }

    /// Report progress on an achievement. 100 percent completes
    /// it. Progress never moves backwards.
    pub fn report_achievement(
        &mut self,
        id: &str,
        percent: f64,
    ) -> Result<(), FrameworkError> {
        self.require_auth()?;
        if !(0.0..=100.0).contains(&percent) {
            return Err(FrameworkError::Invalid(format!(
                "achievement percent {percent} is out of range"
            )));
        }
        let achievement = self.achievements.entry(id.to_string()).or_insert(
            GKAchievement {
                id: id.to_string(),
                percent_complete: 0.0,
                completed: false,
            },
        );
        if percent > achievement.percent_complete {
            achievement.percent_complete = percent;
        }
        if achievement.percent_complete >= 100.0 {
            achievement.completed = true;
        }
        Ok(())
    }

    pub fn achievement(&self, id: &str) -> Option<&GKAchievement> {
        self.achievements.get(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submit_before_auth_is_not_authorized() {
        let mut gc = GKGameCenter::new();
        assert!(gc.submit_score("board", 10).is_err());
        assert!(gc.report_achievement("first-win", 100.0).is_err());
        gc.authenticate_local_player();
        assert!(gc.local_player().is_authenticated());
    }

    #[test]
    fn scores_sort_highest_first() {
        let mut gc = GKGameCenter::new();
        gc.authenticate_local_player();
        gc.submit_score("board", 21).unwrap();
        gc.submit_score("board", 42).unwrap();
        gc.submit_score("board", 7).unwrap();
        let top = gc.top_scores("board", 2).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].value, 42);
        assert_eq!(top[1].value, 21);
        assert_eq!(gc.leaderboard("board").unwrap().scores.len(), 3);
        assert!(gc.top_scores("missing-board", 1).is_err());
    }

    #[test]
    fn achievements_complete_at_100_percent() {
        let mut gc = GKGameCenter::new();
        gc.authenticate_local_player();
        gc.report_achievement("first-win", 50.0).unwrap();
        let ach = gc.achievement("first-win").unwrap();
        assert!(!ach.completed);
        assert_eq!(ach.percent_complete, 50.0);
        gc.report_achievement("first-win", 25.0).unwrap();
        assert_eq!(gc.achievement("first-win").unwrap().percent_complete, 50.0);
        gc.report_achievement("first-win", 100.0).unwrap();
        assert!(gc.achievement("first-win").unwrap().completed);
        assert!(gc.report_achievement("bad", 150.0).is_err());
    }

    #[test]
    fn view_controller_state_transitions() {
        let mut vc = GKGameCenterViewController::new();
        assert_eq!(vc.view_state, GKGameCenterViewState::Default);
        vc.show_leaderboard("board");
        assert_eq!(vc.view_state, GKGameCenterViewState::Leaderboards);
        assert_eq!(vc.leaderboard_id.as_deref(), Some("board"));
        vc.show_achievements();
        assert_eq!(vc.view_state, GKGameCenterViewState::Achievements);
        assert_eq!(vc.leaderboard_id, None);
        vc.dismiss();
        assert_eq!(vc.view_state, GKGameCenterViewState::Default);
    }
}
