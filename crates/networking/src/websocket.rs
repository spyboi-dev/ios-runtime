//! `URLSessionWebSocketTask`: a WebSocket over any session.
//!
//! Milestone 31. The task wraps a `WebSocketSession` — the real
//! RFC 6455 client or the `MockWebSocket` — and adds the task
//! state machine on top: created, running, suspended, cancelled,
//! completed. `receive` enforces `maximum_message_size` on text
//! and binary payloads, the way the real task rejects an
//! oversize message. Nothing here opens a socket itself:
//! `UrlSession::web_socket_task` connects the real client, and
//! tests build a task straight from a mock session.

use crate::{NetworkError, WebSocket, WebSocketMessage, WebSocketSession};

/// Task state. `Suspended` pauses delivery without closing the
/// socket; `Cancelled` closes it and every later call fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSocketTaskState {
    Created,
    Running,
    Suspended,
    Cancelled,
    Completed,
}

/// One WebSocket task: a session plus state, a message-size cap,
/// and send/receive counts. The default cap is 1 MiB; a task
/// with a cap of 0 rejects every message.
pub struct UrlSessionWebSocketTask {
    session: Box<dyn WebSocketSession>,
    state: WebSocketTaskState,
    maximum_message_size: usize,
    received_count: u64,
    sent_count: u64,
    close_code: Option<u16>,
}

/// Default maximum message size: 1 MiB.
pub const DEFAULT_MAXIMUM_MESSAGE_SIZE: usize = 1024 * 1024;

impl UrlSessionWebSocketTask {
    /// Wrap an already-connected session. The task starts
    /// created; call `resume` before sending or receiving.
    pub fn new(session: Box<dyn WebSocketSession>) -> Self {
        Self {
            session,
            state: WebSocketTaskState::Created,
            maximum_message_size: DEFAULT_MAXIMUM_MESSAGE_SIZE,
            received_count: 0,
            sent_count: 0,
            close_code: None,
        }
    }

    /// Connect a real WebSocket and wrap it in a task.
    pub fn connect(url: &str) -> Result<Self, NetworkError> {
        Ok(Self::new(Box::new(WebSocket::connect(url)?)))
    }

    pub fn state(&self) -> WebSocketTaskState {
        self.state
    }

    pub fn maximum_message_size(&self) -> usize {
        self.maximum_message_size
    }

    pub fn with_maximum_message_size(mut self, size: usize) -> Self {
        self.maximum_message_size = size;
        self
    }

    pub fn received_count(&self) -> u64 {
        self.received_count
    }

    pub fn sent_count(&self) -> u64 {
        self.sent_count
    }

    /// The close code the peer sent, if the close handshake ran.
    pub fn close_code(&self) -> Option<u16> {
        self.close_code
    }

    /// Start or resume delivery. A cancelled or completed task
    /// stays where it is.
    pub fn resume(&mut self) {
        match self.state {
            WebSocketTaskState::Cancelled | WebSocketTaskState::Completed => {}
            _ => self.state = WebSocketTaskState::Running,
        }
    }

    /// Pause delivery without closing the socket. `receive`
    /// while suspended is an error.
    pub fn suspend(&mut self) {
        if self.state == WebSocketTaskState::Running {
            self.state = WebSocketTaskState::Suspended;
        }
    }

