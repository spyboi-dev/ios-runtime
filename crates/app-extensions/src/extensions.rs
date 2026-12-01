//! More app extensions: share, action, Today, photo editing,
//! and custom keyboard.
//!
//! Milestone 45. Each center keeps real state and fails with a
//! typed error outside its rules. Share extensions record the
//! items they receive, action extensions really transform their
//! input string, Today widgets hold content with an update
//! count, photo editing applies real pixel transforms through
//! the photos crate, and custom keyboards track the active
//! keyboard. Nothing here touches the network or a device.

use crate::AppExtensionError;
use photos::editing::{apply_edit, EditTransform};
use photos::UIImage;
use std::collections::HashMap;

// ---------------------------------------------------------------- Share

/// What a shared item carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareItemKind {
    Text,
    Image,
    Url,
    File,
}

impl ShareItemKind {
    /// The activity-type string iOS uses for this kind.
    fn activity_type(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Url => "url",
            Self::File => "file",
        }
    }
}

/// One item handed to a share extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedItem {
    pub kind: ShareItemKind,
    pub payload: String,
}

impl SharedItem {
    pub fn new(kind: ShareItemKind, payload: &str) -> Self {
        Self {
            kind,
            payload: payload.to_string(),
        }
    }
}

/// One registered share extension: a name and the activity
/// types it accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareExtension {
    pub name: String,
    pub activity_types: Vec<String>,
}

/// `ShareExtensionCenter`. `register_extension` adds an
/// extension; `share` hands items to it and records them. An
/// item whose kind the extension does not accept is refused.
pub struct ShareExtensionCenter {
    extensions: HashMap<String, ShareExtension>,
    shared: Vec<(String, SharedItem)>,
}

impl ShareExtensionCenter {
    pub fn new() -> Self {
        Self {
            extensions: HashMap::new(),
            shared: Vec::new(),
        }
    }

    pub fn register_extension(
        &mut self,
        name: &str,
        activity_types: Vec<&str>,
    ) -> Result<(), AppExtensionError> {
        if self.extensions.contains_key(name) {
            return Err(AppExtensionError::DuplicateExtension(name.to_string()));
        }
        self.extensions.insert(
            name.to_string(),
            ShareExtension {
                name: name.to_string(),
                activity_types: activity_types.iter().map(|t| t.to_string()).collect(),
            },
        );
        Ok(())
    }

    pub fn extension(&self, name: &str) -> Option<&ShareExtension> {
        self.extensions.get(name)
    }

    /// Share items through an extension. Returns the number of
    /// items shared.
    pub fn share(
        &mut self,
        extension: &str,
        items: Vec<SharedItem>,
    ) -> Result<usize, AppExtensionError> {
        let registered = self
            .extensions
            .get(extension)
            .ok_or_else(|| AppExtensionError::UnknownExtension(extension.to_string()))?;
        if items.is_empty() {
            return Err(AppExtensionError::NoItems);
        }
        for item in &items {
            if !registered
                .activity_types
                .iter()
                .any(|t| t == item.kind.activity_type())
            {
                return Err(AppExtensionError::UnsupportedItem {
                    extension: extension.to_string(),
                    kind: item.kind.activity_type().to_string(),
                });
            }
        }
        let count = items.len();
        for item in items {
            self.shared.push((extension.to_string(), item));
        }
        Ok(count)
    }

    /// Items shared through one extension, in order.
    pub fn shared_items(&self, extension: &str) -> Vec<&SharedItem> {
        self.shared
            .iter()
            .filter(|(name, _)| name == extension)
            .map(|(_, item)| item)
            .collect()
    }

    pub fn total_shared(&self) -> usize {
        self.shared.len()
    }
}

impl Default for ShareExtensionCenter {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Action

/// How an action extension transforms its input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionTransform {
    Uppercase,
    Lowercase,
    Reverse,
    Prefix(String),
    Suffix(String),
}

