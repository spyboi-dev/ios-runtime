//! Rich push notifications, matching `UNNotificationContent`
//! with attachments and the notification service extension.
//!
//! Milestone 36. A remote notification carries more than text:
//! a badge count, a sound, a category for actions, a thread
//! identifier for grouping, and attachments (an image, a video,
//! audio) the service extension can download before delivery.
//! `PushCenter` delivers rich notifications and records them;
//! `NotificationService` runs the mutable-content pass over a
//! notification before it is delivered, the way
//! `UNNotificationServiceExtension.didReceive` does. Attachments
//! are records of a local file URL and a type identifier, not
//! downloaded bytes: the runtime has no APNs connection and no
//! real attachment download.

/// One attachment on a notification: a local file URL and its
/// Uniform Type Identifier, e.g. `public.jpeg`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushAttachment {
    pub identifier: String,
    pub url: String,
    pub type_identifier: String,
}

impl PushAttachment {
    pub fn new(identifier: &str, url: &str, type_identifier: &str) -> Self {
        Self {
            identifier: identifier.to_string(),
            url: url.to_string(),
            type_identifier: type_identifier.to_string(),
        }
    }
}

/// A rich push notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichPushNotification {
    pub title: String,
    pub body: String,
    /// Badge number to show, or `None` to leave it alone.
    pub badge: Option<u32>,
    pub sound: Option<String>,
    pub category: Option<String>,
    pub thread_id: Option<String>,
    pub attachments: Vec<PushAttachment>,
    /// Set by the service extension when it mutates the content.
    pub mutable_content: bool,
}

impl RichPushNotification {
    pub fn new(title: &str, body: &str) -> Self {
        Self {
            title: title.to_string(),
            body: body.to_string(),
            badge: None,
            sound: None,
            category: None,
            thread_id: None,
            attachments: Vec::new(),
            mutable_content: false,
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

    pub fn with_category(mut self, category: &str) -> Self {
        self.category = Some(category.to_string());
        self
    }

    pub fn with_thread(mut self, thread_id: &str) -> Self {
        self.thread_id = Some(thread_id.to_string());
        self
    }

    pub fn with_attachment(mut self, attachment: PushAttachment) -> Self {
        self.attachments.push(attachment);
        self
    }
}

/// The mutable-content pass a notification service extension
/// runs before delivery. It records every mutation it makes, so
/// a test can assert the content the user actually saw.
#[derive(Debug, Default)]
pub struct NotificationService {
    /// Mutations applied, in order, as human-readable lines.
    pub mutations: Vec<String>,
}

impl NotificationService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run the service extension over a notification. A
    /// notification with `mutable_content` set gets its title
    /// prefixed and its badge filled in when missing; anything
    /// else passes through untouched.
    pub fn modify(&mut self, notification: &mut RichPushNotification) {
        if !notification.mutable_content {
            return;
        }
        notification.title = format!("[modified] {}", notification.title);
        self.mutations
            .push(format!("prefixed title of '{}'", notification.title));
        if notification.badge.is_none() {
            notification.badge = Some(1);
            self.mutations.push("set missing badge to 1".to_string());
        }
    }
}

/// Delivers rich push notifications and tracks the badge count,
/// matching `UIApplication.applicationIconBadgeNumber`.
#[derive(Debug, Default)]
pub struct PushCenter {
    /// Notifications delivered, in order.
    pub delivered: Vec<RichPushNotification>,
    /// Badge count currently shown on the app icon.
    pub badge_count: u32,
}

impl PushCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Deliver a notification. A badge on the notification sets
    /// the app's badge count.
    pub fn deliver(&mut self, notification: RichPushNotification) {
        if let Some(badge) = notification.badge {
            self.badge_count = badge;
        }
        self.delivered.push(notification);
    }

    pub fn set_badge(&mut self, badge: u32) {
        self.badge_count = badge;
    }

    pub fn increment_badge(&mut self) {
        self.badge_count += 1;
    }

    pub fn clear_badge(&mut self) {
        self.badge_count = 0;
    }

    pub fn delivered_in_thread(&self, thread_id: &str) -> Vec<&RichPushNotification> {
        self.delivered
            .iter()
            .filter(|n| n.thread_id.as_deref() == Some(thread_id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deliver_sets_the_badge_and_records_the_notification() {
        let mut center = PushCenter::new();
        let notification = RichPushNotification::new("Hi", "Hello")
            .with_badge(3)
            .with_sound("default")
            .with_category("message")
            .with_thread("chat-1")
            .with_attachment(PushAttachment::new(
                "photo",
                "file:///tmp/photo.jpg",
                "public.jpeg",
            ));
        center.deliver(notification);
        assert_eq!(center.badge_count, 3);
        assert_eq!(center.delivered.len(), 1);
        assert_eq!(center.delivered[0].attachments.len(), 1);
        assert_eq!(center.delivered[0].sound.as_deref(), Some("default"));
        assert_eq!(center.delivered_in_thread("chat-1").len(), 1);
        assert!(center.delivered_in_thread("chat-2").is_empty());
    }

    #[test]
    fn badge_count_can_be_set_incremented_and_cleared() {
        let mut center = PushCenter::new();
        center.set_badge(5);
        center.increment_badge();
        assert_eq!(center.badge_count, 6);
        center.clear_badge();
        assert_eq!(center.badge_count, 0);
    }

    #[test]
    fn service_extension_mutates_mutable_content_only() {
        let mut service = NotificationService::new();
        let mut plain = RichPushNotification::new("Hi", "Hello");
        service.modify(&mut plain);
        assert_eq!(plain.title, "Hi");
        assert!(service.mutations.is_empty());

        let mut mutable = RichPushNotification::new("Hi", "Hello");
        mutable.mutable_content = true;
        service.modify(&mut mutable);
        assert_eq!(mutable.title, "[modified] Hi");
        assert_eq!(mutable.badge, Some(1));
        assert_eq!(service.mutations.len(), 2);
    }

    #[test]
    fn deliver_without_a_badge_leaves_the_count_alone() {
        let mut center = PushCenter::new();
        center.set_badge(7);
        center.deliver(RichPushNotification::new("Hi", "Hello"));
        assert_eq!(center.badge_count, 7);
    }
}
