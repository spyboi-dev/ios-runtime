//! Background downloads: `URLSessionDownloadTask` with resume data.
//!
//! Milestone 25. A download task fetches through the session's
//! transport in `Range` chunks, so it can pause mid-download into
//! resume data (URL + received bytes + total size) that survives
//! the session: serialize it, drop the session, restore it into a
//! new session, and the download continues where it stopped. The
//! chunk size is 64 bytes by default; a server that ignores the
//! `Range` header answers 200 with the whole body, and the task
//! takes that instead.

use crate::{
    upload::{UploadSession, UploadTask, UploadTaskState},
    NetworkError, UrlRequest, UrlSession,
};
use std::collections::HashMap;

const RESUME_MAGIC: &[u8; 8] = b"IOSRTRES";
const RESUME_VERSION: u32 = 1;

/// Download task state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadTaskState {
    Created,
    Running,
    Suspended,
    Completed,
    Failed,
    Cancelled,
}

/// Resume data: everything needed to continue a paused download
/// in a new session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeData {
    pub url: String,
    pub received: Vec<u8>,
    pub total: Option<u64>,
}

impl ResumeData {
    /// Versioned binary form: magic, version, URL length + URL,
    /// has-total flag + total, received length + received bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(RESUME_MAGIC);
        out.extend_from_slice(&RESUME_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.url.len() as u64).to_le_bytes());
        out.extend_from_slice(self.url.as_bytes());
        out.push(self.total.is_some() as u8);
        out.extend_from_slice(&self.total.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&(self.received.len() as u64).to_le_bytes());
        out.extend_from_slice(&self.received);
        out
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, NetworkError> {
        let invalid = || NetworkError::Transport("invalid resume data".to_string());
        let mut pos = 0usize;
        let take = |pos: &mut usize, len: usize| -> Result<Vec<u8>, NetworkError> {
            let end = pos.checked_add(len).ok_or_else(invalid)?;
            let v = data.get(*pos..end).ok_or_else(invalid)?.to_vec();
            *pos = end;
            Ok(v)
        };
        let magic = take(&mut pos, 8)?;
        if magic.as_slice() != RESUME_MAGIC {
            return Err(invalid());
        }
        let version = u32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        if version != RESUME_VERSION {
            return Err(invalid());
        }
        let url_len = u64::from_le_bytes(take(&mut pos, 8)?.try_into().unwrap()) as usize;
        let url = String::from_utf8(take(&mut pos, url_len)?).map_err(|_| invalid())?;
        let has_total = take(&mut pos, 1)?[0];
        let total_raw = u64::from_le_bytes(take(&mut pos, 8)?.try_into().unwrap());
        let total = if has_total == 1 { Some(total_raw) } else { None };
        let received_len = u64::from_le_bytes(take(&mut pos, 8)?.try_into().unwrap()) as usize;
        let received = take(&mut pos, received_len)?;
        Ok(ResumeData {
            url,
            received,
            total,
        })
    }
}

/// A background session event, in the order it happened. The
/// session records them; the delegate drains them. `SessionFinished`
/// fires once, when every task in the session is terminal
/// (completed, failed, or cancelled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundSessionEvent {
    DownloadCompleted(u32),
    DownloadFailed(u32, String),
    UploadCompleted(u32),
    UploadFailed(u32, String),
    SessionFinished,
}

/// One background download task.
#[derive(Debug, Clone)]
pub struct DownloadTask {
    pub id: u32,
    pub url: String,
    pub state: DownloadTaskState,
    pub received: Vec<u8>,
    pub total: Option<u64>,
}

/// A background download session over a `UrlSession`. Downloads
/// run in chunks through `run_step`; `run` loops steps to
/// completion. The session owns no threads: the caller drives it.
pub struct BackgroundDownloadSession {
    session: UrlSession,
    tasks: HashMap<u32, DownloadTask>,
    next_id: u32,
    chunk_size: u64,
    events: Vec<BackgroundSessionEvent>,
    session_finished_emitted: bool,
}

impl BackgroundDownloadSession {
    pub fn new(session: UrlSession) -> Self {
        Self {
            session,
            tasks: HashMap::new(),
            next_id: 1,
            chunk_size: 64,
            events: Vec::new(),
            session_finished_emitted: false,
        }
    }

    /// Events recorded so far, in order.
    pub fn events(&self) -> &[BackgroundSessionEvent] {
        &self.events
    }

    /// Take the recorded events, clearing the log.
    pub fn drain_events(&mut self) -> Vec<BackgroundSessionEvent> {
        std::mem::take(&mut self.events)
    }

