//! UIKit round 12: activity sheets, activity items, and drag
//! and drop sessions. These are backed by real Rust state: an
//! action sheet records which button was chosen, an activity
//! records whether it ran, and drag/drop sessions carry their
//! items through. No real share target, app, or drag session is
//! contacted.

use super::{UIAction, UIKitError, ViewId};

/// A button style in an action sheet, matching
/// UIAlertActionStyle (deprecated UIActionSheet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionSheetButtonStyle {
    Default,
    Destructive,
    Cancel,
}

/// One button in an action sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionSheetButton {
    pub title: String,
    pub style: ActionSheetButtonStyle,
}

/// An action sheet (deprecated `UIActionSheet`): a list of
/// buttons, one of them cancel, one optionally destructive.
/// Presenting shows it; choosing a button records the choice
/// and dismisses it.
#[derive(Debug, Clone)]
pub struct UIActionSheet {
    pub title: Option<String>,
    pub buttons: Vec<ActionSheetButton>,
    pub presented: bool,
    pub chosen: Option<usize>,
}

impl UIActionSheet {
    pub fn new(title: Option<&str>) -> Self {
        Self {
            title: title.map(str::to_string),
            buttons: Vec::new(),
            presented: false,
            chosen: None,
        }
    }

    pub fn add_button(&mut self, title: &str, style: ActionSheetButtonStyle) {
        self.buttons.push(ActionSheetButton {
            title: title.to_string(),
            style,
        });
    }

    /// The index of the cancel button, if one was added.
    pub fn cancel_button_index(&self) -> Option<usize> {
        self.buttons
            .iter()
            .position(|b| b.style == ActionSheetButtonStyle::Cancel)
    }

    /// The index of the destructive button, if one was added.
    pub fn destructive_button_index(&self) -> Option<usize> {
        self.buttons
            .iter()
            .position(|b| b.style == ActionSheetButtonStyle::Destructive)
    }

    pub fn present(&mut self) {
        self.presented = true;
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
    }

    /// Choose a button by index. Returns its title, records the
    /// choice, and dismisses the sheet.
    pub fn choose(&mut self, index: usize) -> Result<String, UIKitError> {
        let button = self.buttons.get(index).ok_or_else(|| {
            UIKitError::InvalidState(format!(
                "action sheet button {index} is out of range for {} buttons",
                self.buttons.len()
            ))
        })?;
        let title = button.title.clone();
        self.chosen = Some(index);
        self.presented = false;
        Ok(title)
    }

    /// The chosen button's title, if one was chosen.
    pub fn chosen_title(&self) -> Option<&str> {
        self.chosen
            .and_then(|i| self.buttons.get(i))
            .map(|b| b.title.as_str())
    }
}

/// An item provider for a share sheet: a placeholder item shown
/// before the real item is ready, then the item itself.
#[derive(Debug, Clone)]
pub struct UIActivityItemProvider {
    pub placeholder_item: String,
    pub item: String,
    pub activity_type: Option<String>,
}

impl UIActivityItemProvider {
    pub fn new(placeholder_item: &str, item: &str) -> Self {
        Self {
            placeholder_item: placeholder_item.to_string(),
            item: item.to_string(),
            activity_type: None,
        }
    }

    pub fn placeholder(&self) -> &str {
        &self.placeholder_item
    }

    /// The item for the share. In the real class this is
    /// computed lazily; here the item is already known.
    pub fn item(&self) -> &str {
        &self.item
    }
}

/// An item source for a share sheet: one item per activity
/// type, falling back to the default item for types with no
/// specific item.
#[derive(Debug, Clone, Default)]
pub struct UIActivityItemSource {
    pub default_item: String,
    pub items_by_activity_type: std::collections::HashMap<String, String>,
}

impl UIActivityItemSource {
    pub fn new(default_item: &str) -> Self {
        Self {
            default_item: default_item.to_string(),
            items_by_activity_type: std::collections::HashMap::new(),
        }
    }

    pub fn set_item_for_activity_type(&mut self, activity_type: &str, item: &str) {
        self.items_by_activity_type
            .insert(activity_type.to_string(), item.to_string());
    }

    pub fn placeholder_item(&self) -> &str {
        &self.default_item
    }

    pub fn item_for_activity_type(&self, activity_type: &str) -> &str {
        self.items_by_activity_type
            .get(activity_type)
            .unwrap_or(&self.default_item)
    }
}

/// A share activity: it can run when it is able to perform
/// with the items, prepares, performs, and finishes with a
/// completed flag.
#[derive(Debug, Clone)]
pub struct UIActivity {
    pub activity_type: String,
    pub title: String,
    pub can_perform: bool,
    pub prepared: bool,
    pub performed: bool,
    pub finished: Option<bool>,
}

