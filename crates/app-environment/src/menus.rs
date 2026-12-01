//! UIMenu, UIAction, and UICommand.
//!
//! Milestone 53. Menus are trees of elements: actions the user
//! can invoke, commands that carry an action name, and nested
//! menus. An action records how many times it was invoked and
//! runs its handler when it has one; a menu finds and invokes
//! an action by title, recursing into nested menus. Nothing
//! here draws: the tree shape and the invocation counts are
//! what is tested.

use std::sync::Arc;

/// On, off, or mixed, matching `UIMenuElement.State`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuElementState {
    Off,
    On,
    Mixed,
}

/// Attributes an action can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActionAttributes {
    pub destructive: bool,
    pub disabled: bool,
    pub hidden: bool,
}

/// One menu action. `invoke` counts the invocation and runs the
/// handler when one was attached; a disabled action refuses.
#[derive(Clone)]
pub struct UIAction {
    pub identifier: String,
    pub title: String,
    pub image: Option<String>,
    pub state: MenuElementState,
    pub attributes: ActionAttributes,
    pub invoke_count: usize,
    handler: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for UIAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UIAction")
            .field("identifier", &self.identifier)
            .field("title", &self.title)
            .field("state", &self.state)
            .field("invoke_count", &self.invoke_count)
            .finish()
    }
}

impl UIAction {
    pub fn new(title: impl Into<String>) -> Self {
        let title = title.into();
        Self {
            identifier: title.clone(),
            title,
            image: None,
            state: MenuElementState::Off,
            attributes: ActionAttributes::default(),
            invoke_count: 0,
            handler: None,
        }
    }

    pub fn with_identifier(mut self, identifier: impl Into<String>) -> Self {
        self.identifier = identifier.into();
        self
    }

    pub fn with_image(mut self, image: impl Into<String>) -> Self {
        self.image = Some(image.into());
        self
    }

    pub fn with_state(mut self, state: MenuElementState) -> Self {
        self.state = state;
        self
    }

    pub fn destructive(mut self) -> Self {
        self.attributes.destructive = true;
        self
    }

    pub fn disabled(mut self) -> Self {
        self.attributes.disabled = true;
        self
    }

    pub fn with_handler<F>(mut self, handler: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.handler = Some(Arc::new(handler));
        self
    }

    /// Invoke the action. Disabled actions return false and do
    /// not count; everything else counts and runs the handler.
    pub fn invoke(&mut self) -> bool {
        if self.attributes.disabled {
            return false;
        }
        self.invoke_count += 1;
        if let Some(handler) = &self.handler {
            handler();
        }
        true
    }
}

/// A command: an action name plus a property list, as in
/// `UICommand`. It carries no handler of its own; the responder
/// chain would run `action`.
#[derive(Debug, Clone)]
pub struct UICommand {
    pub title: String,
    pub action: String,
    pub image: Option<String>,
    pub property_list: Vec<(String, String)>,
    pub alternate: bool,
}

impl UICommand {
    pub fn new(title: impl Into<String>, action: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            action: action.into(),
            image: None,
            property_list: Vec::new(),
            alternate: false,
        }
    }

    pub fn with_property(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.property_list.push((key.into(), value.into()));
        self
    }

    pub fn property(&self, key: &str) -> Option<&str> {
        self.property_list
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// One element of a menu.
#[derive(Debug, Clone)]
pub enum UIMenuElement {
    Action(UIAction),
    Command(UICommand),
    Menu(Box<UIMenu>),
}

impl UIMenuElement {
    pub fn title(&self) -> &str {
        match self {
            Self::Action(a) => &a.title,
            Self::Command(c) => &c.title,
            Self::Menu(m) => &m.title,
        }
    }

    pub fn is_action(&self) -> bool {
        matches!(self, Self::Action(_))
    }
}

/// Display options for a menu, matching `UIMenu.Options`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MenuOptions {
    pub display_inline: bool,
    pub destructive: bool,
}

/// A menu: a title and an ordered list of child elements.
#[derive(Debug, Clone, Default)]
pub struct UIMenu {
    pub title: String,
    pub identifier: String,
    pub children: Vec<UIMenuElement>,
    pub options: MenuOptions,
}

