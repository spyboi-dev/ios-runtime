//! App groups: a shared container directory per group id.
//! Two containers for the same group id point at the same
//! directory, so a file written through one is readable
//! through the other. The container lives under the host temp
//! directory; nothing leaves this machine.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What can go wrong with an app group container.
#[derive(Debug)]
pub enum GroupError {
    /// The group id is not shaped like `group.com.example.app`.
    InvalidGroupId(String),
    /// The file name contains a separator or is `.` or `..`.
    InvalidFileName(String),
    Io(io::Error),
}

impl fmt::Display for GroupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidGroupId(id) => write!(f, "invalid app group id {id}"),
            Self::InvalidFileName(name) => write!(f, "invalid file name {name}"),
            Self::Io(e) => write!(f, "app group io error: {e}"),
        }
    }
}

impl std::error::Error for GroupError {}

impl From<io::Error> for GroupError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// A shared container for one app group.
#[derive(Debug, Clone)]
pub struct AppGroupContainer {
    group_id: String,
    root: PathBuf,
}

impl AppGroupContainer {
    /// Resolve the container for `group_id`, creating its
    /// directory. Group ids start with `group.` and contain no
    /// path separators.
    pub fn new(group_id: &str) -> Result<Self, GroupError> {
        if !group_id.starts_with("group.")
            || group_id.contains('/')
            || group_id.contains('\\')
            || group_id.contains("..")
        {
            return Err(GroupError::InvalidGroupId(group_id.to_string()));
        }
        let root = std::env::temp_dir()
            .join("ios-runtime-app-groups")
            .join(group_id);
        fs::create_dir_all(&root)?;
        Ok(Self {
            group_id: group_id.to_string(),
            root,
        })
    }

    /// The group id this container belongs to.
    pub fn group_id(&self) -> &str {
        &self.group_id
    }

    /// The container directory on disk.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn check_name(name: &str) -> Result<(), GroupError> {
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name == ".."
            || name == "."
        {
            return Err(GroupError::InvalidFileName(name.to_string()));
        }
        Ok(())
    }

    /// Write a file into the shared container.
    pub fn write_file(&self, name: &str, contents: &[u8]) -> Result<(), GroupError> {
        Self::check_name(name)?;
        fs::write(self.root.join(name), contents)?;
        Ok(())
    }

    /// Read a file from the shared container.
    pub fn read_file(&self, name: &str) -> Result<Vec<u8>, GroupError> {
        Self::check_name(name)?;
        Ok(fs::read(self.root.join(name))?)
    }

    /// Whether a file exists in the shared container.
    pub fn file_exists(&self, name: &str) -> Result<bool, GroupError> {
        Self::check_name(name)?;
        Ok(self.root.join(name).exists())
    }

    /// The files in the container, sorted by name.
    pub fn list_files(&self) -> Result<Vec<String>, GroupError> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_group() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        format!("group.com.spyboy.test-{n}-{pid}", pid = std::process::id())
    }

    #[test]
    fn same_group_shares_files() {
        let group = unique_group();
        let a = AppGroupContainer::new(&group).unwrap();
        let b = AppGroupContainer::new(&group).unwrap();
        assert_eq!(a.root(), b.root());
        a.write_file("shared.txt", b"hello group").unwrap();
        assert_eq!(b.read_file("shared.txt").unwrap(), b"hello group");
        assert!(b.file_exists("shared.txt").unwrap());
        assert_eq!(a.list_files().unwrap(), vec!["shared.txt".to_string()]);
    }

    #[test]
    fn different_groups_do_not_share() {
        let first = AppGroupContainer::new(&unique_group()).unwrap();
        let second = AppGroupContainer::new(&unique_group()).unwrap();
        first.write_file("only-here.txt", b"private").unwrap();
        assert!(!second.file_exists("only-here.txt").unwrap());
    }

    #[test]
    fn bad_group_ids_are_rejected() {
        assert!(matches!(
            AppGroupContainer::new("com.example.app"),
            Err(GroupError::InvalidGroupId(_))
        ));
        assert!(matches!(
            AppGroupContainer::new("group.com/example"),
            Err(GroupError::InvalidGroupId(_))
        ));
        assert!(matches!(
            AppGroupContainer::new("group.com..example"),
            Err(GroupError::InvalidGroupId(_))
        ));
    }

    #[test]
    fn bad_file_names_are_rejected() {
        let container = AppGroupContainer::new(&unique_group()).unwrap();
        assert!(matches!(
            container.write_file("../escape.txt", b"x"),
            Err(GroupError::InvalidFileName(_))
        ));
        assert!(matches!(
            container.write_file("sub/file.txt", b"x"),
            Err(GroupError::InvalidFileName(_))
        ));
        assert!(matches!(
            container.read_file("missing.txt"),
            Err(GroupError::Io(_))
        ));
    }
}
