//! Guest system image sources: a plain directory tree or a
//! packed EROFS image file, behind one entry list.
//!
//! The P3 guest image ships as EROFS (one file, deterministic
//! packing, the same shape silike uses); the directory layout
//! stays as the build-time fallback and for tests. Both yield
//! (label, bytes) pairs for every framework binary under
//! `System/Library/Frameworks/<F>.framework/<F>` and every
//! dylib under `usr/lib`, sorted by label so load order and
//! slide assignment are identical across packagings.

use std::path::Path;

use objc_runtime::bridge::BridgeError;

fn is_framework_binary(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("System/Library/Frameworks/") else {
        return false;
    };
    let mut parts = rest.split('/');
    let (Some(bundle), Some(binary), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    bundle
        .strip_suffix(".framework")
        .map(|stem| stem == binary)
        .unwrap_or(false)
}

fn is_lib_dylib(path: &str) -> bool {
    // /usr/lib/*.dylib plus the Swift runtime subdirectory
    // /usr/lib/swift/*.dylib (the P2 guest components live
    // there, mirroring the real system layout).
    let Some(rest) = path.strip_prefix("usr/lib/") else {
        return false;
    };
    let name = rest.strip_prefix("swift/").unwrap_or(rest);
    !name.contains('/') && name.ends_with(".dylib")
}

fn entries_from_dir(root: &Path) -> Result<Vec<(String, Vec<u8>)>, BridgeError> {
    let mut labels: Vec<String> = Vec::new();
    let frameworks_dir = root.join("System/Library/Frameworks");
    if let Ok(entries) = std::fs::read_dir(&frameworks_dir) {
        let mut bundles: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().map(|ext| ext == "framework").unwrap_or(false))
            .collect();
        bundles.sort();
        for bundle in bundles {
            if let Some(stem) = bundle.file_stem().and_then(|s| s.to_str()) {
                if bundle.join(stem).is_file() {
                    labels.push(format!("System/Library/Frameworks/{stem}.framework/{stem}"));
                }
            }
        }
    }
    for lib_sub in ["usr/lib", "usr/lib/swift"] {
        let lib_dir = root.join(lib_sub);
        if let Ok(entries) = std::fs::read_dir(&lib_dir) {
            let mut names: Vec<String> = entries
                .flatten()
                .filter(|entry| entry.path().is_file())
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.ends_with(".dylib"))
                .collect();
            names.sort();
            for name in names {
                labels.push(format!("{lib_sub}/{name}"));
            }
        }
    }
    let mut out = Vec::new();
    for label in labels {
        let bytes = std::fs::read(root.join(&label))
            .map_err(|e| BridgeError::Dispatch(format!("system image {label}: {e}")))?;
        out.push((label, bytes));
    }
    Ok(out)
}

fn entries_from_erofs(bytes: Vec<u8>) -> Result<Vec<(String, Vec<u8>)>, BridgeError> {
    let image = erofs_reader::ErofsImage::open(bytes)
        .map_err(|e| BridgeError::Dispatch(format!("system image erofs: {e}")))?;
    let files = image
        .list_files()
        .map_err(|e| BridgeError::Dispatch(format!("system image erofs list: {e}")))?;
    let mut out = Vec::new();
    for path in files {
        if is_framework_binary(&path) || is_lib_dylib(&path) {
            let bytes = image
                .read_file(&path)
                .map_err(|e| BridgeError::Dispatch(format!("system image {path}: {e}")))?;
            out.push((path, bytes));
        }
    }
    Ok(out)
}