impl ActionTransform {
    fn apply(&self, input: &str) -> String {
        match self {
            Self::Uppercase => input.to_uppercase(),
            Self::Lowercase => input.to_lowercase(),
            Self::Reverse => input.chars().rev().collect(),
            Self::Prefix(prefix) => format!("{prefix}{input}"),
            Self::Suffix(suffix) => format!("{input}{suffix}"),
        }
    }
}

/// One registered action extension: a name, the input kinds it
/// accepts, and the transform it applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionExtension {
    pub name: String,
    pub input_types: Vec<String>,
    pub transform: ActionTransform,
}

/// `ActionExtensionCenter`. `perform_action` applies the
/// extension's transform to the input and records the
/// invocation.
pub struct ActionExtensionCenter {
    extensions: HashMap<String, ActionExtension>,
    invocations: Vec<(String, String, String)>,
}

impl ActionExtensionCenter {
    pub fn new() -> Self {
        Self {
            extensions: HashMap::new(),
            invocations: Vec::new(),
        }
    }

    pub fn register_extension(
        &mut self,
        name: &str,
        input_types: Vec<&str>,
        transform: ActionTransform,
    ) -> Result<(), AppExtensionError> {
        if self.extensions.contains_key(name) {
            return Err(AppExtensionError::DuplicateExtension(name.to_string()));
        }
        self.extensions.insert(
            name.to_string(),
            ActionExtension {
                name: name.to_string(),
                input_types: input_types.iter().map(|t| t.to_string()).collect(),
                transform,
            },
        );
        Ok(())
    }

    /// Run the extension on an input string. Returns the
    /// transformed output.
    pub fn perform_action(&mut self, name: &str, input: &str) -> Result<String, AppExtensionError> {
        let extension = self
            .extensions
            .get(name)
            .ok_or_else(|| AppExtensionError::UnknownExtension(name.to_string()))?;
        let output = extension.transform.apply(input);
        self.invocations
            .push((name.to_string(), input.to_string(), output.clone()));
        Ok(output)
    }

    pub fn invocations(&self) -> &[(String, String, String)] {
        &self.invocations
    }
}

impl Default for ActionExtensionCenter {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Today

/// One Today widget: an id, a title, its content, and how many
/// times the content was updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayWidget {
    pub id: String,
    pub title: String,
    pub content: String,
    pub updated_count: usize,
}

/// `TodayExtensionCenter`. Widgets are registered with content;
/// `update_widget` replaces the content and counts the update.
pub struct TodayExtensionCenter {
    widgets: HashMap<String, TodayWidget>,
}

impl TodayExtensionCenter {
    pub fn new() -> Self {
        Self {
            widgets: HashMap::new(),
        }
    }

    pub fn register_widget(
        &mut self,
        id: &str,
        title: &str,
        content: &str,
    ) -> Result<(), AppExtensionError> {
        if self.widgets.contains_key(id) {
            return Err(AppExtensionError::DuplicateExtension(id.to_string()));
        }
        self.widgets.insert(
            id.to_string(),
            TodayWidget {
                id: id.to_string(),
                title: title.to_string(),
                content: content.to_string(),
                updated_count: 0,
            },
        );
        Ok(())
    }

    pub fn update_widget(&mut self, id: &str, content: &str) -> Result<(), AppExtensionError> {
        let widget = self
            .widgets
            .get_mut(id)
            .ok_or_else(|| AppExtensionError::UnknownExtension(id.to_string()))?;
        widget.content = content.to_string();
        widget.updated_count += 1;
        Ok(())
    }

    pub fn widget(&self, id: &str) -> Option<&TodayWidget> {
        self.widgets.get(id)
    }

    pub fn widgets(&self) -> Vec<&TodayWidget> {
        self.widgets.values().collect()
    }
}

