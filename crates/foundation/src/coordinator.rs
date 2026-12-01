//! NSFileCoordinator: coordinate file reads and writes with
//! file presenters.
//!
//! Milestone 32. Presenters register for a path and get a
//! notification before a coordinated read or write and after a
//! coordinated write. The coordinator works on real files:
//! reads return the bytes on disk, writes replace them. A
//! presenter is a name plus a notification log the host reads.

use std::cell::RefCell;
use std::fmt;
use std::path::Path;
use std::rc::Rc;

/// What can go wrong coordinating a file access.
#[derive(Debug)]
pub enum CoordinatorError {
    Io(String),
    UnknownPresenter(usize),
}

impl fmt::Display for CoordinatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "file error: {message}"),
            Self::UnknownPresenter(id) => write!(f, "unknown file presenter {id}"),
        }
    }
}

impl std::error::Error for CoordinatorError {}

impl From<std::io::Error> for CoordinatorError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// A file presenter: a name and the notifications it received.
/// Notifications are plain strings so the host can assert the
/// exact coordination sequence.
#[derive(Debug, Clone, Default)]
pub struct FilePresenter {
    pub name: String,
    pub notifications: Vec<String>,
}

/// NSFileCoordinator: presenters plus coordinated access. The
/// coordinator itself holds no file state; files live on disk.
#[derive(Default)]
pub struct NSFileCoordinator {
    presenters: Vec<Rc<RefCell<FilePresenter>>>,
}

impl NSFileCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a presenter. Returns its id for reading its
    /// notification log back.
    pub fn add_presenter(&mut self, name: &str) -> usize {
        self.presenters.push(Rc::new(RefCell::new(FilePresenter {
            name: name.to_string(),
            notifications: Vec::new(),
        })));
        self.presenters.len() - 1
    }

    pub fn presenter_notifications(
        &self,
        id: usize,
    ) -> Result<Vec<String>, CoordinatorError> {
        let presenter = self
            .presenters
            .get(id)
            .ok_or(CoordinatorError::UnknownPresenter(id))?;
        Ok(presenter.borrow().notifications.clone())
    }

    fn notify(&self, message: &str) {
        for presenter in &self.presenters {
            presenter.borrow_mut().notifications.push(message.to_string());
        }
    }

    /// Read a file under coordination: presenters hear about
    /// the read first, then `reader` runs over the bytes.
    pub fn coordinate_read<T>(
        &self,
        path: &Path,
        reader: impl FnOnce(&[u8]) -> Result<T, CoordinatorError>,
    ) -> Result<T, CoordinatorError> {
        self.notify(&format!("will read {}", path.display()));
        let bytes = std::fs::read(path)?;
        reader(&bytes)
    }

    /// Write a file under coordination: presenters hear about
    /// the write first, the bytes land on disk, then presenters
    /// hear that the file changed.
    pub fn coordinate_write(
        &self,
        path: &Path,
        bytes: &[u8],
    ) -> Result<(), CoordinatorError> {
        self.notify(&format!("will write {}", path.display()));
        std::fs::write(path, bytes)?;
        self.notify(&format!("did change {}", path.display()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ios-runtime-coord-{name}.txt"))
    }

    #[test]
    fn coordinated_write_then_read_round_trips_with_notifications() {
        let path = temp_path("write-read");
        let _ = std::fs::remove_file(&path);
        let mut coordinator = NSFileCoordinator::new();
        let id = coordinator.add_presenter("editor");
        coordinator.coordinate_write(&path, b"21").unwrap();
        let read = coordinator
            .coordinate_read(&path, |bytes| Ok(bytes.to_vec()))
            .unwrap();
        assert_eq!(read, b"21");
        let notes = coordinator.presenter_notifications(id).unwrap();
        assert_eq!(
            notes,
            vec![
                format!("will write {}", path.display()),
                format!("did change {}", path.display()),
                format!("will read {}", path.display()),
            ]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_missing_file_is_an_io_error_and_presenters_still_hear_the_read() {
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);
        let mut coordinator = NSFileCoordinator::new();
        let id = coordinator.add_presenter("watcher");
        let result = coordinator.coordinate_read(&path, |bytes| Ok(bytes.to_vec()));
        assert!(matches!(result, Err(CoordinatorError::Io(_))));
        let notes = coordinator.presenter_notifications(id).unwrap();
        assert_eq!(notes, vec![format!("will read {}", path.display())]);
        assert!(matches!(
            coordinator.presenter_notifications(99),
            Err(CoordinatorError::UnknownPresenter(99))
        ));
    }
}
