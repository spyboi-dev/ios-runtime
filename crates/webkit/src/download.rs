//! `WKDownload`: a file download started from a web view.
//! The download is a mock: the total size is known up front,
//! `advance` moves bytes in, and the state machine records
//! running, paused, finished, and cancelled. No bytes cross a
//! network; the point is the progress and state surface a guest
//! download delegate would see.

/// Download state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    Running,
    Paused,
    Finished,
    Cancelled,
}

/// Errors from download operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    /// The download is finished or cancelled; it cannot move.
    NotRunning,
    /// The download is already finished.
    AlreadyFinished,
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning => write!(f, "download is not running"),
            Self::AlreadyFinished => write!(f, "download is already finished"),
        }
    }
}

impl std::error::Error for DownloadError {}

/// `WKDownload`.
#[derive(Debug, Clone)]
pub struct WKDownload {
    pub url: String,
    pub destination: String,
    pub total_bytes: u64,
    downloaded_bytes: u64,
    state: DownloadState,
    /// Progress values recorded after each advance, 0.0 to 1.0.
    progress_log: Vec<f64>,
}

impl WKDownload {
    pub fn new(url: &str, destination: &str, total_bytes: u64) -> Self {
        Self {
            url: url.to_string(),
            destination: destination.to_string(),
            total_bytes,
            downloaded_bytes: 0,
            state: DownloadState::Running,
            progress_log: Vec::new(),
        }
    }

    pub fn state(&self) -> DownloadState {
        self.state
    }

    pub fn downloaded_bytes(&self) -> u64 {
        self.downloaded_bytes
    }

    /// Progress from 0.0 to 1.0. A zero-byte download is 1.0
    /// once started.
    pub fn progress(&self) -> f64 {
        if self.total_bytes == 0 {
            return 1.0;
        }
        self.downloaded_bytes as f64 / self.total_bytes as f64
    }

    pub fn progress_log(&self) -> &[f64] {
        &self.progress_log
    }

    /// Move `bytes` in. Clamps at the total and finishes the
    /// download when the total is reached.
    pub fn advance(&mut self, bytes: u64) -> Result<(), DownloadError> {
        if self.state != DownloadState::Running {
            return Err(DownloadError::NotRunning);
        }
        self.downloaded_bytes = (self.downloaded_bytes + bytes).min(self.total_bytes);
        self.progress_log.push(self.progress());
        if self.downloaded_bytes >= self.total_bytes {
            self.state = DownloadState::Finished;
        }
        Ok(())
    }

    pub fn pause(&mut self) -> Result<(), DownloadError> {
        if self.state != DownloadState::Running {
            return Err(DownloadError::NotRunning);
        }
        self.state = DownloadState::Paused;
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), DownloadError> {
        if self.state == DownloadState::Finished {
            return Err(DownloadError::AlreadyFinished);
        }
        if self.state != DownloadState::Paused {
            return Err(DownloadError::NotRunning);
        }
        self.state = DownloadState::Running;
        Ok(())
    }

    pub fn cancel(&mut self) {
        if self.state != DownloadState::Finished {
            self.state = DownloadState::Cancelled;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_advances_to_finished() {
        let mut d = WKDownload::new("https://example.com/file.zip", "/tmp/file.zip", 100);
        assert_eq!(d.progress(), 0.0);
        d.advance(25).unwrap();
        assert_eq!(d.progress(), 0.25);
        d.advance(100).unwrap();
        assert_eq!(d.downloaded_bytes(), 100);
        assert_eq!(d.progress(), 1.0);
        assert_eq!(d.state(), DownloadState::Finished);
        assert_eq!(d.progress_log(), &[0.25, 1.0]);
        assert!(d.advance(1).is_err());
    }

    #[test]
    fn download_pause_resume_cancel() {
        let mut d = WKDownload::new("https://example.com/a", "/tmp/a", 50);
        d.advance(10).unwrap();
        d.pause().unwrap();
        assert!(d.advance(10).is_err());
        d.resume().unwrap();
        d.advance(40).unwrap();
        assert_eq!(d.state(), DownloadState::Finished);
        d.cancel();
        assert_eq!(d.state(), DownloadState::Finished);
    }

    #[test]
    fn download_cancel_stops_progress() {
        let mut d = WKDownload::new("https://example.com/a", "/tmp/a", 50);
        d.advance(10).unwrap();
        d.cancel();
        assert_eq!(d.state(), DownloadState::Cancelled);
        assert_eq!(d.progress(), 0.2);
        assert!(d.advance(10).is_err());
        assert!(d.resume().is_err());
    }

    #[test]
    fn zero_byte_download_is_complete() {
        let d = WKDownload::new("https://example.com/empty", "/tmp/empty", 0);
        assert_eq!(d.progress(), 1.0);
    }
}