impl UIMenu {
    pub fn new(title: impl Into<String>, children: Vec<UIMenuElement>) -> Self {
        let title = title.into();
        Self {
            identifier: title.clone(),
            title,
            children,
            options: MenuOptions::default(),
        }
    }

    pub fn with_identifier(mut self, identifier: impl Into<String>) -> Self {
        self.identifier = identifier.into();
        self
    }

    pub fn with_options(mut self, options: MenuOptions) -> Self {
        self.options = options;
        self
    }

    pub fn child_count(&self) -> usize {
        self.children.len()
    }

    pub fn action_count(&self) -> usize {
        self.children
            .iter()
            .map(|c| match c {
                UIMenuElement::Action(_) => 1,
                UIMenuElement::Command(_) => 0,
                UIMenuElement::Menu(m) => m.action_count(),
            })
            .sum()
    }

    /// Find an action by title, recursing into nested menus.
    pub fn find_action(&self, title: &str) -> Option<&UIAction> {
        for child in &self.children {
            match child {
                UIMenuElement::Action(a) if a.title == title => return Some(a),
                UIMenuElement::Menu(m) => {
                    if let Some(a) = m.find_action(title) {
                        return Some(a);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Invoke an action by title, recursing into nested menus.
    /// Returns false when no action with that title exists or
    /// the action is disabled.
    pub fn invoke_action(&mut self, title: &str) -> bool {
        for child in &mut self.children {
            match child {
                UIMenuElement::Action(a) if a.title == title => return a.invoke(),
                UIMenuElement::Menu(m) => {
                    if m.find_action(title).is_some() {
                        return m.invoke_action(title);
                    }
                }
                _ => {}
            }
        }
        false
    }

    pub fn titles(&self) -> Vec<&str> {
        self.children.iter().map(|c| c.title()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn action_invokes_handler_and_counts() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls2 = Arc::clone(&calls);
        let mut action = UIAction::new("Share")
            .with_identifier("share")
            .with_handler(move || {
                calls2.fetch_add(1, Ordering::SeqCst);
            });
        assert!(action.invoke());
        assert!(action.invoke());
        assert_eq!(action.invoke_count, 2);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn disabled_action_refuses_and_does_not_count() {
        let mut action = UIAction::new("Delete").destructive().disabled();
        assert!(!action.invoke());
        assert_eq!(action.invoke_count, 0);
        assert!(action.attributes.destructive);
    }

    #[test]
    fn menu_finds_and_invokes_nested_actions() {
        let mut menu = UIMenu::new(
            "Root",
            vec![
                UIMenuElement::Action(UIAction::new("Open")),
                UIMenuElement::Menu(Box::new(UIMenu::new(
                    "More",
                    vec![
                        UIMenuElement::Action(UIAction::new("Duplicate")),
                        UIMenuElement::Command(UICommand::new("Print", "print:")),
                    ],
                ))),
            ],
        );
        assert_eq!(menu.action_count(), 2);
        assert_eq!(menu.titles(), vec!["Open", "More"]);
        assert!(menu.invoke_action("Duplicate"));
        assert!(menu.invoke_action("Open"));
        assert!(!menu.invoke_action("Print"));
        assert!(!menu.invoke_action("Missing"));
        assert_eq!(menu.find_action("Duplicate").unwrap().invoke_count, 1);
        assert_eq!(menu.find_action("Open").unwrap().invoke_count, 1);
    }

    #[test]
    fn command_carries_action_and_properties() {
        let command = UICommand::new("Bold", "toggleBoldface:")
            .with_property("shortcut", "cmd+b");
        assert_eq!(command.action, "toggleBoldface:");
        assert_eq!(command.property("shortcut"), Some("cmd+b"));
        assert_eq!(command.property("missing"), None);
    }

    #[test]
    fn menu_options_display_inline() {
        let menu = UIMenu::new("Inline", vec![]).with_options(MenuOptions {
            display_inline: true,
            destructive: false,
        });
        assert!(menu.options.display_inline);
        assert_eq!(menu.child_count(), 0);
    }
}
