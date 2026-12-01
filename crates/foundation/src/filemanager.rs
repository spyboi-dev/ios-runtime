//! NSFileManager sandboxed to one root directory.
//!
//! Every path is relative to the root. Absolute paths and
//! `..` components that would leave the root are rejected with
//! `OutsideSandbox`, and nothing outside the root is read,
//! written, copied, moved, or removed. The root itself is the
//! empty path `""`.

use std::fmt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileManagerError {
    NotFound(String),
    AlreadyExists(String),
    NotADirectory(String),
    OutsideSandbox(String),
    Io(String),
}

impl fmt::Display for FileManagerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(p) => write!(f, "no such file or directory: {p}"),
            Self::AlreadyExists(p) => write!(f, "file already exists: {p}"),
            Self::NotADirectory(p) => write!(f, "not a directory: {p}"),
            Self::OutsideSandbox(p) => write!(f, "path leaves the sandbox: {p}"),
            Self::Io(m) => write!(f, "file operation failed: {m}"),
        }
    }
}

impl std::error::Error for FileManagerError {}

fn map_io(e: std::io::Error, path: &str) -> FileManagerError {
    match e.kind() {
        std::io::ErrorKind::NotFound => FileManagerError::NotFound(path.to_string()),
        std::io::ErrorKind::AlreadyExists => FileManagerError::AlreadyExists(path.to_string()),
        _ => FileManagerError::Io(e.to_string()),
    }
}

/// A file manager rooted at one directory.
pub struct NSFileManager {
    root: PathBuf,
}

impl NSFileManager {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve a relative path inside the root. Absolute paths
    /// and escapes above the root are rejected.
    fn resolve(&self, path: &str) -> Result<PathBuf, FileManagerError> {
        let given = Path::new(path);
        if given.is_absolute() {
            return Err(FileManagerError::OutsideSandbox(path.to_string()));
        }
        let mut resolved = self.root.clone();
        for component in given.components() {
            match component {
                Component::Normal(part) => resolved.push(part),
                Component::CurDir => {}
                Component::ParentDir => {
                    if !resolved.pop() || resolved.as_os_str().is_empty() {
                        return Err(FileManagerError::OutsideSandbox(path.to_string()));
                    }
                    if !resolved.starts_with(&self.root) {
                        return Err(FileManagerError::OutsideSandbox(path.to_string()));
                    }
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err(FileManagerError::OutsideSandbox(path.to_string()));
                }
            }
        }
        if !resolved.starts_with(&self.root) {
            return Err(FileManagerError::OutsideSandbox(path.to_string()));
        }
        Ok(resolved)
    }

    pub fn file_exists(&self, path: &str) -> bool {
        match self.resolve(path) {
            Ok(resolved) => resolved.exists(),
            Err(_) => false,
        }
    }

    pub fn is_directory(&self, path: &str) -> bool {
        match self.resolve(path) {
            Ok(resolved) => resolved.is_dir(),
            Err(_) => false,
        }
    }

    /// Create a directory. With `intermediate` true, missing
    /// parents are created too.
    pub fn create_directory(
        &self,
        path: &str,
        intermediate: bool,
    ) -> Result<(), FileManagerError> {
        let resolved = self.resolve(path)?;
        let result = if intermediate {
            std::fs::create_dir_all(&resolved)
        } else {
            std::fs::create_dir(&resolved)
        };
        result.map_err(|e| map_io(e, path))
    }