impl UIActivity {
    pub fn new(activity_type: &str, title: &str) -> Self {
        Self {
            activity_type: activity_type.to_string(),
            title: title.to_string(),
            can_perform: true,
            prepared: false,
            performed: false,
            finished: None,
        }
    }

    /// Whether this activity can run with `items`: it must be
    /// able to perform and the item list must not be empty.
    pub fn can_perform_with_items(&self, items: &[String]) -> bool {
        self.can_perform && !items.is_empty()
    }

    pub fn prepare(&mut self) {
        self.prepared = true;
    }

    /// Perform the activity. Requires `prepare` first.
    pub fn perform(&mut self) -> Result<(), UIKitError> {
        if !self.prepared {
            return Err(UIKitError::InvalidState(
                "activity must be prepared before it performs".to_string(),
            ));
        }
        self.performed = true;
        Ok(())
    }

    pub fn activity_did_finish(&mut self, completed: bool) {
        self.finished = Some(completed);
    }
}

/// An item provider for a pasteboard item: one item per type
/// identifier (UTI), e.g. "public.plain-text".
#[derive(Debug, Clone, Default)]
pub struct UIPasteboardItemProvider {
    pub items: std::collections::HashMap<String, String>,
}

impl UIPasteboardItemProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_item(&mut self, type_identifier: &str, item: &str) {
        self.items
            .insert(type_identifier.to_string(), item.to_string());
    }

    pub fn item_for_type(&self, type_identifier: &str) -> Option<&str> {
        self.items.get(type_identifier).map(String::as_str)
    }

    pub fn has_item_for_type(&self, type_identifier: &str) -> bool {
        self.items.contains_key(type_identifier)
    }

    /// The type identifiers this provider has items for, sorted.
    pub fn type_identifiers(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.items.keys().cloned().collect();
        ids.sort();
        ids
    }
}

/// A provider of context menu actions: it returns its actions
/// for a location, and can merge them with a suggested list,
/// keeping the first action for each identifier.
#[derive(Debug, Clone, Default)]
pub struct UIContextMenuActionProvider {
    pub actions: Vec<UIAction>,
}

impl UIContextMenuActionProvider {
    pub fn new(actions: Vec<UIAction>) -> Self {
        Self { actions }
    }

    /// The actions for a tap at (`x`, `y`). The location is
    /// recorded in the call but does not filter actions here.
    pub fn actions_for_location(&self, _x: f32, _y: f32) -> Vec<UIAction> {
        self.actions.clone()
    }

    /// Merge `suggested` with this provider's actions, keeping
    /// the first action for each identifier.
    pub fn menu_with_suggested_actions(&self, suggested: &[UIAction]) -> Vec<UIAction> {
        let mut out: Vec<UIAction> = Vec::new();
        for action in suggested.iter().chain(self.actions.iter()) {
            if !out.iter().any(|a| a.identifier == action.identifier) {
                out.push(action.clone());
            }
        }
        out
    }
}

/// One item in a drag session: an item provider (here, a plain
/// string) plus an optional local object the app attached.
#[derive(Debug, Clone)]
pub struct UIDragItem {
    pub item_provider: String,
    pub local_object: Option<String>,
}

impl UIDragItem {
    pub fn new(item_provider: &str) -> Self {
        Self {
            item_provider: item_provider.to_string(),
            local_object: None,
        }
    }

    pub fn with_local_object(mut self, local_object: &str) -> Self {
        self.local_object = Some(local_object.to_string());
        self
    }
}

/// The state of a drag session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragSessionState {
    Active,
    Ended,
    Cancelled,
}

/// A drag session: the items being dragged, whether a move is
/// allowed, and whether it ended or was cancelled.
#[derive(Debug, Clone)]
pub struct UIDragSession {
    pub view: ViewId,
    pub items: Vec<UIDragItem>,
    pub allows_move_operation: bool,
    pub state: DragSessionState,
}

impl UIDragSession {
    pub fn new(view: ViewId, items: Vec<UIDragItem>) -> Self {
        Self {
            view,
            items,
            allows_move_operation: true,
            state: DragSessionState::Active,
        }
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn end(&mut self) {
        self.state = DragSessionState::Ended;
    }

    pub fn cancel(&mut self) {
        self.state = DragSessionState::Cancelled;
    }
}

/// The state of a drop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropSessionState {
    Active,
    Ended,
}

/// A drop session: the items dropped, whether the drag came
/// from this app, and whether it ended. Loading objects returns
/// the dropped items.
#[derive(Debug, Clone)]
pub struct UIDropSession {
    pub view: ViewId,
    pub items: Vec<String>,
    pub local_drag_session: bool,
    pub state: DropSessionState,
}

impl UIDropSession {
    pub fn new(view: ViewId, items: Vec<String>) -> Self {
        Self {
            view,
            items,
            local_drag_session: false,
            state: DropSessionState::Active,
        }
    }

