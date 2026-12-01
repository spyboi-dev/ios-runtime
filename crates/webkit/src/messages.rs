//! `WKUserContentController` and `WKScriptMessageHandler`.
//!
//! User scripts run at document start or end, in the order they
//! were added. Script message handlers are Rust closures: page
//! JavaScript calls
//! `window.webkit.messageHandlers.<name>.postMessage(body)` and the
//! view delivers the message to the handler for `<name>`. A handler
//! may return a reply string; the view records replies in the
//! order messages were delivered.

use std::collections::HashMap;
use std::fmt;

/// When a user script runs relative to the document load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserScriptInjectionTime {
    AtDocumentStart,
    AtDocumentEnd,
}

/// One user script: source plus when it runs.
#[derive(Debug, Clone)]
pub struct WKUserScript {
    pub source: String,
    pub injection_time: UserScriptInjectionTime,
    /// Real WebKit restricts some scripts to the main frame; here
    /// the flag is recorded and every script runs, since the view
    /// has no subframes.
    pub for_main_frame_only: bool,
}

impl WKUserScript {
    pub fn new(source: &str, injection_time: UserScriptInjectionTime) -> Self {
        Self {
            source: source.to_string(),
            injection_time,
            for_main_frame_only: true,
        }
    }
}

/// A message posted from JavaScript to a handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WKScriptMessage {
    pub name: String,
    pub body: String,
}

/// A script message handler: receives the message, optionally
/// returns a reply string.
pub type ScriptMessageHandler = Box<dyn Fn(&WKScriptMessage) -> Option<String>>;

/// A named message handler that records every message it
/// receives and answers with a canned reply. Guest code that
/// needs to observe messages without a closure uses this.
#[derive(Debug)]
pub struct WKScriptMessageHandler {
    pub name: String,
    received: Vec<WKScriptMessage>,
    reply: Option<String>,
}

impl WKScriptMessageHandler {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            received: Vec::new(),
            reply: None,
        }
    }

    /// The reply every message gets, or `None` for no reply.
    pub fn set_reply(&mut self, reply: Option<String>) {
        self.reply = reply;
    }

    /// Record the message and return the canned reply.
    pub fn did_receive_script_message(
        &mut self,
        message: WKScriptMessage,
    ) -> Option<String> {
        self.received.push(message);
        self.reply.clone()
    }

    pub fn received(&self) -> &[WKScriptMessage] {
        &self.received
    }

    pub fn message_count(&self) -> usize {
        self.received.len()
    }
}

/// The content controller: user scripts and message handlers for
/// one web view.
pub struct WKUserContentController {
    user_scripts: Vec<WKUserScript>,
    handlers: HashMap<String, ScriptMessageHandler>,
}

impl WKUserContentController {
    pub fn new() -> Self {
        Self {
            user_scripts: Vec::new(),
            handlers: HashMap::new(),
        }
    }

    pub fn add_user_script(&mut self, script: WKUserScript) {
        self.user_scripts.push(script);
    }

    pub fn remove_all_user_scripts(&mut self) {
        self.user_scripts.clear();
    }

    pub fn user_scripts(&self) -> &[WKUserScript] {
        &self.user_scripts
    }

    /// The scripts for one injection time, in the order added.
    pub fn scripts_at(&self, time: UserScriptInjectionTime) -> Vec<&WKUserScript> {
        self.user_scripts
            .iter()
            .filter(|s| s.injection_time == time)
            .collect()
    }

    /// Register a handler for `name`. Replaces any handler already
    /// registered under the same name.
    pub fn add_script_message_handler(&mut self, name: &str, handler: ScriptMessageHandler) {
        self.handlers.insert(name.to_string(), handler);
    }

    pub fn remove_script_message_handler(&mut self, name: &str) -> bool {
        self.handlers.remove(name).is_some()
    }

    pub fn remove_all_handlers(&mut self) {
        self.handlers.clear();
    }

    pub fn handler_count(&self) -> usize {
        self.handlers.len()
    }

    pub fn user_script_count(&self) -> usize {
        self.user_scripts.len()
    }

    pub fn has_handler(&self, name: &str) -> bool {
        self.handlers.contains_key(name)
    }

    pub fn handler_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.handlers.keys().cloned().collect();
        names.sort();
        names
    }

    /// Deliver a message to its handler. Returns the handler's
    /// reply, or `None` when no handler is registered for the
    /// message name.
    pub fn deliver(&self, message: &WKScriptMessage) -> Option<String> {
        self.handlers.get(&message.name).and_then(|h| h(message))
    }
}

impl Default for WKUserContentController {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for WKUserContentController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WKUserContentController")
            .field("user_scripts", &self.user_scripts.len())
            .field("handlers", &self.handler_names())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_filter_by_injection_time() {
        let mut c = WKUserContentController::new();
        c.add_user_script(WKUserScript::new("a", UserScriptInjectionTime::AtDocumentStart));
        c.add_user_script(WKUserScript::new("b", UserScriptInjectionTime::AtDocumentEnd));
        c.add_user_script(WKUserScript::new("c", UserScriptInjectionTime::AtDocumentStart));
        assert_eq!(c.scripts_at(UserScriptInjectionTime::AtDocumentStart).len(), 2);
        assert_eq!(c.scripts_at(UserScriptInjectionTime::AtDocumentEnd).len(), 1);
        assert_eq!(
            c.scripts_at(UserScriptInjectionTime::AtDocumentStart)[1].source,
            "c"
        );
        c.remove_all_user_scripts();
        assert!(c.user_scripts().is_empty());
    }

    #[test]
    fn recording_handler_records_messages_and_replies() {
        let mut handler = WKScriptMessageHandler::new("ping");
        assert_eq!(handler.message_count(), 0);
        handler.set_reply(Some("pong".to_string()));
        let reply = handler.did_receive_script_message(WKScriptMessage {
            name: "ping".to_string(),
            body: "21".to_string(),
        });
        assert_eq!(reply, Some("pong".to_string()));
        assert_eq!(handler.message_count(), 1);
        assert_eq!(handler.received()[0].body, "21");
        handler.set_reply(None);
        assert_eq!(
            handler.did_receive_script_message(WKScriptMessage {
                name: "ping".to_string(),
                body: "42".to_string(),
            }),
            None
        );
        assert_eq!(handler.message_count(), 2);
    }

    #[test]
    fn controller_counts_and_removes_all_handlers() {
        let mut c = WKUserContentController::new();
        c.add_script_message_handler("a", Box::new(|_| None));
        c.add_script_message_handler("b", Box::new(|_| None));
        c.add_user_script(WKUserScript::new("x", UserScriptInjectionTime::AtDocumentStart));
        assert_eq!(c.handler_count(), 2);
        assert_eq!(c.user_script_count(), 1);
        c.remove_all_handlers();
        assert_eq!(c.handler_count(), 0);
        assert_eq!(c.user_script_count(), 1);
    }

    #[test]
    fn handler_delivers_and_replies() {
        let mut c = WKUserContentController::new();
        c.add_script_message_handler("ping", Box::new(|m| Some(format!("pong:{}", m.body))));
        let msg = WKScriptMessage {
            name: "ping".to_string(),
            body: "21".to_string(),
        };
        assert_eq!(c.deliver(&msg), Some("pong:21".to_string()));
        assert_eq!(
            c.deliver(&WKScriptMessage {
                name: "nope".to_string(),
                body: "21".to_string(),
            }),
            None
        );
        assert!(c.remove_script_message_handler("ping"));
        assert!(!c.has_handler("ping"));
        assert_eq!(c.deliver(&msg), None);
    }
}