    /// Names in a directory, sorted. The directory must exist.
    pub fn contents_of_directory(&self, path: &str) -> Result<Vec<String>, FileManagerError> {
        let resolved = self.resolve(path)?;
        if !resolved.is_dir() {
            if !resolved.exists() {
                return Err(FileManagerError::NotFound(path.to_string()));
            }
            return Err(FileManagerError::NotADirectory(path.to_string()));
        }
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&resolved).map_err(|e| map_io(e, path))? {
            let entry = entry.map_err(|e| map_io(e, path))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    /// Write a file, creating it or overwriting it. The parent
    /// directory must already exist.
    pub fn create_file(&self, path: &str, bytes: &[u8]) -> Result<(), FileManagerError> {
        let resolved = self.resolve(path)?;
        std::fs::write(&resolved, bytes).map_err(|e| map_io(e, path))
    }

    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, FileManagerError> {
        let resolved = self.resolve(path)?;
        std::fs::read(&resolved).map_err(|e| map_io(e, path))
    }

    /// Copy a file. The destination must not exist.
    pub fn copy_item(&self, src: &str, dst: &str) -> Result<(), FileManagerError> {
        let src_path = self.resolve(src)?;
        let dst_path = self.resolve(dst)?;
        if !src_path.exists() {
            return Err(FileManagerError::NotFound(src.to_string()));
        }
        if dst_path.exists() {
            return Err(FileManagerError::AlreadyExists(dst.to_string()));
        }
        std::fs::copy(&src_path, &dst_path).map_err(|e| map_io(e, src))?;
        Ok(())
    }

    /// Move a file or directory. The destination must not exist.
    pub fn move_item(&self, src: &str, dst: &str) -> Result<(), FileManagerError> {
        let src_path = self.resolve(src)?;
        let dst_path = self.resolve(dst)?;
        if !src_path.exists() {
            return Err(FileManagerError::NotFound(src.to_string()));
        }
        if dst_path.exists() {
            return Err(FileManagerError::AlreadyExists(dst.to_string()));
        }
        std::fs::rename(&src_path, &dst_path).map_err(|e| map_io(e, src))
    }

    /// Remove a file or a directory tree.
    pub fn remove_item(&self, path: &str) -> Result<(), FileManagerError> {
        let resolved = self.resolve(path)?;
        if !resolved.exists() {
            return Err(FileManagerError::NotFound(path.to_string()));
        }
        let result = if resolved.is_dir() {
            std::fs::remove_dir_all(&resolved)
        } else {
            std::fs::remove_file(&resolved)
        };
        result.map_err(|e| map_io(e, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ios-rt-fm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn create_list_copy_move_remove() {
        let root = test_root("basic");
        let fm = NSFileManager::new(root.clone());
        fm.create_directory("docs", false).unwrap();
        fm.create_directory("docs/nested/deep", true).unwrap();
        assert!(fm.is_directory("docs/nested/deep"));
        fm.create_file("docs/a.txt", b"hello").unwrap();
        assert!(fm.file_exists("docs/a.txt"));
        assert_eq!(fm.read_file("docs/a.txt").unwrap(), b"hello");
        assert_eq!(
            fm.contents_of_directory("docs").unwrap(),
            vec!["a.txt".to_string(), "nested".to_string()]
        );
        fm.copy_item("docs/a.txt", "docs/b.txt").unwrap();
        assert_eq!(fm.read_file("docs/b.txt").unwrap(), b"hello");
        assert!(matches!(
            fm.copy_item("docs/a.txt", "docs/b.txt"),
            Err(FileManagerError::AlreadyExists(_))
        ));
        fm.move_item("docs/b.txt", "docs/c.txt").unwrap();
        assert!(!fm.file_exists("docs/b.txt"));
        assert!(fm.file_exists("docs/c.txt"));
        fm.remove_item("docs/c.txt").unwrap();
        assert!(!fm.file_exists("docs/c.txt"));
        fm.remove_item("docs").unwrap();
        assert!(!fm.file_exists("docs"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn escapes_and_absolute_paths_are_rejected() {
        let root = test_root("escape");
        let fm = NSFileManager::new(root.clone());
        fm.create_file("safe.txt", b"x").unwrap();
        assert!(matches!(
            fm.read_file("../safe.txt"),
            Err(FileManagerError::OutsideSandbox(_))
        ));
        assert!(matches!(
            fm.read_file("a/../../safe.txt"),
            Err(FileManagerError::OutsideSandbox(_))
        ));
        assert!(matches!(
            fm.read_file("/etc/passwd"),
            Err(FileManagerError::OutsideSandbox(_))
        ));
        assert!(!fm.file_exists("../safe.txt"));
        // A `..` that stays inside the root is fine.
        assert_eq!(fm.read_file("x/../safe.txt").unwrap(), b"x");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_paths_are_typed_errors() {
        let root = test_root("missing");
        let fm = NSFileManager::new(root.clone());
        assert!(matches!(
            fm.read_file("nope.txt"),
            Err(FileManagerError::NotFound(_))
        ));
        assert!(matches!(
            fm.contents_of_directory("nope"),
            Err(FileManagerError::NotFound(_))
        ));
        assert!(matches!(
            fm.copy_item("nope.txt", "dest.txt"),
            Err(FileManagerError::NotFound(_))
        ));
        assert!(matches!(
            fm.move_item("nope.txt", "dest.txt"),
            Err(FileManagerError::NotFound(_))
        ));
        assert!(matches!(
            fm.remove_item("nope.txt"),
            Err(FileManagerError::NotFound(_))
        ));
        fm.create_file("file.txt", b"x").unwrap();
        assert!(matches!(
            fm.contents_of_directory("file.txt"),
            Err(FileManagerError::NotADirectory(_))
        ));
        assert!(matches!(
            fm.create_directory("file.txt/sub", false),
            Err(FileManagerError::Io(_))
        ));
        let _ = std::fs::remove_dir_all(&root);
    }
}
