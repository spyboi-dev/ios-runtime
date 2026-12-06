//! Integration tests that pack real images with `mkfs.erofs`
//! (the same flags the P3 packer uses) and read them back.
//!
//! When `mkfs.erofs` is not installed the tests print a note and
//! pass, so CI without erofs-utils stays green.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use erofs_reader::{is_erofs, ErofsError, ErofsImage};

const FIXED_UUID: &str = "12345678-1234-1234-1234-123456789abc";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A temporary source tree plus image path, removed on drop.
struct TempTree {
    root: PathBuf,
    src: PathBuf,
    image: PathBuf,
}

impl TempTree {
    fn new(tag: &str) -> TempTree {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "erofs-reader-test-{}-{tag}-{n}",
            std::process::id()
        ));
        let src = root.join("src");
        fs::create_dir_all(&src).expect("create temp src dir");
        TempTree {
            image: root.join("test.erofs"),
            root,
            src,
        }
    }

    fn write(&self, rel: &str, contents: &[u8]) {
        let path = self.src.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&path, contents).expect("write test file");
    }

    /// Packs the source tree with mkfs.erofs. Returns the image
    /// bytes, or `None` (skip) when mkfs.erofs is not installed.
    fn pack(&self, extra_args: &[&str]) -> Option<Vec<u8>> {
        let mut cmd = Command::new("mkfs.erofs");
        cmd.args(["-b4096", "-T", "0", "-U", FIXED_UUID])
            .args(extra_args)
            .arg(&self.image)
            .arg(&self.src);
        match cmd.output() {
            Ok(output) if output.status.success() => {
                Some(fs::read(&self.image).expect("read packed image"))
            }
            Ok(output) => panic!(
                "mkfs.erofs failed: {}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skipping: mkfs.erofs not installed");
                None
            }
            Err(err) => panic!("failed to spawn mkfs.erofs: {err}"),
        }
    }

    /// Packs with the production flags: no xattrs, all-root.
    fn pack_production(&self) -> Option<Vec<u8>> {
        self.pack(&["-x-1", "--all-root"])
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn open(bytes: Vec<u8>) -> ErofsImage {
    assert!(is_erofs(&bytes), "packed image must carry EROFS magic");
    ErofsImage::open(bytes).expect("open packed image")
}

fn assert_roundtrip(image: &ErofsImage, expected: &BTreeMap<String, Vec<u8>>) {
    let listed = image.list_files().expect("list files");
    let want: Vec<String> = expected.keys().cloned().collect();
    assert_eq!(listed, want, "list_files mismatch");
    for (path, contents) in expected {
        let got = image
            .read_file(path)
            .unwrap_or_else(|err| panic!("read {path}: {err}"));
        assert_eq!(&got, contents, "contents mismatch for {path}");
        assert!(image.exists(path), "exists({path}) must be true");
        // Leading-slash and ./ spellings resolve the same way.
        assert_eq!(image.read_file(&format!("/{path}")).unwrap(), *contents);
        assert_eq!(image.read_file(&format!("./{path}")).unwrap(), *contents);
    }
}

#[test]
fn roundtrip_production_flags() {
    let tree = TempTree::new("roundtrip");
    let mut expected: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut add = |tree: &TempTree, rel: &str, contents: Vec<u8>| {
        tree.write(rel, &contents);
        expected.insert(rel.to_string(), contents);
    };

    add(&tree, "empty", Vec::new());
    add(&tree, "onebyte", b"x".to_vec());
    add(&tree, "hello.txt", b"hello erofs".to_vec());
    add(&tree, "exact4096.bin", pattern(4096));
    add(&tree, "exact8192.bin", pattern(8192));
    add(&tree, "block_plus_one.bin", pattern(4097));
    add(&tree, "big.bin", pattern(100_000));
    add(&tree, "a/b/c/deep.txt", b"deeply nested".to_vec());
    add(&tree, "a/b/mid.bin", pattern(5000));
    add(&tree, "with space.txt", b"spaces in name".to_vec());
    add(&tree, "café.txt", b"unicode name".to_vec());
    for i in 0..300 {
        add(
            &tree,
            &format!("many/file-{i:03}.txt"),
            format!("content {i}\n").into_bytes(),
        );
    }

    let Some(bytes) = tree.pack_production() else {
        return;
    };
    let image = open(bytes);
    assert_roundtrip(&image, &expected);

    // Directories exist but are not files.
    assert!(image.exists("a/b"));
    assert!(image.exists("many"));
    assert!(image.exists(""));
    assert!(image.exists("/"));
    assert_eq!(image.read_file("a/b").unwrap_err(), ErofsError::NotAFile);
    assert_eq!(image.read_file("").unwrap_err(), ErofsError::NotAFile);

    // Missing paths are NotFound, and exists() agrees.
    assert_eq!(
        image.read_file("no/such/file").unwrap_err(),
        ErofsError::NotFound
    );
    assert_eq!(
        image.read_file("hello.txt/sub").unwrap_err(),
        ErofsError::NotFound
    );
    assert_eq!(
        image.read_file("../escape").unwrap_err(),
        ErofsError::NotFound
    );
    assert!(!image.exists("no/such/file"));
    assert!(!image.exists("../escape"));
}

#[test]
fn multi_block_directory_long_names() {
    // 600 long-named files force a directory spanning several
    // blocks; the last name in each full block is NUL-padded to
    // the block end and must be trimmed back to the real name.
    let tree = TempTree::new("bigdir");
    let mut expected: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..600 {
        let rel = format!("many/file-{i:04}-with-a-fairly-long-name.txt");
        let contents = format!("content {i}\n").into_bytes();
        tree.write(&rel, &contents);
        expected.insert(rel, contents);
    }
    tree.write("top.txt", b"top");
    expected.insert("top.txt".to_string(), b"top".to_vec());

    let Some(bytes) = tree.pack_production() else {
        return;
    };
    let image = open(bytes);
    assert_roundtrip(&image, &expected);
}

#[test]
fn truncated_and_corrupt_images_rejected() {
    let tree = TempTree::new("truncated");
    tree.write("big.bin", &pattern(100_000));
    tree.write("small.txt", b"small");
    let Some(bytes) = tree.pack_production() else {
        return;
    };

    // Cut in half: the superblock's block count no longer fits.
    let half = bytes[..bytes.len() / 2].to_vec();
    assert_eq!(
        ErofsImage::open(half).unwrap_err(),
        ErofsError::Truncated
    );

    // Cut inside the superblock.
    let short = bytes[..1100].to_vec();
    assert_eq!(
        ErofsImage::open(short).unwrap_err(),
        ErofsError::Truncated
    );

    // Magic destroyed.
    let mut bad_magic = bytes.clone();
    bad_magic[1024] ^= 0xff;
    assert!(!is_erofs(&bad_magic));
    assert_eq!(
        ErofsImage::open(bad_magic).unwrap_err(),
        ErofsError::NotErofs
    );

    // Trailing garbage after the declared blocks is ignored.
    let mut padded = bytes;
    padded.extend_from_slice(&[0xEE; 4096]);
    let image = open(padded);
    assert_eq!(image.read_file("small.txt").unwrap(), b"small");
}

#[test]
fn extended_inodes() {
    // Uids above 65535 do not fit the compact inode, so mkfs
    // emits 64-byte extended inodes.
    let tree = TempTree::new("extended");
    let mut expected: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (rel, contents) in [
        ("small.txt", b"extended inode".to_vec()),
        ("big.bin", pattern(100_000)),
        ("exact4096.bin", pattern(4096)),
        ("sub/nested.txt", b"nested".to_vec()),
    ] {
        tree.write(rel, &contents);
        expected.insert(rel.to_string(), contents);
    }

    let Some(bytes) = tree.pack(&["-x-1", "--force-uid=100000", "--force-gid=100000"]) else {
        return;
    };
    let image = open(bytes);
    assert_roundtrip(&image, &expected);
}

#[cfg(unix)]
#[test]
fn symlink_and_hardlink() {
    let tree = TempTree::new("links");
    tree.write("sub/real.txt", b"target-content");
    std::os::unix::fs::symlink("sub/real.txt", tree.src.join("link.txt"))
        .expect("create symlink");
    fs::hard_link(tree.src.join("sub/real.txt"), tree.src.join("hard.txt"))
        .expect("create hardlink");

    let Some(bytes) = tree.pack_production() else {
        return;
    };
    let image = open(bytes);

    // Hardlinks: both paths listed and readable.
    let listed = image.list_files().expect("list files");
    assert_eq!(listed, vec!["hard.txt", "sub/real.txt"]);
    assert_eq!(image.read_file("hard.txt").unwrap(), b"target-content");
    assert_eq!(image.read_file("sub/real.txt").unwrap(), b"target-content");

    // Symlink: exists, not listed, read_file returns target bytes.
    assert!(image.exists("link.txt"));
    assert_eq!(image.read_file("link.txt").unwrap(), b"sub/real.txt");
}

#[test]
fn inline_xattr_skip() {
    // A file carrying an inline xattr stores its tail after the
    // xattr area; reading it back proves the skip arithmetic.
    // Needs python3 to set the xattr; skip when unavailable.
    let tree = TempTree::new("xattr");
    let contents = pattern(5000);
    tree.write("with-xattr.bin", &contents);
    tree.write("plain.txt", b"plain");

    let set = Command::new("python3")
        .args([
            "-c",
            "import os,sys; os.setxattr(sys.argv[1], 'user.myattr', b'hello-xattr-value')",
        ])
        .arg(tree.src.join("with-xattr.bin"))
        .output();
    match set {
        Ok(output) if output.status.success() => {}
        _ => {
            eprintln!("skipping: cannot set xattr via python3");
            return;
        }
    }

    // Default xattr tolerance (-x2): xattrs are packed.
    let Some(bytes) = tree.pack(&["--all-root"]) else {
        return;
    };
    let image = open(bytes);
    assert_eq!(image.read_file("with-xattr.bin").unwrap(), contents);
    assert_eq!(image.read_file("plain.txt").unwrap(), b"plain");
}

#[test]
fn compressed_layout_rejected() {
    // A compressed image opens (compression features are handled
    // per-inode), but reading a compressed file is a typed
    // UnsupportedLayout error, while small inline files still read.
    let tree = TempTree::new("compressed");
    tree.write("big.bin", &pattern(100_000));
    tree.write("small.txt", b"small");

    let Some(bytes) = tree.pack(&["-x-1", "--all-root", "-zlz4"]) else {
        return;
    };
    let image = open(bytes);
    assert_eq!(
        image.read_file("big.bin").unwrap_err(),
        ErofsError::UnsupportedLayout(3)
    );
    assert_eq!(image.read_file("small.txt").unwrap(), b"small");
    // list_files only walks directories and must still succeed.
    assert_eq!(image.list_files().unwrap(), vec!["big.bin", "small.txt"]);
}

fn _unused(_path: &Path) {}