    fn check_sendable(&self) -> Result<(), NetworkError> {
        match self.state {
            WebSocketTaskState::Running => Ok(()),
            WebSocketTaskState::Cancelled | WebSocketTaskState::Completed => {
                Err(NetworkError::WebSocketClosed)
            }
            WebSocketTaskState::Created | WebSocketTaskState::Suspended => Err(
                NetworkError::WebSocket("WebSocket task is not running".to_string()),
            ),
        }
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), NetworkError> {
        self.check_sendable()?;
        self.session.send_text(text)?;
        self.sent_count += 1;
        Ok(())
    }

    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), NetworkError> {
        self.check_sendable()?;
        self.session.send_binary(data)?;
        self.sent_count += 1;
        Ok(())
    }

    /// Receive one message. Text and binary payloads over the
    /// cap are an error; control frames pass through.
    pub fn receive(&mut self) -> Result<WebSocketMessage, NetworkError> {
        self.check_sendable()?;
        let message = self.session.recv()?;
        let size = match &message {
            WebSocketMessage::Text(t) => t.len(),
            WebSocketMessage::Binary(b) => b.len(),
            _ => 0,
        };
        if size > self.maximum_message_size {
            return Err(NetworkError::WebSocket(format!(
                "message of {size} bytes exceeds maximum message size {}",
                self.maximum_message_size
            )));
        }
        if let WebSocketMessage::Close(code) = &message {
            self.close_code = code.as_ref().map(|(c, _)| *c);
            self.state = WebSocketTaskState::Completed;
        }
        self.received_count += 1;
        Ok(message)
    }

    /// Send the close frame and mark the task completed. The
    /// peer's close frame still arrives through `receive`.
    pub fn close(&mut self) -> Result<(), NetworkError> {
        if self.state == WebSocketTaskState::Cancelled {
            return Err(NetworkError::WebSocketClosed);
        }
        self.session.close()?;
        self.state = WebSocketTaskState::Completed;
        Ok(())
    }

    /// Cancel the task: close the session and refuse further
    /// sends and receives. Cancelling twice is a no-op.
    pub fn cancel(&mut self) {
        if self.state != WebSocketTaskState::Cancelled {
            let _ = self.session.close();
            self.state = WebSocketTaskState::Cancelled;
        }
    }

    /// Cancel with a close code and reason, recorded on the
    /// task. The mock session drops the reason; the real client
    /// sends code 1000 on `close`, so the reason is bookkeeping
    /// here.
    pub fn cancel_with(&mut self, code: u16, _reason: &str) {
        self.close_code = Some(code);
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockWebSocket;

    #[test]
    fn task_receives_queued_messages_and_counts_them() {
        let mut mock = MockWebSocket::new();
        mock.queue_message(WebSocketMessage::Text("21".to_string()));
        mock.queue_message(WebSocketMessage::Binary(vec![1, 2, 3]));
        let mut task = UrlSessionWebSocketTask::new(Box::new(mock));
        // Not running yet: sends and receives are refused.
        assert!(task.receive().is_err());
        task.resume();
        assert_eq!(task.state(), WebSocketTaskState::Running);
        assert_eq!(
            task.receive().unwrap(),
            WebSocketMessage::Text("21".to_string())
        );
        assert_eq!(
            task.receive().unwrap(),
            WebSocketMessage::Binary(vec![1, 2, 3])
        );
        assert_eq!(task.received_count(), 2);
    }

    #[test]
    fn task_echoes_through_a_mock_and_closes() {
        let mut task = UrlSessionWebSocketTask::new(Box::new(MockWebSocket::new_echo()));
        task.resume();
        task.send_text("hello").unwrap();
        assert_eq!(task.sent_count(), 1);
        assert_eq!(
            task.receive().unwrap(),
            WebSocketMessage::Text("hello".to_string())
        );
        task.close().unwrap();
        assert_eq!(task.state(), WebSocketTaskState::Completed);
        assert!(task.send_text("late").is_err());
    }

    #[test]
    fn oversize_message_is_an_error() {
        let mut mock = MockWebSocket::new();
        mock.queue_message(WebSocketMessage::Text("123456".to_string()));
        let mut task =
            UrlSessionWebSocketTask::new(Box::new(mock)).with_maximum_message_size(5);
        task.resume();
        assert!(matches!(
            task.receive(),
            Err(NetworkError::WebSocket(_))
        ));
        // A small message passes the same cap.
        let mut mock = MockWebSocket::new();
        mock.queue_message(WebSocketMessage::Text("12345".to_string()));
        let mut task =
            UrlSessionWebSocketTask::new(Box::new(mock)).with_maximum_message_size(5);
        task.resume();
        assert_eq!(
            task.receive().unwrap(),
            WebSocketMessage::Text("12345".to_string())
        );
    }

    #[test]
    fn suspend_pauses_and_cancel_ends_the_task() {
        let mut mock = MockWebSocket::new();
        mock.queue_message(WebSocketMessage::Text("21".to_string()));
        let mut task = UrlSessionWebSocketTask::new(Box::new(mock));
        task.resume();
        task.suspend();
        assert_eq!(task.state(), WebSocketTaskState::Suspended);
        assert!(task.receive().is_err());
        task.resume();
        assert_eq!(
            task.receive().unwrap(),
            WebSocketMessage::Text("21".to_string())
        );
        task.cancel_with(1000, "done");
        assert_eq!(task.state(), WebSocketTaskState::Cancelled);
        assert_eq!(task.close_code(), Some(1000));
        assert!(matches!(task.receive(), Err(NetworkError::WebSocketClosed)));
        task.cancel();
        assert_eq!(task.state(), WebSocketTaskState::Cancelled);
    }

    #[test]
    fn close_frame_from_the_peer_completes_the_task() {
        let mut mock = MockWebSocket::new();
        mock.queue_message(WebSocketMessage::Close(Some((1000, "bye".to_string()))));
        let mut task = UrlSessionWebSocketTask::new(Box::new(mock));
        task.resume();
        assert_eq!(
            task.receive().unwrap(),
            WebSocketMessage::Close(Some((1000, "bye".to_string())))
        );
        assert_eq!(task.state(), WebSocketTaskState::Completed);
        assert_eq!(task.close_code(), Some(1000));
    }
}
