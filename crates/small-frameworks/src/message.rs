//! MFMailComposeViewController and MFMessageComposeViewController.
//! Compose sheets record their fields and result; no mail or message
//! is sent anywhere. Presenting while sending is unavailable is a
//! typed error.

use crate::round2::{MailAttachment, MAX_ATTACHMENT_BYTES};
use crate::SmallFrameworkError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailResult {
    Sent,
    Saved,
    Cancelled,
    Failed,
}

pub struct MailComposeViewController {
    can_send: bool,
    recipients: Vec<String>,
    subject: String,
    body: String,
    presented: bool,
    result: Option<MailResult>,
    attachments: Vec<MailAttachment>,
}

impl MailComposeViewController {
    /// `can_send` is the device's mail setup. Tests set it directly;
    /// a real device would read it from the mail accounts.
    pub fn new(can_send: bool) -> Self {
        Self {
            can_send,
            recipients: Vec::new(),
            subject: String::new(),
            body: String::new(),
            presented: false,
            result: None,
            attachments: Vec::new(),
        }
    }

    /// Attach a file. The total attachment size is capped at
    /// `MAX_ATTACHMENT_BYTES`; going over it is an error and
    /// nothing is added.
    pub fn add_attachment(
        &mut self,
        attachment: MailAttachment,
    ) -> Result<(), SmallFrameworkError> {
        let total: usize = self.attachments.iter().map(|a| a.size()).sum::<usize>()
            + attachment.size();
        if total > MAX_ATTACHMENT_BYTES {
            return Err(SmallFrameworkError::InvalidState {
                what: "attachments exceed the 10 MB limit".to_string(),
            });
        }
        self.attachments.push(attachment);
        Ok(())
    }

    pub fn attachments(&self) -> &[MailAttachment] {
        &self.attachments
    }

    pub fn total_attachment_bytes(&self) -> usize {
        self.attachments.iter().map(|a| a.size()).sum()
    }

    pub fn can_send_mail(&self) -> bool {
        self.can_send
    }

    pub fn set_recipients(&mut self, recipients: Vec<String>) {
        self.recipients = recipients;
    }

    pub fn recipients(&self) -> &[String] {
        &self.recipients
    }

    pub fn set_subject(&mut self, subject: &str) {
        self.subject = subject.to_string();
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn set_body(&mut self, body: &str) {
        self.body = body.to_string();
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }

    pub fn result(&self) -> Option<MailResult> {
        self.result
    }

    pub fn present(&mut self) -> Result<(), SmallFrameworkError> {
        if !self.can_send {
            return Err(SmallFrameworkError::CannotSend {
                what: "mail is not set up".to_string(),
            });
        }
        if self.presented {
            return Err(SmallFrameworkError::InvalidState {
                what: "mail composer already presented".to_string(),
            });
        }
        self.presented = true;
        Ok(())
    }

    pub fn dismiss(&mut self, result: MailResult) -> Result<(), SmallFrameworkError> {
        if !self.presented {
            return Err(SmallFrameworkError::InvalidState {
                what: "mail composer not presented".to_string(),
            });
        }
        self.presented = false;
        self.result = Some(result);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageResult {
    Sent,
    Cancelled,
    Failed,
}

pub struct MessageComposeViewController {
    can_send: bool,
    recipients: Vec<String>,
    body: String,
    presented: bool,
    result: Option<MessageResult>,
}

impl MessageComposeViewController {
    pub fn new(can_send: bool) -> Self {
        Self {
            can_send,
            recipients: Vec::new(),
            body: String::new(),
            presented: false,
            result: None,
        }
    }

    pub fn can_send_text(&self) -> bool {
        self.can_send
    }

    pub fn set_recipients(&mut self, recipients: Vec<String>) {
        self.recipients = recipients;
    }

    pub fn recipients(&self) -> &[String] {
        &self.recipients
    }

    pub fn set_body(&mut self, body: &str) {
        self.body = body.to_string();
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }

    pub fn result(&self) -> Option<MessageResult> {
        self.result
    }

    pub fn present(&mut self) -> Result<(), SmallFrameworkError> {
        if !self.can_send {
            return Err(SmallFrameworkError::CannotSend {
                what: "messages are not set up".to_string(),
            });
        }
        if self.presented {
            return Err(SmallFrameworkError::InvalidState {
                what: "message composer already presented".to_string(),
            });
        }
        self.presented = true;
        Ok(())
    }

    pub fn dismiss(&mut self, result: MessageResult) -> Result<(), SmallFrameworkError> {
        if !self.presented {
            return Err(SmallFrameworkError::InvalidState {
                what: "message composer not presented".to_string(),
            });
        }
        self.presented = false;
        self.result = Some(result);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_send_flow_records_fields_and_result() {
        let mut vc = MailComposeViewController::new(true);
        assert!(vc.can_send_mail());
        vc.set_recipients(vec!["a@example.com".to_string()]);
        vc.set_subject("hi");
        vc.set_body("hello");
        vc.present().unwrap();
        vc.dismiss(MailResult::Sent).unwrap();
        assert!(!vc.is_presented());
        assert_eq!(vc.result(), Some(MailResult::Sent));
        assert_eq!(vc.recipients(), &["a@example.com"]);
        assert_eq!(vc.subject(), "hi");
        assert_eq!(vc.body(), "hello");
    }

    #[test]
    fn mail_present_without_setup_is_an_error() {
        let mut vc = MailComposeViewController::new(false);
        assert!(matches!(
            vc.present(),
            Err(SmallFrameworkError::CannotSend { .. })
        ));
        assert!(vc.dismiss(MailResult::Cancelled).is_err());
    }

    #[test]
    fn message_cancel_flow() {
        let mut vc = MessageComposeViewController::new(true);
        vc.set_recipients(vec!["+1-555-0100".to_string()]);
        vc.set_body("ping");
        vc.present().unwrap();
        vc.dismiss(MessageResult::Cancelled).unwrap();
        assert_eq!(vc.result(), Some(MessageResult::Cancelled));
    }

    #[test]
    fn message_present_without_setup_is_an_error() {
        let mut vc = MessageComposeViewController::new(false);
        assert!(!vc.can_send_text());
        assert!(vc.present().is_err());
    }
}
