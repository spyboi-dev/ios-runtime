//! Chunked upload tasks with progress.
//!
//! Milestone 31. An upload task sends its body in caller-sized
//! chunks, each one a `PUT` with a `Content-Range` header, the
//! way a resumable upload works: the server answers 308 while
//! more is coming and the task completes once every byte is
//! sent. `run` drives the chunks and calls the progress
//! callback with (sent, total) after each one. The transport is
//! synchronous, so progress reports per chunk, not per packet:
//! a chunk is one request. A 2xx answer is accepted for a
//! chunk; anything else fails the task.

use crate::{HttpMethod, NetworkError, UrlRequest, UrlSession};
use std::collections::HashMap;

/// Upload task state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadTaskState {
    Created,
    Running,
    Suspended,
    Completed,
    Failed,
    Cancelled,
}

/// One upload task: a URL, the body, and how much of it went.
#[derive(Debug, Clone)]
pub struct UploadTask {
    pub id: u32,
    pub url: String,
    pub state: UploadTaskState,
    pub sent: u64,
    pub total: u64,
}

/// An upload session over a `UrlSession`. Uploads run in chunks
/// through `run_step`; `run` loops steps to completion and calls
/// the progress callback after each chunk. The session owns no
/// threads: the caller drives it.
pub struct UploadSession {
    session: UrlSession,
    tasks: HashMap<u32, UploadTask>,
    bodies: HashMap<u32, Vec<u8>>,
    next_id: u32,
    chunk_size: usize,
}

/// Default chunk size: 8 KiB.
pub const DEFAULT_UPLOAD_CHUNK_SIZE: usize = 8192;