/// Survey stub class names recorded in the image root
/// (`stub-classes.txt`, one class per line), empty when the
/// image carries none. The dispatcher marks exactly these
/// classes as stubs; real guest classes sharing a merged
/// image (guest UIKit beside the UIKit stub remainder) stay
/// unmarked.
pub fn stub_class_names(root: &Path) -> Vec<String> {
    let text = if root.is_file() {
        let Ok(bytes) = std::fs::read(root) else {
            return Vec::new();
        };
        if !erofs_reader::is_erofs(&bytes) {
            return Vec::new();
        }
        let Ok(image) = erofs_reader::ErofsImage::open(bytes) else {
            return Vec::new();
        };
        match image.read_file("stub-classes.txt") {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => return Vec::new(),
        }
    } else {
        match std::fs::read_to_string(root.join("stub-classes.txt")) {
            Ok(text) => text,
            Err(_) => return Vec::new(),
        }
    };
    let mut names: Vec<String> = text
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// One file from the system image at `root` by image-relative
/// path (directory tree or packed EROFS), `None` when absent.
/// The prebind manifest and its patched dylibs ride the image
/// this way.
pub fn read_image_file(root: &Path, path: &str) -> Option<Vec<u8>> {
    if root.is_file() {
        let bytes = std::fs::read(root).ok()?;
        if !erofs_reader::is_erofs(&bytes) {
            return None;
        }
        let image = erofs_reader::ErofsImage::open(bytes).ok()?;
        return image.read_file(path).ok();
    }
    std::fs::read(root.join(path)).ok()
}

/// Every loadable guest dylib in the system image at `root`:
/// a directory tree, or an EROFS image file when `root` is a
/// regular file with the EROFS magic.
pub fn system_image_entries(root: &Path) -> Result<Vec<(String, Vec<u8>)>, BridgeError> {
    if root.is_file() {
        let bytes = std::fs::read(root)
            .map_err(|e| BridgeError::Dispatch(format!("system image {}: {e}", root.display())))?;
        if erofs_reader::is_erofs(&bytes) {
            return entries_from_erofs(bytes);
        }
        return Err(BridgeError::Dispatch(format!(
            "system image {} is a file but not an EROFS image",
            root.display()
        )));
    }
    entries_from_dir(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framework_binary_shape() {
        assert!(is_framework_binary(
            "System/Library/Frameworks/UIKit.framework/UIKit"
        ));
        assert!(!is_framework_binary(
            "System/Library/Frameworks/UIKit.framework/Info.plist"
        ));
        assert!(!is_framework_binary("usr/lib/libobjc.dylib"));
        assert!(is_lib_dylib("usr/lib/libfoo.dylib"));
        assert!(is_lib_dylib("usr/lib/swift/libswiftCore.dylib"));
        assert!(!is_lib_dylib("usr/lib/sub/libfoo.dylib"));
        assert!(!is_lib_dylib("usr/lib/swift/sub/libfoo.dylib"));
    }

    #[test]
    fn directory_entries_sorted_and_filtered() {
        let root = std::env::temp_dir().join(format!("guest-image-test-{}", std::process::id()));
        let fw = root.join("System/Library/Frameworks/Demo.framework");
        std::fs::create_dir_all(&fw).unwrap();
        std::fs::write(fw.join("Demo"), b"demo-binary").unwrap();
        std::fs::write(fw.join("Info.plist"), b"plist").unwrap();
        let lib = root.join("usr/lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("libdemo.dylib"), b"lib-binary").unwrap();
        std::fs::write(lib.join("notes.txt"), b"notes").unwrap();
        let swift_lib = lib.join("swift");
        std::fs::create_dir_all(&swift_lib).unwrap();
        std::fs::write(swift_lib.join("libswiftDemo.dylib"), b"swift-binary").unwrap();
        let entries = system_image_entries(&root).unwrap();
        let labels: Vec<&str> = entries.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "System/Library/Frameworks/Demo.framework/Demo",
                "usr/lib/libdemo.dylib",
                "usr/lib/swift/libswiftDemo.dylib"
            ]
        );
        assert_eq!(entries[0].1, b"demo-binary");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn stub_class_names_from_directory() {
        let root = std::env::temp_dir().join(format!("guest-image-stubs-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("stub-classes.txt"), "UIView\n\nMKMapView\nUIView\n").unwrap();
        assert_eq!(stub_class_names(&root), vec!["MKMapView", "UIView"]);
        std::fs::remove_dir_all(&root).ok();
        assert!(stub_class_names(&root).is_empty());
    }

    #[test]
    fn non_erofs_file_rejected() {
        let path = std::env::temp_dir().join(format!("guest-image-bad-{}", std::process::id()));
        std::fs::write(&path, b"not an image").unwrap();
        assert!(system_image_entries(&path).is_err());
        std::fs::remove_file(&path).ok();
    }
}