    /// Whether objects of `class` can be loaded. The mock set
    /// is NSString, UIImage, and NSURL.
    pub fn can_load_objects_of_class(&self, class: &str) -> bool {
        matches!(class, "NSString" | "UIImage" | "NSURL")
    }

    /// Load the dropped items.
    pub fn load_objects(&self) -> Vec<String> {
        self.items.clone()
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn end(&mut self) {
        self.state = DropSessionState::Ended;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(title: &str, id: &str) -> UIAction {
        UIAction {
            title: title.to_string(),
            identifier: id.to_string(),
        }
    }

    #[test]
    fn action_sheet_records_the_chosen_button() {
        let mut sheet = UIActionSheet::new(Some("Share?"));
        sheet.add_button("Save", ActionSheetButtonStyle::Default);
        sheet.add_button("Delete", ActionSheetButtonStyle::Destructive);
        sheet.add_button("Cancel", ActionSheetButtonStyle::Cancel);
        assert_eq!(sheet.destructive_button_index(), Some(1));
        assert_eq!(sheet.cancel_button_index(), Some(2));
        sheet.present();
        assert!(sheet.presented);
        assert_eq!(sheet.choose(0).unwrap(), "Save");
        assert!(!sheet.presented);
        assert_eq!(sheet.chosen, Some(0));
        assert_eq!(sheet.chosen_title(), Some("Save"));
        assert!(sheet.choose(9).is_err());
        assert_eq!(sheet.chosen, Some(0));
    }

    #[test]
    fn activity_item_provider_and_source_return_items() {
        let provider = UIActivityItemProvider::new("placeholder", "https://example.com");
        assert_eq!(provider.placeholder(), "placeholder");
        assert_eq!(provider.item(), "https://example.com");
        let mut source = UIActivityItemSource::new("default text");
        source.set_item_for_activity_type("com.apple.UIKit.activity.Mail", "mail body");
        assert_eq!(source.item_for_activity_type("com.apple.UIKit.activity.Mail"), "mail body");
        assert_eq!(source.item_for_activity_type("com.apple.UIKit.activity.Copy"), "default text");
        assert_eq!(source.placeholder_item(), "default text");
    }

    #[test]
    fn activity_runs_only_after_prepare() {
        let mut activity = UIActivity::new("com.spyboy.share", "Share");
        let items = vec!["hello".to_string()];
        assert!(activity.can_perform_with_items(&items));
        assert!(!activity.can_perform_with_items(&[]));
        assert!(activity.perform().is_err());
        activity.prepare();
        assert!(activity.perform().is_ok());
        assert!(activity.performed);
        activity.activity_did_finish(true);
        assert_eq!(activity.finished, Some(true));
    }

    #[test]
    fn pasteboard_item_provider_is_keyed_by_uti() {
        let mut provider = UIPasteboardItemProvider::new();
        provider.add_item("public.plain-text", "hello");
        provider.add_item("public.png", "<png>");
        assert_eq!(provider.item_for_type("public.plain-text"), Some("hello"));
        assert!(provider.has_item_for_type("public.png"));
        assert_eq!(provider.item_for_type("public.url"), None);
        assert_eq!(
            provider.type_identifiers(),
            vec!["public.plain-text".to_string(), "public.png".to_string()]
        );
    }

    #[test]
    fn context_menu_action_provider_merges_without_duplicates() {
        let provider = UIContextMenuActionProvider::new(vec![
            action("Copy", "copy"),
            action("Share", "share"),
        ]);
        let at = provider.actions_for_location(10.0, 20.0);
        assert_eq!(at.len(), 2);
        let merged = provider.menu_with_suggested_actions(&[action("Copy", "copy"), action("Delete", "delete")]);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].identifier, "copy");
        assert_eq!(merged[1].identifier, "delete");
        assert_eq!(merged[2].identifier, "share");
    }

    #[test]
    fn drag_and_drop_sessions_carry_items() {
        let view = ViewId(7);
        let mut drag = UIDragSession::new(
            view,
            vec![
                UIDragItem::new("photo").with_local_object("local photo"),
                UIDragItem::new("text"),
            ],
        );
        assert_eq!(drag.item_count(), 2);
        assert_eq!(drag.items[0].local_object.as_deref(), Some("local photo"));
        assert_eq!(drag.state, DragSessionState::Active);
        drag.end();
        assert_eq!(drag.state, DragSessionState::Ended);

        let mut drop = UIDropSession::new(view, vec!["a".to_string(), "b".to_string()]);
        assert!(drop.can_load_objects_of_class("NSString"));
        assert!(!drop.can_load_objects_of_class("NSData"));
        assert_eq!(drop.load_objects(), vec!["a".to_string(), "b".to_string()]);
        assert_eq!(drop.item_count(), 2);
        drop.end();
        assert_eq!(drop.state, DropSessionState::Ended);
    }
}
