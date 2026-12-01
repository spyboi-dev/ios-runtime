//! CarPlay: templates and navigation.
//!
//! A scene holds a stack of templates and an optional
//! navigation session. Pushing a template shows it; popping
//! returns to the one below. A navigation session walks its
//! maneuvers in order and ends past the last one. There is no
//! car here; the scene is the record of what the app asked
//! CarPlay to show.

/// CarPlay template kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CPTemplateKind {
    List,
    TabBar,
    Grid,
    Map,
    Information,
    Alert,
    VoiceControl,
    Search,
    NowPlaying,
}

/// One template: its kind, a title, and its rows (list/grid
/// items, or map annotations, depending on kind).
#[derive(Debug, Clone)]
pub struct CPTemplate {
    pub kind: CPTemplateKind,
    pub title: String,
    pub items: Vec<String>,
}

impl CPTemplate {
    pub fn new(kind: CPTemplateKind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            items: Vec::new(),
        }
    }
}

/// One navigation maneuver: an instruction and the distance
/// to drive before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CPManeuver {
    pub instruction: String,
    pub distance_meters: u64,
}

/// A navigation session: destination, maneuvers in order, the
/// current one, the arrival estimate, and whether it is active.
#[derive(Debug, Clone)]
pub struct CPNavigationSession {
    pub destination: String,
    pub maneuvers: Vec<CPManeuver>,
    pub current_maneuver: usize,
    pub arrival_minutes: u32,
    pub active: bool,
}

/// A CarPlay scene: a stack of templates and an optional
/// navigation session.
#[derive(Debug, Default)]
pub struct CarPlayScene {
    pub templates: Vec<CPTemplate>,
    pub navigation: Option<CPNavigationSession>,
}

impl CarPlayScene {
    pub fn new() -> Self {
        Self::default()
    }

    /// Show a template on top of the stack.
    pub fn push_template(&mut self, template: CPTemplate) {
        self.templates.push(template);
    }

    /// Remove the top template and return it. None when the
    /// stack is empty.
    pub fn pop_template(&mut self) -> Option<CPTemplate> {
        self.templates.pop()
    }

    pub fn top_template(&self) -> Option<&CPTemplate> {
        self.templates.last()
    }

    /// Start navigation to `destination` with `maneuvers` in
    /// order and an arrival estimate in minutes.
    pub fn start_navigation(
        &mut self,
        destination: &str,
        maneuvers: Vec<CPManeuver>,
        arrival_minutes: u32,
    ) {
        self.navigation = Some(CPNavigationSession {
            destination: destination.to_string(),
            maneuvers,
            current_maneuver: 0,
            arrival_minutes,
            active: true,
        });
    }

    /// Advance to the next maneuver and return it. Past the last
    /// maneuver the session ends and None comes back.
    pub fn advance_maneuver(&mut self) -> Option<CPManeuver> {
        let session = self.navigation.as_mut()?;
        if !session.active {
            return None;
        }
        let next = session.maneuvers.get(session.current_maneuver).cloned();
        match next {
            Some(maneuver) => {
                session.current_maneuver += 1;
                if session.current_maneuver >= session.maneuvers.len() {
                    session.active = false;
                }
                Some(maneuver)
            }
            None => {
                session.active = false;
                None
            }
        }
    }

    pub fn end_navigation(&mut self) {
        if let Some(session) = self.navigation.as_mut() {
            session.active = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_stack_push_pop() {
        let mut scene = CarPlayScene::new();
        assert!(scene.top_template().is_none());
        assert!(scene.pop_template().is_none());
        let mut list = CPTemplate::new(CPTemplateKind::List, "Library");
        list.items = vec!["A".to_string(), "B".to_string()];
        scene.push_template(list);
        scene.push_template(CPTemplate::new(CPTemplateKind::Map, "Map"));
        assert_eq!(scene.top_template().unwrap().kind, CPTemplateKind::Map);
        assert_eq!(scene.pop_template().unwrap().kind, CPTemplateKind::Map);
        assert_eq!(scene.top_template().unwrap().kind, CPTemplateKind::List);
        assert_eq!(scene.top_template().unwrap().items.len(), 2);
        scene.pop_template();
        assert!(scene.top_template().is_none());
    }

    #[test]
    fn navigation_walks_maneuvers_then_ends() {
        let mut scene = CarPlayScene::new();
        assert!(scene.advance_maneuver().is_none());
        scene.start_navigation(
            "Home",
            vec![
                CPManeuver {
                    instruction: "Turn left".to_string(),
                    distance_meters: 200,
                },
                CPManeuver {
                    instruction: "Arrive".to_string(),
                    distance_meters: 0,
                },
            ],
            12,
        );
        let session = scene.navigation.as_ref().unwrap();
        assert_eq!(session.destination, "Home");
        assert_eq!(session.arrival_minutes, 12);
        assert!(session.active);
        assert_eq!(
            scene.advance_maneuver().unwrap().instruction,
            "Turn left"
        );
        assert_eq!(scene.advance_maneuver().unwrap().instruction, "Arrive");
        assert!(!scene.navigation.as_ref().unwrap().active);
        assert!(scene.advance_maneuver().is_none());
        scene.start_navigation("Work", Vec::new(), 5);
        scene.end_navigation();
        assert!(!scene.navigation.as_ref().unwrap().active);
    }
}