    /// Emit `SessionFinished` once every task is terminal.
    fn maybe_emit_session_finished(&mut self) {
        if self.session_finished_emitted || self.tasks.is_empty() {
            return;
        }
        let all_terminal = self.tasks.values().all(|t| {
            matches!(
                t.state,
                DownloadTaskState::Completed
                    | DownloadTaskState::Failed
                    | DownloadTaskState::Cancelled
            )
        });
        if all_terminal {
            self.session_finished_emitted = true;
            self.events.push(BackgroundSessionEvent::SessionFinished);
        }
    }

    pub fn with_chunk_size(mut self, chunk_size: u64) -> Self {
        self.chunk_size = chunk_size.max(1);
        self
    }

    /// Start a download. Returns the task id.
    pub fn start_download(&mut self, url: &str) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.tasks.insert(
            id,
            DownloadTask {
                id,
                url: url.to_string(),
                state: DownloadTaskState::Created,
                received: Vec::new(),
                total: None,
            },
        );
        id
    }

    /// Fetch one chunk. A 206 answer appends the range and records
    /// the total from `Content-Range`; a 200 answer (the server
    /// ignored the range) takes the whole body. A 416 answer means
    /// the range is past the end, so the task completes when it
    /// already holds everything. Any other status fails the task.
    pub fn run_step(&mut self, id: u32) -> Result<DownloadTaskState, NetworkError> {
        let task = self
            .tasks
            .get_mut(&id)
            .ok_or_else(|| NetworkError::Transport(format!("unknown download task {id}")))?;
        match task.state {
            DownloadTaskState::Completed => return Ok(DownloadTaskState::Completed),
            DownloadTaskState::Cancelled => {
                return Err(NetworkError::Transport(format!(
                    "download task {id} is cancelled"
                )))
            }
            DownloadTaskState::Failed => {
                return Err(NetworkError::Transport(format!(
                    "download task {id} failed"
                )))
            }
            _ => {}
        }
        task.state = DownloadTaskState::Running;
        let start = task.received.len() as u64;
        let end = start + self.chunk_size - 1;
        let request = UrlRequest::get(&task.url)?.with_header(
            "Range",
            &format!("bytes={start}-{end}"),
        );
        let response = self.session.raw_task(&request);
        let task = self.tasks.get_mut(&id).unwrap();
        let outcome = match response {
            Ok(response) => match response.status {
                206 => {
                    if let Some(total) = parse_content_range_total(
                        response.header("Content-Range").unwrap_or(""),
                    ) {
                        task.total = Some(total);
                    }
                    task.received.extend_from_slice(&response.body);
                    if task.total == Some(task.received.len() as u64) {
                        task.state = DownloadTaskState::Completed;
                    }
                    Ok(task.state)
                }
                200 => {
                    let len = response.body.len() as u64;
                    task.total = Some(len);
                    task.received = response.body;
                    task.state = DownloadTaskState::Completed;
                    Ok(task.state)
                }
                416 => {
                    if task.total == Some(task.received.len() as u64) {
                        task.state = DownloadTaskState::Completed;
                        Ok(task.state)
                    } else {
                        task.state = DownloadTaskState::Failed;
                        Err(NetworkError::UnexpectedStatus(416))
                    }
                }
                status => {
                    task.state = DownloadTaskState::Failed;
                    Err(NetworkError::UnexpectedStatus(status))
                }
            },
            Err(e) => {
                task.state = DownloadTaskState::Failed;
                Err(e)
            }
        };
        // Record what the step did, then report it. A task that
        // completes emits one event, on the step that completed
        // it; later steps on a completed task return early above
        // and emit nothing.
        let state = self.tasks.get(&id).unwrap().state;
        match state {
            DownloadTaskState::Completed => {
                self.events
                    .push(BackgroundSessionEvent::DownloadCompleted(id));
            }
            DownloadTaskState::Failed => {
                let reason = match &outcome {
                    Err(e) => e.to_string(),
                    Ok(_) => "download failed".to_string(),
                };
                self.events
                    .push(BackgroundSessionEvent::DownloadFailed(id, reason));
            }
            _ => {}
        }
        self.maybe_emit_session_finished();
        outcome
    }

    /// Run a task to completion, one chunk at a time. Returns the
    /// full body.
    pub fn run(&mut self, id: u32) -> Result<Vec<u8>, NetworkError> {
        loop {
            match self.run_step(id)? {
                DownloadTaskState::Completed => {
                    return Ok(self.tasks.get(&id).unwrap().received.clone())
                }
                _ => continue,
            }
        }
    }

    /// Pause a task into resume data. Completed and cancelled
    /// tasks have nothing to resume, so they return None.
    pub fn pause(&mut self, id: u32) -> Option<ResumeData> {
        let task = self.tasks.get_mut(&id)?;
        match task.state {
            DownloadTaskState::Completed | DownloadTaskState::Cancelled => None,
            _ => {
                task.state = DownloadTaskState::Suspended;
                Some(ResumeData {
                    url: task.url.clone(),
                    received: task.received.clone(),
                    total: task.total,
                })
            }
        }
    }

    /// Restore a task from resume data. Returns the new task id.
    pub fn resume_from_data(&mut self, data: ResumeData) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.tasks.insert(
            id,
            DownloadTask {
                id,
                url: data.url,
                state: DownloadTaskState::Suspended,
                received: data.received,
                total: data.total,
            },
        );
        id
    }

    /// Cancel a task. Returns true when the task existed and was
    /// still active; cancelling an already cancelled or completed
    /// task returns false.
    pub fn cancel(&mut self, id: u32) -> bool {
        let cancelled = match self.tasks.get_mut(&id) {
            Some(task)
                if task.state != DownloadTaskState::Completed
                    && task.state != DownloadTaskState::Cancelled =>
            {
                task.state = DownloadTaskState::Cancelled;
                true
            }
            _ => false,
        };
        if cancelled {
            self.maybe_emit_session_finished();
        }
        cancelled
    }

    pub fn task(&self, id: u32) -> Option<&DownloadTask> {
        self.tasks.get(&id)
    }
}

