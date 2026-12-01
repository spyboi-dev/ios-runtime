//! `WKURLSchemeHandler`: custom URL schemes served from Rust.
//!
//! A handler is a closure from a URL string to a canned response.
//! The web view calls it instead of the network transport when the
//! request URL uses a registered scheme. Anything unregistered is
//! not a scheme error here; the caller decides what to do with it.

use crate::WebError;
use std::collections::HashMap;
use std::fmt;

/// A canned response from a scheme handler: status, headers, body.
#[derive(Debug, Clone)]
pub struct SchemeResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl SchemeResponse {
    pub fn html(status: u16, html: &str) -> Self {
        Self {
            status,
            headers: vec![(
                "Content-Type".to_string(),
                "text/html".to_string(),
            )],
            body: html.as_bytes().to_vec(),
        }
    }

    pub fn body_string(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A scheme handler: URL string in, canned response out.
pub type SchemeHandler = Box<dyn Fn(&str) -> Result<SchemeResponse, WebError>>;

/// A scheme task's state, as `WKURLSchemeTask` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemeTaskState {
    Running,
    Finished,
    Failed,
}

/// One URL scheme task: the URL being served, the response so
/// far, and the data received. Round 2 models the task-based
/// half of `WKURLSchemeHandler`: the handler answers in pieces
/// instead of one canned response.
#[derive(Debug, Clone)]
pub struct WKURLSchemeTask {
    pub url: String,
    state: SchemeTaskState,
    response: Option<SchemeResponse>,
    received: Vec<u8>,
    error: Option<String>,
}

impl WKURLSchemeTask {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.to_string(),
            state: SchemeTaskState::Running,
            response: None,
            received: Vec::new(),
            error: None,
        }
    }

    pub fn state(&self) -> SchemeTaskState {
        self.state
    }

    /// Record the response headers/status. Needs a running task.
    pub fn did_receive_response(&mut self, response: SchemeResponse) {
        if self.state == SchemeTaskState::Running {
            self.response = Some(response);
        }
    }

    /// Append body bytes. Needs a running task.
    pub fn did_receive_data(&mut self, data: &[u8]) {
        if self.state == SchemeTaskState::Running {
            self.received.extend_from_slice(data);
        }
    }

    /// Finish the task. Needs a running task.
    pub fn did_finish(&mut self) {
        if self.state == SchemeTaskState::Running {
            self.state = SchemeTaskState::Finished;
        }
    }

    /// Fail the task with an error message.
    pub fn did_fail_with_error(&mut self, error: &str) {
        if self.state == SchemeTaskState::Running {
            self.state = SchemeTaskState::Failed;
            self.error = Some(error.to_string());
        }
    }

    pub fn response(&self) -> Option<&SchemeResponse> {
        self.response.as_ref()
    }

    pub fn received_data(&self) -> &[u8] {
        &self.received
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// The task-based scheme handler. `start_url_scheme_task`
/// serves the task; `stop_url_scheme_task` cancels it.
pub trait WKURLSchemeHandler {
    fn start_url_scheme_task(&mut self, task: &mut WKURLSchemeTask);
    fn stop_url_scheme_task(&mut self, task: &mut WKURLSchemeTask);
}

/// A scheme handler that records the tasks it started and
/// stopped, answering each with one canned response in two
/// data chunks. Tests use it to prove the task flow.
#[derive(Debug)]
pub struct RecordingSchemeHandler {
    pub started: Vec<String>,
    pub stopped: Vec<String>,
    response: SchemeResponse,
}

impl RecordingSchemeHandler {
    pub fn new(response: SchemeResponse) -> Self {
        Self {
            started: Vec::new(),
            stopped: Vec::new(),
            response,
        }
    }
}

impl WKURLSchemeHandler for RecordingSchemeHandler {
    fn start_url_scheme_task(&mut self, task: &mut WKURLSchemeTask) {
        self.started.push(task.url.clone());
        let response = self.response.clone();
        let body = response.body.clone();
        task.did_receive_response(response);
        let half = body.len() / 2;
        task.did_receive_data(&body[..half]);
        task.did_receive_data(&body[half..]);
        task.did_finish();
    }

    fn stop_url_scheme_task(&mut self, task: &mut WKURLSchemeTask) {
        self.stopped.push(task.url.clone());
        task.did_fail_with_error("task stopped");
    }
}

/// Registered custom schemes, keyed by scheme name without "://".
pub struct WKURLSchemeRegistry {
    handlers: HashMap<String, SchemeHandler>,
}

impl WKURLSchemeRegistry {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
        }
    }

    /// Register a handler for `scheme` ("app" for "app://...").
    /// Replaces any handler already registered for the scheme.
    pub fn register(&mut self, scheme: &str, handler: SchemeHandler) {
        self.handlers.insert(scheme.to_string(), handler);
    }

    pub fn unregister(&mut self, scheme: &str) -> bool {
        self.handlers.remove(scheme).is_some()
    }

    pub fn has_scheme(&self, scheme: &str) -> bool {
        self.handlers.contains_key(scheme)
    }

    pub fn schemes(&self) -> Vec<String> {
        let mut names: Vec<String> = self.handlers.keys().cloned().collect();
        names.sort();
        names
    }

    /// Serve `url` when its scheme is registered, else `None`.
    /// The scheme is the part before "://"; URLs without it are
    /// never handled.
    pub fn serve(&self, url: &str) -> Option<Result<SchemeResponse, WebError>> {
        let scheme = url.split_once("://")?.0;
        self.handlers.get(scheme).map(|h| h(url))
    }
}