impl Default for TodayExtensionCenter {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Photo editing

/// One photo adjustment a photo editing extension applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoAdjustment {
    Crop {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    Rotate {
        quarter_turns: i32,
    },
    FlipHorizontal,
    FlipVertical,
}

impl PhotoAdjustment {
    fn to_transform(self) -> EditTransform {
        match self {
            Self::Crop {
                x,
                y,
                width,
                height,
            } => EditTransform::Crop {
                x,
                y,
                width,
                height,
            },
            Self::Rotate { quarter_turns } => EditTransform::Rotate { quarter_turns },
            Self::FlipHorizontal => EditTransform::FlipHorizontal,
            Self::FlipVertical => EditTransform::FlipVertical,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Crop { .. } => "crop",
            Self::Rotate { .. } => "rotate",
            Self::FlipHorizontal => "flip-horizontal",
            Self::FlipVertical => "flip-vertical",
        }
    }
}

/// One registered photo editing extension: a name and the
/// adjustment kinds it supports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoEditingExtension {
    pub name: String,
    pub supported: Vec<&'static str>,
}

/// `PhotoEditingExtensionCenter`. `edit` applies the
/// adjustments to the image with real pixel transforms and
/// returns the edited image. An adjustment the extension does
/// not support is refused before anything is applied.
pub struct PhotoEditingExtensionCenter {
    extensions: HashMap<String, PhotoEditingExtension>,
}

impl PhotoEditingExtensionCenter {
    pub fn new() -> Self {
        Self {
            extensions: HashMap::new(),
        }
    }

    pub fn register_extension(
        &mut self,
        name: &str,
        supported: Vec<&'static str>,
    ) -> Result<(), AppExtensionError> {
        if self.extensions.contains_key(name) {
            return Err(AppExtensionError::DuplicateExtension(name.to_string()));
        }
        self.extensions.insert(
            name.to_string(),
            PhotoEditingExtension {
                name: name.to_string(),
                supported,
            },
        );
        Ok(())
    }

    pub fn edit(
        &self,
        name: &str,
        image: &UIImage,
        adjustments: &[PhotoAdjustment],
    ) -> Result<UIImage, AppExtensionError> {
        let extension = self
            .extensions
            .get(name)
            .ok_or_else(|| AppExtensionError::UnknownExtension(name.to_string()))?;
        for adjustment in adjustments {
            if !extension.supported.contains(&adjustment.kind()) {
                return Err(AppExtensionError::UnsupportedAdjustment {
                    extension: name.to_string(),
                    kind: adjustment.kind().to_string(),
                });
            }
        }
        let transforms: Vec<EditTransform> =
            adjustments.iter().map(|a| a.to_transform()).collect();
        apply_edit(image, &transforms)
            .map_err(|e| AppExtensionError::PhotoEdit(e.to_string()))
    }
}

impl Default for PhotoEditingExtensionCenter {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Custom keyboard

/// One registered custom keyboard: a name, its primary
/// language, and whether it needs full access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomKeyboard {
    pub name: String,
    pub primary_language: String,
    pub needs_full_access: bool,
}

/// `CustomKeyboardCenter`. Keyboards are registered and one is
/// active at a time; `activate` switches to a registered
/// keyboard.
pub struct CustomKeyboardCenter {
    keyboards: HashMap<String, CustomKeyboard>,
    active: Option<String>,
}

impl CustomKeyboardCenter {
    pub fn new() -> Self {
        Self {
            keyboards: HashMap::new(),
            active: None,
        }
    }

    pub fn register_keyboard(
        &mut self,
        name: &str,
        primary_language: &str,
        needs_full_access: bool,
    ) -> Result<(), AppExtensionError> {
        if self.keyboards.contains_key(name) {
            return Err(AppExtensionError::DuplicateExtension(name.to_string()));
        }
        self.keyboards.insert(
            name.to_string(),
            CustomKeyboard {
                name: name.to_string(),
                primary_language: primary_language.to_string(),
                needs_full_access,
            },
        );
        Ok(())
    }

    pub fn activate(&mut self, name: &str) -> Result<(), AppExtensionError> {
        if !self.keyboards.contains_key(name) {
            return Err(AppExtensionError::UnknownKeyboard(name.to_string()));
        }
        self.active = Some(name.to_string());
        Ok(())
    }

    pub fn active_keyboard(&self) -> Option<&CustomKeyboard> {
        self.active.as_ref().and_then(|name| self.keyboards.get(name))
    }

