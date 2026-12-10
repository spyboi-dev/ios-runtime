//! Guest session snapshots: named copies of an app's
//! persistent sandbox state (Documents, Library including
//! the NSUserDefaults export, tmp). A snapshot is a
//! directory holding a copy of the sandbox tree plus a
//! `manifest.json` naming the app, the creation time, the
//! runtime version, and a SHA-256 digest per file. Restore
//! verifies the manifest and swaps the sandbox contents
//! back in. These are persistent-state snapshots, not
//! process-memory checkpoints: restoring relaunches the
//! app with the saved state in place.

use std::path::{Path, PathBuf};

/// One snapshot as listed for the launcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub name: String,
    pub app_id: String,
    pub created_unix: u64,
    pub runtime_version: String,
    pub file_count: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    InvalidName(String),
    AppMismatch { expected: String, found: String },
    NotFound(String),
    Corrupt(String),
    Io(String),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::InvalidName(n) => write!(f, "invalid snapshot name: {n}"),
            SnapshotError::AppMismatch { expected, found } => {
                write!(f, "snapshot belongs to {found}, not {expected}")
            }
            SnapshotError::NotFound(n) => write!(f, "snapshot not found: {n}"),
            SnapshotError::Corrupt(m) => write!(f, "snapshot corrupt: {m}"),
            SnapshotError::Io(m) => write!(f, "snapshot io: {m}"),
        }
    }
}

impl std::error::Error for SnapshotError {}

fn io_err(e: std::io::Error) -> SnapshotError {
    SnapshotError::Io(e.to_string())
}

/// Snapshot names become directory names; keep them to a
/// safe single component.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

struct FileEntry {
    rel: String,
    bytes: u64,
    sha256: String,
}

fn collect_files(root: &Path) -> Result<Vec<FileEntry>, SnapshotError> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map_err(io_err)?
            .map(|e| e.map(|e| e.path()).map_err(io_err))
            .collect::<Result<_, _>>()?;
        entries.sort();
        for path in entries {
            let meta = std::fs::metadata(&path).map_err(io_err)?;
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| SnapshotError::Io(e.to_string()))?
                    .to_string_lossy()
                    .replace('\\', "/");
                let data = std::fs::read(&path).map_err(io_err)?;
                out.push(FileEntry {
                    rel,
                    bytes: data.len() as u64,
                    sha256: sha256_hex(&data),
                });
            }
        }
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), SnapshotError> {
    std::fs::create_dir_all(dst).map_err(io_err)?;
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).map_err(io_err)? {
            let entry = entry.map_err(io_err)?;
            let path = entry.path();
            let rel = path
                .strip_prefix(src)
                .map_err(|e| SnapshotError::Io(e.to_string()))?;
            let target = dst.join(rel);
            let meta = std::fs::metadata(&path).map_err(io_err)?;
            if meta.is_dir() {
                std::fs::create_dir_all(&target).map_err(io_err)?;
                stack.push(path);
            } else if meta.is_file() {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(io_err)?;
                }
                std::fs::copy(&path, &target).map_err(io_err)?;
            }
        }
    }
    Ok(())
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Canonical text the manifest digest covers: one
/// `rel bytes sha256` line per file, sorted by path.
fn entries_digest(files: &[FileEntry]) -> String {
    let mut text = String::new();
    for f in files {
        text.push_str(&format!("{} {} {}\n", f.rel, f.bytes, f.sha256));
    }
    sha256_hex(text.as_bytes())
}

fn manifest_json(info: &SnapshotInfo, files: &[FileEntry]) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"app_id\": \"{}\",\n", json_escape(&info.app_id)));
    out.push_str(&format!("  \"name\": \"{}\",\n", json_escape(&info.name)));
    out.push_str(&format!("  \"created_unix\": {},\n", info.created_unix));
    out.push_str(&format!(
        "  \"runtime_version\": \"{}\",\n",
        json_escape(&info.runtime_version)
    ));
    out.push_str(&format!("  \"file_count\": {},\n", info.file_count));
    out.push_str(&format!("  \"total_bytes\": {},\n", info.total_bytes));
    out.push_str(&format!(
        "  \"manifest_sha256\": \"{}\",\n",
        entries_digest(files)
    ));
    out.push_str("  \"files\": [\n");
    for (i, f) in files.iter().enumerate() {
        let comma = if i + 1 == files.len() { "" } else { "," };
        out.push_str(&format!(
            "    {{\"path\": \"{}\", \"bytes\": {}, \"sha256\": \"{}\"}}{}\n",
            json_escape(&f.rel),
            f.bytes,
            f.sha256,
            comma
        ));
    }
    out.push_str("  ]\n}\n");
    out
}

fn json_string(text: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\": \"");
    let start = text.find(&pat)? + pat.len();
    let mut out = String::new();
    let mut chars = text[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                _ => return None,
            },
            c => out.push(c),
        }
    }
    None
}