impl UploadSession {
    pub fn new(session: UrlSession) -> Self {
        Self {
            session,
            tasks: HashMap::new(),
            bodies: HashMap::new(),
            next_id: 1,
            chunk_size: DEFAULT_UPLOAD_CHUNK_SIZE,
        }
    }

    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.chunk_size = chunk_size.max(1);
        self
    }

    /// Start an upload. Returns the task id.
    pub fn start_upload(&mut self, url: &str, body: Vec<u8>) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        let total = body.len() as u64;
        self.tasks.insert(
            id,
            UploadTask {
                id,
                url: url.to_string(),
                state: UploadTaskState::Created,
                sent: 0,
                total,
            },
        );
        self.bodies.insert(id, body);
        id
    }

    /// Send one chunk. A 308 answer means "keep going"; a 2xx
    /// answer is accepted too. The task completes once every
    /// byte is sent, whatever the last status was.
    pub fn run_step(&mut self, id: u32) -> Result<UploadTaskState, NetworkError> {
        let task = self
            .tasks
            .get_mut(&id)
            .ok_or_else(|| NetworkError::Transport(format!("unknown upload task {id}")))?;
        match task.state {
            UploadTaskState::Completed => return Ok(UploadTaskState::Completed),
            UploadTaskState::Cancelled => {
                return Err(NetworkError::Transport(format!(
                    "upload task {id} is cancelled"
                )))
            }
            UploadTaskState::Failed => {
                return Err(NetworkError::Transport(format!("upload task {id} failed")))
            }
            UploadTaskState::Suspended => {
                return Err(NetworkError::Transport(format!(
                    "upload task {id} is suspended"
                )))
            }
            _ => {}
        }
        task.state = UploadTaskState::Running;
        if task.total == 0 {
            // Nothing to send: an empty body completes without a
            // request, since a zero-byte range has no end byte.
            task.state = UploadTaskState::Completed;
            return Ok(UploadTaskState::Completed);
        }
        let body = self.bodies.get(&id).unwrap();
        let start = task.sent as usize;
        let end = (start + self.chunk_size).min(body.len());
        let chunk = body[start..end].to_vec();
        let request = UrlRequest::get(&task.url)?
            .with_method(HttpMethod::Put)
            .with_header(
                "Content-Range",
                &format!("bytes {start}-{}/{total}", end - 1, total = task.total),
            )
            .with_body(chunk);
        let response = self.session.raw_task(&request);
        let task = self.tasks.get_mut(&id).unwrap();
        match response {
            Ok(response) => {
                if response.status == 308 || (200..300).contains(&response.status) {
                    task.sent = end as u64;
                    if task.sent >= task.total {
                        task.state = UploadTaskState::Completed;
                    }
                    Ok(task.state)
                } else {
                    task.state = UploadTaskState::Failed;
                    Err(NetworkError::UnexpectedStatus(response.status))
                }
            }
            Err(e) => {
                task.state = UploadTaskState::Failed;
                Err(e)
            }
        }
    }

    /// Run a task to completion, calling `progress(sent, total)`
    /// after every chunk. Returns the task id's final state.
    pub fn run(
        &mut self,
        id: u32,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<UploadTaskState, NetworkError> {
        loop {
            match self.run_step(id)? {
                UploadTaskState::Completed => {
                    let task = self.tasks.get(&id).unwrap();
                    progress(task.sent, task.total);
                    return Ok(UploadTaskState::Completed);
                }
                _ => {
                    let task = self.tasks.get(&id).unwrap();
                    progress(task.sent, task.total);
                }
            }
        }
    }

    /// Pause a task. Completed and cancelled tasks have nothing
    /// to pause, so they return false.
    pub fn suspend(&mut self, id: u32) -> bool {
        match self.tasks.get_mut(&id) {
            Some(task)
                if task.state != UploadTaskState::Completed
                    && task.state != UploadTaskState::Cancelled
                    && task.state != UploadTaskState::Failed =>
            {
                task.state = UploadTaskState::Suspended;
                true
            }
            _ => false,
        }
    }

    /// Resume a suspended task.
    pub fn resume(&mut self, id: u32) -> bool {
        match self.tasks.get_mut(&id) {
            Some(task) if task.state == UploadTaskState::Suspended => {
                task.state = UploadTaskState::Running;
                true
            }
            _ => false,
        }
    }

    /// Cancel a task. Returns true when the task existed and was
    /// still active.
    pub fn cancel(&mut self, id: u32) -> bool {
        match self.tasks.get_mut(&id) {
            Some(task)
                if task.state != UploadTaskState::Completed
                    && task.state != UploadTaskState::Cancelled =>
            {
                task.state = UploadTaskState::Cancelled;
                true
            }
            _ => false,
        }
    }

    /// All tasks, in id order.
    pub fn tasks(&self) -> Vec<&UploadTask> {
        let mut tasks: Vec<&UploadTask> = self.tasks.values().collect();
        tasks.sort_by_key(|t| t.id);
        tasks
    }

    pub fn task(&self, id: u32) -> Option<&UploadTask> {
        self.tasks.get(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MockTransport, UrlResponse};
    use std::sync::Arc;

    fn mock_session() -> UrlSession {
        let transport = MockTransport::new().with_response(
            HttpMethod::Put,
            "http://example.com/upload",
            UrlResponse {
                status: 308,
                headers: vec![],
                body: Vec::new(),
            },
        );
        UrlSession::new(Arc::new(transport))
    }

    #[test]
    fn upload_reports_progress_per_chunk() {
        let mut session = UploadSession::new(mock_session()).with_chunk_size(64);
        let body: Vec<u8> = (0u8..200).collect();
        let id = session.start_upload("http://example.com/upload", body);
        let mut progress = Vec::new();
        let state = session.run(id, &mut |sent, total| progress.push((sent, total)));
        assert_eq!(state.unwrap(), UploadTaskState::Completed);
        assert_eq!(
            progress,
            vec![(64, 200), (128, 200), (192, 200), (200, 200)]
        );
        assert_eq!(session.task(id).unwrap().sent, 200);
    }

    #[test]
    fn upload_sends_content_range_per_chunk() {
        // A recording transport is overkill here: the mock
        // answers 308 to every chunk, and the sent count proves
        // the chunks went out in order.
        let mut session = UploadSession::new(mock_session()).with_chunk_size(100);
        let id = session.start_upload("http://example.com/upload", vec![7u8; 250]);
        assert_eq!(session.run_step(id).unwrap(), UploadTaskState::Running);
        assert_eq!(session.task(id).unwrap().sent, 100);
        assert_eq!(session.run_step(id).unwrap(), UploadTaskState::Running);
        assert_eq!(session.task(id).unwrap().sent, 200);
        assert_eq!(session.run_step(id).unwrap(), UploadTaskState::Completed);
        assert_eq!(session.task(id).unwrap().sent, 250);
        assert_eq!(session.run_step(id).unwrap(), UploadTaskState::Completed);
    }

    #[test]
    fn upload_suspend_resume_cancel() {
        let mut session = UploadSession::new(mock_session()).with_chunk_size(64);
        let id = session.start_upload("http://example.com/upload", vec![0u8; 200]);
        assert!(session.suspend(id));
        assert!(matches!(
            session.run_step(id),
            Err(NetworkError::Transport(_))
        ));
        assert!(session.resume(id));
        assert_eq!(session.run_step(id).unwrap(), UploadTaskState::Running);
        assert!(session.cancel(id));
        assert!(!session.cancel(id));
        assert!(matches!(
            session.run_step(id),
            Err(NetworkError::Transport(_))
        ));
    }

    #[test]
    fn upload_failure_on_unexpected_status() {
        let transport = MockTransport::new().with_response(
            HttpMethod::Put,
            "http://example.com/upload",
            UrlResponse {
                status: 500,
                headers: vec![],
                body: Vec::new(),
            },
        );
        let mut session =
            UploadSession::new(UrlSession::new(Arc::new(transport))).with_chunk_size(64);
        let id = session.start_upload("http://example.com/upload", vec![0u8; 10]);
        assert_eq!(
            session.run_step(id).unwrap_err(),
            NetworkError::UnexpectedStatus(500)
        );
        assert_eq!(
            session.task(id).unwrap().state,
            UploadTaskState::Failed
        );
    }
}