    pub fn keyboards(&self) -> Vec<&CustomKeyboard> {
        self.keyboards.values().collect()
    }
}

impl Default for CustomKeyboardCenter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_records_items_and_refuses_wrong_kind() {
        let mut center = ShareExtensionCenter::new();
        center.register_extension("Share", vec!["text", "url"]).unwrap();
        assert!(matches!(
            center.register_extension("Share", vec!["text"]),
            Err(AppExtensionError::DuplicateExtension(_))
        ));
        let shared = center
            .share(
                "Share",
                vec![
                    SharedItem::new(ShareItemKind::Text, "hello"),
                    SharedItem::new(ShareItemKind::Url, "https://example.com"),
                ],
            )
            .unwrap();
        assert_eq!(shared, 2);
        assert_eq!(center.total_shared(), 2);
        assert_eq!(center.shared_items("Share").len(), 2);
        assert!(matches!(
            center.share("Share", vec![SharedItem::new(ShareItemKind::Image, "x")]),
            Err(AppExtensionError::UnsupportedItem { .. })
        ));
        assert!(matches!(
            center.share("Share", vec![]),
            Err(AppExtensionError::NoItems)
        ));
        assert!(matches!(
            center.share("Missing", vec![SharedItem::new(ShareItemKind::Text, "x")]),
            Err(AppExtensionError::UnknownExtension(_))
        ));
    }

    #[test]
    fn action_transforms_input() {
        let mut center = ActionExtensionCenter::new();
        center
            .register_extension("Shout", vec!["text"], ActionTransform::Uppercase)
            .unwrap();
        center
            .register_extension("Flip", vec!["text"], ActionTransform::Reverse)
            .unwrap();
        assert_eq!(center.perform_action("Shout", "hello").unwrap(), "HELLO");
        assert_eq!(center.perform_action("Flip", "abc").unwrap(), "cba");
        assert_eq!(center.invocations().len(), 2);
        assert!(matches!(
            center.perform_action("Missing", "x"),
            Err(AppExtensionError::UnknownExtension(_))
        ));
    }

    #[test]
    fn today_widget_update_counts() {
        let mut center = TodayExtensionCenter::new();
        center.register_widget("weather", "Weather", "sunny").unwrap();
        center.update_widget("weather", "rainy").unwrap();
        center.update_widget("weather", "cloudy").unwrap();
        let widget = center.widget("weather").unwrap();
        assert_eq!(widget.content, "cloudy");
        assert_eq!(widget.updated_count, 2);
        assert!(matches!(
            center.update_widget("missing", "x"),
            Err(AppExtensionError::UnknownExtension(_))
        ));
    }

    #[test]
    fn photo_edit_applies_real_transforms() {
        let mut center = PhotoEditingExtensionCenter::new();
        center
            .register_extension("Cropper", vec!["crop", "rotate"])
            .unwrap();
        let image = UIImage::solid(4, 4, [255, 0, 0, 255]);
        let edited = center
            .edit(
                "Cropper",
                &image,
                &[PhotoAdjustment::Crop {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 2,
                }],
            )
            .unwrap();
        assert_eq!(edited.width, 2);
        assert_eq!(edited.height, 2);
        assert!(matches!(
            center.edit("Cropper", &image, &[PhotoAdjustment::FlipHorizontal]),
            Err(AppExtensionError::UnsupportedAdjustment { .. })
        ));
        assert!(matches!(
            center.edit("Missing", &image, &[]),
            Err(AppExtensionError::UnknownExtension(_))
        ));
    }

    #[test]
    fn custom_keyboard_activation() {
        let mut center = CustomKeyboardCenter::new();
        center.register_keyboard("Emoji", "en", false).unwrap();
        center.register_keyboard("Dvorak", "en", true).unwrap();
        assert!(center.active_keyboard().is_none());
        center.activate("Dvorak").unwrap();
        let active = center.active_keyboard().unwrap();
        assert_eq!(active.name, "Dvorak");
        assert!(active.needs_full_access);
        assert!(matches!(
            center.activate("Missing"),
            Err(AppExtensionError::UnknownKeyboard(_))
        ));
    }
}