fn json_u64(text: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\": ");
    let start = text.find(&pat)? + pat.len();
    let digits: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn parse_manifest(text: &str) -> Result<(SnapshotInfo, Vec<FileEntry>, String), SnapshotError> {
    let corrupt = |m: &str| SnapshotError::Corrupt(m.to_string());
    let info = SnapshotInfo {
        app_id: json_string(text, "app_id").ok_or_else(|| corrupt("app_id"))?,
        name: json_string(text, "name").ok_or_else(|| corrupt("name"))?,
        created_unix: json_u64(text, "created_unix").ok_or_else(|| corrupt("created_unix"))?,
        runtime_version: json_string(text, "runtime_version")
            .ok_or_else(|| corrupt("runtime_version"))?,
        file_count: json_u64(text, "file_count").ok_or_else(|| corrupt("file_count"))?,
        total_bytes: json_u64(text, "total_bytes").ok_or_else(|| corrupt("total_bytes"))?,
    };
    let digest = json_string(text, "manifest_sha256").ok_or_else(|| corrupt("manifest_sha256"))?;
    let mut files = Vec::new();
    let files_at = text.find("\"files\":").ok_or_else(|| corrupt("files"))?;
    let mut rest = &text[files_at..];
    while let Some(at) = rest.find("\"path\": \"") {
        rest = &rest[at..];
        let rel = json_string(rest, "path").ok_or_else(|| corrupt("file path"))?;
        let bytes = json_u64(rest, "bytes").ok_or_else(|| corrupt("file bytes"))?;
        let sha256 = json_string(rest, "sha256").ok_or_else(|| corrupt("file sha256"))?;
        files.push(FileEntry { rel, bytes, sha256 });
        rest = &rest[8..];
    }
    if files.len() as u64 != info.file_count {
        return Err(corrupt("file_count does not match files"));
    }
    Ok((info, files, digest))
}

fn read_manifest(dir: &Path) -> Result<(SnapshotInfo, Vec<FileEntry>, String), SnapshotError> {
    let text = std::fs::read_to_string(dir.join("manifest.json"))
        .map_err(|_| SnapshotError::Corrupt("manifest.json missing".to_string()))?;
    parse_manifest(&text)
}

fn verify_files(root: &Path, files: &[FileEntry]) -> Result<(), SnapshotError> {
    for f in files {
        let data = std::fs::read(root.join(&f.rel))
            .map_err(|_| SnapshotError::Corrupt(format!("missing file {}", f.rel)))?;
        if data.len() as u64 != f.bytes || sha256_hex(&data) != f.sha256 {
            return Err(SnapshotError::Corrupt(format!("digest mismatch {}", f.rel)));
        }
    }
    Ok(())
}

fn swap_into_place(staged: &Path, target: &Path) -> Result<(), SnapshotError> {
    let aside = target.with_extension(format!("old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&aside);
    let had_target = target.exists();
    if had_target {
        std::fs::rename(target, &aside).map_err(io_err)?;
    }
    match std::fs::rename(staged, target) {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&aside);
            Ok(())
        }
        Err(e) => {
            if had_target {
                let _ = std::fs::rename(&aside, target);
            }
            Err(io_err(e))
        }
    }
}