impl Default for WKURLSchemeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for WKURLSchemeRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WKURLSchemeRegistry")
            .field("schemes", &self.schemes())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_registry_serves_registered_schemes_only() {
        let mut r = WKURLSchemeRegistry::new();
        r.register("app", Box::new(|url| {
            Ok(SchemeResponse::html(200, &format!("<p>{url}</p>")))
        }));
        assert!(r.has_scheme("app"));
        let resp = r.serve("app://answer").unwrap().unwrap();
        assert_eq!(resp.status, 200);
        assert!(resp.body_string().contains("app://answer"));
        assert!(r.serve("https://example.com/").is_none());
        assert!(r.serve("noscheme").is_none());
        assert!(r.unregister("app"));
        assert!(!r.has_scheme("app"));
    }

    #[test]
    fn scheme_task_flow_records_start_and_data() {
        let mut handler =
            RecordingSchemeHandler::new(SchemeResponse::html(200, "<p>21</p>"));
        let mut task = WKURLSchemeTask::new("app://answer");
        assert_eq!(task.state(), SchemeTaskState::Running);
        handler.start_url_scheme_task(&mut task);
        assert_eq!(task.state(), SchemeTaskState::Finished);
        assert_eq!(task.response().unwrap().status, 200);
        assert_eq!(task.received_data(), b"<p>21</p>");
        assert_eq!(handler.started, vec!["app://answer".to_string()]);
        let mut stopped = WKURLSchemeTask::new("app://other");
        handler.stop_url_scheme_task(&mut stopped);
        assert_eq!(stopped.state(), SchemeTaskState::Failed);
        assert_eq!(stopped.error(), Some("task stopped"));
        assert_eq!(handler.stopped, vec!["app://other".to_string()]);
        // A finished task ignores further data and errors.
        task.did_receive_data(b"more");
        task.did_fail_with_error("late");
        assert_eq!(task.received_data(), b"<p>21</p>");
        assert_eq!(task.error(), None);
    }

    #[test]
    fn handler_errors_pass_through() {
        let mut r = WKURLSchemeRegistry::new();
        r.register(
            "app",
            Box::new(|_| Err(WebError::NavigationFailed("no such page".to_string()))),
        );
        assert!(matches!(
            r.serve("app://missing"),
            Some(Err(WebError::NavigationFailed(_)))
        ));
    }
}
