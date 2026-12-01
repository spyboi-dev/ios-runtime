//! Notification extensions: service and content.
//!
//! Milestone 31. A notification service extension mutates a
//! push payload before delivery (`didReceive` plus a content
//! handler, with `serviceExtensionTimeWillExpire` cutting it
//! short); a notification content extension records the custom
//! UI for a notification category. Both are state machines over
//! plain data: no push service, no UI is presented, and the
//! host delivers the content the extension returns.

use super::AppExtensionError;
use std::collections::HashMap;

/// The content of a notification: title, body, badge, sound,
/// and the user info dictionary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UNNotificationContent {
    pub title: String,
    pub body: String,
    pub badge: Option<u32>,
    pub sound: Option<String>,
    pub user_info: HashMap<String, String>,
}

impl UNNotificationContent {
    pub fn new(title: &str, body: &str) -> Self {
        Self {
            title: title.to_string(),
            body: body.to_string(),
            badge: None,
            sound: None,
            user_info: HashMap::new(),
        }
    }

    pub fn with_badge(mut self, badge: u32) -> Self {
        self.badge = Some(badge);
        self
    }

    pub fn with_sound(mut self, sound: &str) -> Self {
        self.sound = Some(sound.to_string());
        self
    }

    pub fn with_user_info(mut self, key: &str, value: &str) -> Self {
        self.user_info.insert(key.to_string(), value.to_string());
        self
    }
}

/// A notification request: an identifier, its content, and an
/// optional trigger description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UNNotificationRequest {
    pub identifier: String,
    pub content: UNNotificationContent,
    pub trigger: Option<String>,
}

impl UNNotificationRequest {
    pub fn new(identifier: &str, content: UNNotificationContent) -> Self {
        Self {
            identifier: identifier.to_string(),
            content,
            trigger: None,
        }
    }
}

/// A notification service extension: it receives a request,
/// runs the caller's transform over the content, and hands the
/// result back. Once `service_extension_time_will_expire` has
/// run, further requests are refused with
/// `ServiceExtensionExpired`, and the extension must deliver
/// the content unchanged instead.
#[derive(Debug, Default)]
pub struct NotificationServiceExtension {
    expired: bool,
    processed: Vec<String>,
}

impl NotificationServiceExtension {
    pub fn new() -> Self {
        Self::default()
    }

    /// Process a request: run `transform` over a copy of the
    /// content and return the result. The request id is logged
    /// as processed.
    pub fn did_receive(
        &mut self,
        request: &UNNotificationRequest,
        transform: impl FnOnce(&mut UNNotificationContent) -> Result<(), AppExtensionError>,
    ) -> Result<UNNotificationContent, AppExtensionError> {
        if self.expired {
            return Err(AppExtensionError::ServiceExtensionExpired);
        }
        let mut content = request.content.clone();
        transform(&mut content)?;
        self.processed.push(request.identifier.clone());
        Ok(content)
    }

    /// The time ran out: mark the extension expired.
    pub fn service_extension_time_will_expire(&mut self) {
        self.expired = true;
    }

    pub fn is_expired(&self) -> bool {
        self.expired
    }

    /// Request ids processed so far, in order.
    pub fn processed_ids(&self) -> &[String] {
        &self.processed
    }
}

/// A content extension: the custom UI record for one
/// notification category, plus the actions it offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationContentExtension {
    pub category: String,
    pub custom_ui: String,
    pub actions: Vec<String>,
}

/// What a content extension shows for a notification: the
/// category, the content, and the actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentExtensionView {
    pub category: String,
    pub title: String,
    pub body: String,
    pub actions: Vec<String>,
}

/// The registry of content extensions by category.
#[derive(Debug, Default)]
pub struct ContentExtensionCenter {
    extensions: HashMap<String, NotificationContentExtension>,
}

impl ContentExtensionCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the custom UI for a category. Registering the
    /// same category again replaces it.
    pub fn register(&mut self, category: &str, custom_ui: &str, actions: Vec<String>) {
        self.extensions.insert(
            category.to_string(),
            NotificationContentExtension {
                category: category.to_string(),
                custom_ui: custom_ui.to_string(),
                actions,
            },
        );
    }

    pub fn extension_for(&self, category: &str) -> Option<&NotificationContentExtension> {
        self.extensions.get(category)
    }

    /// Show a notification through the content extension for
    /// its category. An unregistered category is a typed error.
    pub fn did_receive_notification(
        &self,
        category: &str,
        content: &UNNotificationContent,
    ) -> Result<ContentExtensionView, AppExtensionError> {
        let extension = self
            .extensions
            .get(category)
            .ok_or_else(|| AppExtensionError::UnknownCategory(category.to_string()))?;
        Ok(ContentExtensionView {
            category: category.to_string(),
            title: content.title.clone(),
            body: content.body.clone(),
            actions: extension.actions.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_extension_mutates_content_before_delivery() {
        let mut extension = NotificationServiceExtension::new();
        let request = UNNotificationRequest::new(
            "msg-1",
            UNNotificationContent::new("Hi", "You have a message").with_badge(1),
        );
        let delivered = extension
            .did_receive(&request, |content| {
                content.body = format!("{} (21 new)", content.body);
                content.badge = Some(21);
                Ok(())
            })
            .unwrap();
        assert_eq!(delivered.body, "You have a message (21 new)");
        assert_eq!(delivered.badge, Some(21));
        assert_eq!(delivered.title, "Hi");
        assert_eq!(extension.processed_ids(), &["msg-1".to_string()]);
        // Expiry refuses further processing.
        extension.service_extension_time_will_expire();
        assert!(extension.is_expired());
        assert_eq!(
            extension.did_receive(&request, |_| Ok(())),
            Err(AppExtensionError::ServiceExtensionExpired)
        );
    }

    #[test]
    fn service_extension_transform_error_leaves_nothing_processed() {
        let mut extension = NotificationServiceExtension::new();
        let request =
            UNNotificationRequest::new("msg-2", UNNotificationContent::new("Hi", "body"));
        let err = extension
            .did_receive(&request, |_| {
                Err(AppExtensionError::InvalidState {
                    what: "no attachment".to_string(),
                })
            })
            .unwrap_err();
        assert_eq!(
            err,
            AppExtensionError::InvalidState {
                what: "no attachment".to_string(),
            }
        );
        assert!(extension.processed_ids().is_empty());
    }

    #[test]
    fn content_extension_shows_the_notification_with_its_actions() {
        let mut center = ContentExtensionCenter::new();
        assert_eq!(
            center.did_receive_notification(
                "message",
                &UNNotificationContent::new("Hi", "body")
            ),
            Err(AppExtensionError::UnknownCategory("message".to_string()))
        );
        center.register(
            "message",
            "MessageView",
            vec!["Reply".to_string(), "Mute".to_string()],
        );
        let view = center
            .did_receive_notification(
                "message",
                &UNNotificationContent::new("Alice", "Hello there"),
            )
            .unwrap();
        assert_eq!(view.category, "message");
        assert_eq!(view.title, "Alice");
        assert_eq!(view.body, "Hello there");
        assert_eq!(view.actions, vec!["Reply".to_string(), "Mute".to_string()]);
        assert_eq!(
            center.extension_for("message").unwrap().custom_ui,
            "MessageView"
        );
    }
}