/// Create (or replace) snapshot `name` of `sandbox_root`
/// under `snapshots_root`. The copy lands in a temp
/// directory first and is renamed into place, so a failed
/// create never leaves a half-written snapshot.
pub fn snapshot_create(
    sandbox_root: &Path,
    snapshots_root: &Path,
    app_id: &str,
    name: &str,
    runtime_version: &str,
) -> Result<SnapshotInfo, SnapshotError> {
    if !valid_name(name) {
        return Err(SnapshotError::InvalidName(name.to_string()));
    }
    if !sandbox_root.is_dir() {
        return Err(SnapshotError::NotFound(format!(
            "sandbox {}",
            sandbox_root.display()
        )));
    }
    std::fs::create_dir_all(snapshots_root).map_err(io_err)?;
    let staged = snapshots_root.join(format!(".tmp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staged);
    let files = collect_files(sandbox_root)?;
    copy_tree(sandbox_root, &staged.join("sandbox"))?;
    let info = SnapshotInfo {
        name: name.to_string(),
        app_id: app_id.to_string(),
        created_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        runtime_version: runtime_version.to_string(),
        file_count: files.len() as u64,
        total_bytes: files.iter().map(|f| f.bytes).sum(),
    };
    std::fs::write(staged.join("manifest.json"), manifest_json(&info, &files)).map_err(io_err)?;
    swap_into_place(&staged, &snapshots_root.join(name))?;
    Ok(info)
}

/// Restore snapshot `name` into `sandbox_root`. Refuses a
/// snapshot recorded for a different app id, and verifies
/// every file digest before the swap.
pub fn snapshot_restore(
    sandbox_root: &Path,
    snapshots_root: &Path,
    app_id: &str,
    name: &str,
) -> Result<SnapshotInfo, SnapshotError> {
    if !valid_name(name) {
        return Err(SnapshotError::InvalidName(name.to_string()));
    }
    let dir = snapshots_root.join(name);
    if !dir.is_dir() {
        return Err(SnapshotError::NotFound(name.to_string()));
    }
    let (info, files, digest) = read_manifest(&dir)?;
    if info.app_id != app_id {
        return Err(SnapshotError::AppMismatch {
            expected: app_id.to_string(),
            found: info.app_id.clone(),
        });
    }
    if entries_digest(&files) != digest {
        return Err(SnapshotError::Corrupt("manifest digest mismatch".to_string()));
    }
    verify_files(&dir.join("sandbox"), &files)?;
    let parent = sandbox_root
        .parent()
        .ok_or_else(|| SnapshotError::Io("sandbox has no parent".to_string()))?;
    let staged = parent.join(format!(".restore-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staged);
    copy_tree(&dir.join("sandbox"), &staged)?;
    swap_into_place(&staged, sandbox_root)?;
    Ok(info)
}

/// Snapshots recorded for `app_id`, newest first.
pub fn snapshot_list(
    snapshots_root: &Path,
    app_id: &str,
) -> Result<Vec<SnapshotInfo>, SnapshotError> {
    let mut out = Vec::new();
    if !snapshots_root.is_dir() {
        return Ok(out);
    }
    for entry in std::fs::read_dir(snapshots_root).map_err(io_err)? {
        let entry = entry.map_err(io_err)?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Ok((info, _, _)) = read_manifest(&path) {
            if info.app_id == app_id {
                out.push(info);
            }
        }
    }
    out.sort_by(|a, b| b.created_unix.cmp(&a.created_unix).then(a.name.cmp(&b.name)));
    Ok(out)
}

pub fn snapshot_delete(
    snapshots_root: &Path,
    app_id: &str,
    name: &str,
) -> Result<(), SnapshotError> {
    if !valid_name(name) {
        return Err(SnapshotError::InvalidName(name.to_string()));
    }
    let dir = snapshots_root.join(name);
    if !dir.is_dir() {
        return Err(SnapshotError::NotFound(name.to_string()));
    }
    let (info, _, _) = read_manifest(&dir)?;
    if info.app_id != app_id {
        return Err(SnapshotError::AppMismatch {
            expected: app_id.to_string(),
            found: info.app_id,
        });
    }
    std::fs::remove_dir_all(&dir).map_err(io_err)
}

/// SHA-256 (FIPS 180-4), hex output. Local copy so the
/// bridge needs no extra dependency for digests.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let dir = base.join(format!("snapshot-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed_sandbox(root: &Path, count: &str) {
        let docs = root.join("var/mobile/Containers/Data/Application/GuestApp/Documents");
        let prefs =
            root.join("var/mobile/Containers/Data/Application/GuestApp/Library/Preferences");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&prefs).unwrap();
        std::fs::write(docs.join("count.txt"), count).unwrap();
        std::fs::write(prefs.join("defaults.txt"), "theme=dark\n").unwrap();
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn create_list_restore_delete_round_trip() {
        let root = temp_root("roundtrip");
        let sandbox = root.join("sandbox");
        let snaps = root.join("snapshots");
        seed_sandbox(&sandbox, "2");
        let info = snapshot_create(&sandbox, &snaps, "com.example.counter", "two", "0.138.0")
            .unwrap();
        assert_eq!(info.file_count, 2);
        assert_eq!(info.total_bytes, 1 + 11);
        seed_sandbox(&sandbox, "3");
        let listed = snapshot_list(&snaps, "com.example.counter").unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "two");
        let restored =
            snapshot_restore(&sandbox, &snaps, "com.example.counter", "two").unwrap();
        assert_eq!(restored.file_count, 2);
        let count = std::fs::read_to_string(
            sandbox.join("var/mobile/Containers/Data/Application/GuestApp/Documents/count.txt"),
        )
        .unwrap();
        assert_eq!(count, "2");
        snapshot_delete(&snaps, "com.example.counter", "two").unwrap();
        assert!(snapshot_list(&snaps, "com.example.counter").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_refuses_other_app_and_corruption() {
        let root = temp_root("guards");
        let sandbox = root.join("sandbox");
        let snaps = root.join("snapshots");
        seed_sandbox(&sandbox, "2");
        snapshot_create(&sandbox, &snaps, "com.example.counter", "two", "0.138.0").unwrap();
        let mismatch = snapshot_restore(&sandbox, &snaps, "com.example.notes", "two");
        assert!(matches!(mismatch, Err(SnapshotError::AppMismatch { .. })));
        let victim = snaps
            .join("two/sandbox/var/mobile/Containers/Data/Application/GuestApp/Documents/count.txt");
        std::fs::write(&victim, "9").unwrap();
        let corrupt = snapshot_restore(&sandbox, &snaps, "com.example.counter", "two");
        assert!(matches!(corrupt, Err(SnapshotError::Corrupt(_))));
        assert!(matches!(
            snapshot_create(&sandbox, &snaps, "com.example.counter", "../escape", "0.138.0"),
            Err(SnapshotError::InvalidName(_))
        ));
        let _ = std::fs::remove_dir_all(&root);
    }
}