/// A background upload session over a `UrlSession`. Uploads run
/// in chunks through the shared `UploadSession` machinery and
/// report the same session events downloads do: one
/// `UploadCompleted` or `UploadFailed` per task, then a single
/// `SessionFinished` once every task is terminal. Progress is
/// reported per chunk through the callback `run` takes.
pub struct BackgroundUploadSession {
    uploads: UploadSession,
    events: Vec<BackgroundSessionEvent>,
    session_finished_emitted: bool,
}

impl BackgroundUploadSession {
    pub fn new(session: UrlSession) -> Self {
        Self {
            uploads: UploadSession::new(session),
            events: Vec::new(),
            session_finished_emitted: false,
        }
    }

    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.uploads = self.uploads.with_chunk_size(chunk_size);
        self
    }

    pub fn events(&self) -> &[BackgroundSessionEvent] {
        &self.events
    }

    pub fn drain_events(&mut self) -> Vec<BackgroundSessionEvent> {
        std::mem::take(&mut self.events)
    }

    fn maybe_emit_session_finished(&mut self) {
        if self.session_finished_emitted {
            return;
        }
        if self
            .uploads
            .tasks()
            .iter()
            .all(|t| matches!(t.state, UploadTaskState::Completed | UploadTaskState::Failed | UploadTaskState::Cancelled))
            && !self.uploads.tasks().is_empty()
        {
            self.session_finished_emitted = true;
            self.events.push(BackgroundSessionEvent::SessionFinished);
        }
    }

    /// Start an upload. Returns the task id.
    pub fn start_upload(&mut self, url: &str, body: Vec<u8>) -> u32 {
        self.uploads.start_upload(url, body)
    }

    /// Send one chunk, calling `progress(sent, total)` after it.
    pub fn run_step(
        &mut self,
        id: u32,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<UploadTaskState, NetworkError> {
        let outcome = self.uploads.run_step(id);
        if outcome.is_ok() {
            if let Some(task) = self.uploads.task(id) {
                progress(task.sent, task.total);
            }
        }
        let state = self.uploads.task(id).map(|t| t.state);
        match state {
            Some(UploadTaskState::Completed) => {
                self.events
                    .push(BackgroundSessionEvent::UploadCompleted(id));
            }
            Some(UploadTaskState::Failed) => {
                let reason = match &outcome {
                    Err(e) => e.to_string(),
                    Ok(_) => "upload failed".to_string(),
                };
                self.events
                    .push(BackgroundSessionEvent::UploadFailed(id, reason));
            }
            _ => {}
        }
        self.maybe_emit_session_finished();
        outcome
    }

    /// Run a task to completion, calling `progress(sent, total)`
    /// after every chunk. Returns the task's final state.
    pub fn run(
        &mut self,
        id: u32,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<UploadTaskState, NetworkError> {
        loop {
            match self.run_step(id, progress)? {
                UploadTaskState::Completed => return Ok(UploadTaskState::Completed),
                _ => continue,
            }
        }
    }

    pub fn suspend(&mut self, id: u32) -> bool {
        self.uploads.suspend(id)
    }

    pub fn cancel(&mut self, id: u32) -> bool {
        let cancelled = self.uploads.cancel(id);
        if cancelled {
            self.maybe_emit_session_finished();
        }
        cancelled
    }

    pub fn task(&self, id: u32) -> Option<&UploadTask> {
        self.uploads.task(id)
    }
}

/// Total size from `Content-Range: bytes 0-63/256`.
fn parse_content_range_total(header: &str) -> Option<u64> {
    let after_slash = header.split('/').nth(1)?;
    after_slash.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HttpMethod, MockTransport, Transport, UrlResponse};
    use std::sync::Arc;

    fn mock_session() -> UrlSession {
        let body: Vec<u8> = (0u8..150).collect();
        let transport = MockTransport::new().with_response(
            HttpMethod::Get,
            "http://example.com/file.bin",
            UrlResponse {
                status: 200,
                headers: vec![("Content-Length".to_string(), "150".to_string())],
                body,
            },
        );
        UrlSession::new(Arc::new(transport))
    }

    #[test]
    fn pause_resume_round_trips_through_new_session() {
        let mut session = BackgroundDownloadSession::new(mock_session());
        let id = session.start_download("http://example.com/file.bin");
        assert_eq!(session.run_step(id).unwrap(), DownloadTaskState::Running);
        assert_eq!(session.task(id).unwrap().received.len(), 64);
        assert_eq!(session.task(id).unwrap().total, Some(150));
        let resume = session.pause(id).unwrap();
        assert_eq!(resume.received.len(), 64);
        assert_eq!(resume.total, Some(150));
        // Resume data survives the session: serialize, drop the
        // session, restore into a fresh one.
        let bytes = resume.to_bytes();
        drop(session);
        let restored = ResumeData::from_bytes(&bytes).unwrap();
        assert_eq!(restored.received.len(), 64);
        let mut session = BackgroundDownloadSession::new(mock_session());
        let id = session.resume_from_data(restored);
        let body = session.run(id).unwrap();
        assert_eq!(body.len(), 150);
        assert_eq!(body, (0u8..150).collect::<Vec<u8>>());
        assert_eq!(
            session.task(id).unwrap().state,
            DownloadTaskState::Completed
        );
    }

    #[test]
    fn resume_data_round_trips_and_rejects_garbage() {
        let data = ResumeData {
            url: "http://example.com/f".to_string(),
            received: vec![1, 2, 3],
            total: Some(100),
        };
        let bytes = data.to_bytes();
        assert_eq!(ResumeData::from_bytes(&bytes).unwrap(), data);
        assert!(ResumeData::from_bytes(b"garbage").is_err());
        let mut truncated = bytes.clone();
        truncated.truncate(10);
        assert!(ResumeData::from_bytes(&truncated).is_err());
    }

    #[test]
    fn session_events_record_completion_and_finish() {
        let mut session = BackgroundDownloadSession::new(mock_session());
        let id = session.start_download("http://example.com/file.bin");
        let body = session.run(id).unwrap();
        assert_eq!(body.len(), 150);
        assert_eq!(
            session.events(),
            &[
                BackgroundSessionEvent::DownloadCompleted(id),
                BackgroundSessionEvent::SessionFinished,
            ]
        );
        assert_eq!(session.drain_events().len(), 2);
        assert!(session.events().is_empty());
    }

    /// A transport that answers 500 to everything. The mock
    /// cannot do this for a download task: it slices the stored
    /// body for the Range header and answers 206 or 416.
    struct FailingTransport;

    impl Transport for FailingTransport {
        fn send(&self, _request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
            Ok(UrlResponse {
                status: 500,
                headers: vec![],
                body: Vec::new(),
            })
        }
    }

    #[test]
    fn session_events_record_failure_and_finish() {
        let mut session =
            BackgroundDownloadSession::new(UrlSession::new(Arc::new(FailingTransport)));
        let id = session.start_download("http://example.com/file.bin");
        assert!(session.run_step(id).is_err());
        assert_eq!(
            session.events(),
            &[
                BackgroundSessionEvent::DownloadFailed(
                    id,
                    "unexpected HTTP status 500".to_string()
                ),
                BackgroundSessionEvent::SessionFinished,
            ]
        );
        // A second task keeps the session from finishing until
        // it is terminal too.
        let mut session = BackgroundDownloadSession::new(mock_session());
        let first = session.start_download("http://example.com/file.bin");
        let second = session.start_download("http://example.com/file.bin");
        session.run(first).unwrap();
        assert!(!session
            .events()
            .contains(&BackgroundSessionEvent::SessionFinished));
        session.cancel(second);
        assert!(session
            .events()
            .contains(&BackgroundSessionEvent::SessionFinished));
    }

    #[test]
    fn cancel_and_unknown_task() {
        let mut session = BackgroundDownloadSession::new(mock_session());
        let id = session.start_download("http://example.com/file.bin");
        assert!(session.cancel(id));
        assert!(!session.cancel(id));
        assert_eq!(session.run_step(id).unwrap_err().to_string(), "transport error: download task 1 is cancelled");
        assert!(session.pause(id).is_none());
        assert!(session.run_step(99).is_err());
    }

    /// Host-only: a real local HTTP server that honors Range.
    /// qemu-aarch64 cannot reach it, so the mock test above is
    /// the one that runs there.
    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn download_against_local_range_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        use std::time::Duration;

        let body: Vec<u8> = (0u8..200).collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_body = body.clone();
        thread::spawn(move || {
            let body = server_body;
            // Serve four chunk requests (200 bytes in 64-byte
            // chunks), then stop.
            for _ in 0..4 {
                let Ok((mut socket, _)) = listener.accept() else {
                    return;
                };
                socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while head.len() < 8192 {
                    let Ok(n) = socket.read(&mut byte) else { return };
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&byte);
                    if head.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let head_str = String::from_utf8_lossy(&head).to_string();
                let range = head_str
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        if name.eq_ignore_ascii_case("range") {
                            Some(value.trim().to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                let (start, end) = range
                    .strip_prefix("bytes=")
                    .and_then(|r| r.split_once('-'))
                    .map(|(s, e)| {
                        (
                            s.parse::<usize>().unwrap_or(0),
                            e.parse::<usize>().unwrap_or(199),
                        )
                    })
                    .unwrap_or((0, 199));
                let end = end.min(199);
                let chunk = &body[start..=end];
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/200\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            chunk.len()
                        )
                        .as_bytes(),
                    )
                    .unwrap();
                socket.write_all(chunk).unwrap();
            }
        });
        let mut session =
            BackgroundDownloadSession::new(UrlSession::new(Arc::new(crate::TcpTransport::new())));
        let id = session.start_download(&format!("http://127.0.0.1:{port}/file.bin"));
        let out = session.run(id).unwrap();
        assert_eq!(out.len(), 200);
        assert_eq!(out, body);
    }

    fn mock_upload_session() -> UrlSession {
        let transport = MockTransport::new().with_response(
            HttpMethod::Put,
            "http://example.com/upload",
            UrlResponse {
                status: 200,
                headers: vec![],
                body: Vec::new(),
            },
        );
        UrlSession::new(Arc::new(transport))
    }

    #[test]
    fn background_upload_reports_progress_and_events() {
        let mut session = BackgroundUploadSession::new(mock_upload_session())
            .with_chunk_size(8);
        let body: Vec<u8> = (0u8..21).collect();
        let id = session.start_upload("http://example.com/upload", body);
        let mut progress = Vec::new();
        let state = session.run(id, &mut |sent, total| {
            progress.push((sent, total));
        });
        assert_eq!(state.unwrap(), UploadTaskState::Completed);
        assert_eq!(progress, vec![(8, 21), (16, 21), (21, 21)]);
        assert_eq!(
            session.events(),
            &[
                BackgroundSessionEvent::UploadCompleted(id),
                BackgroundSessionEvent::SessionFinished,
            ]
        );
    }

    #[test]
    fn background_upload_failure_records_failed_event_and_finish() {
        // No canned PUT response: the mock answers 404, which
        // fails the task.
        let mut session =
            BackgroundUploadSession::new(UrlSession::new(Arc::new(MockTransport::new())));
        let id = session.start_upload("http://example.com/upload", vec![1, 2, 3]);
        let mut progress = Vec::new();
        assert!(session.run(id, &mut |s, t| progress.push((s, t))).is_err());
        assert_eq!(
            session.events(),
            &[
                BackgroundSessionEvent::UploadFailed(
                    id,
                    "unexpected HTTP status 404".to_string()
                ),
                BackgroundSessionEvent::SessionFinished,
            ]
        );
        assert!(progress.is_empty());
    }
}
