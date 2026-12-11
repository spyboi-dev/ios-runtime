//! Host-storage statfs probe: total and free come from
//! one source, the host filesystem holding the guest data
//! directory, so guest-visible used space (total - free)
//! is never negative or invented.
//!
//! Covered: the shared host answer matches a direct
//! `statvfs` of the sandbox directory within block
//! rounding; the kernel statfs and statfs64 surfaces agree
//! with it; writing a known-size guest file into the
//! sandbox does not increase free space; a missing data
//! directory falls back to the fixed geometry with
//! free <= total.

use std::path::PathBuf;

use darwin_kernel::files::GuestFdTable;
use darwin_kernel::round4::{
    guest_statfs_for, host_statfs, ProcessFileBatch, STATFS_FALLBACK_TOTAL_BLOCKS,
    STATFS_FALLBACK_TOTAL_FILES,
};
use darwin_kernel::round5::{IpcArgs5, IpcBatch5};

fn temp_dir(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let dir = base.join(format!(
        "ios-rt-statfs-probe-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
fn direct_statvfs(dir: &std::path::Path) -> (u64, u64, u64) {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
    // SAFETY: statvfs writes into the zeroed struct.
    let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut vfs) };
    assert_eq!(rc, 0, "direct statvfs of probe dir");
    let block = if vfs.f_frsize != 0 {
        vfs.f_frsize as u64
    } else {
        vfs.f_bsize as u64
    };
    (block, vfs.f_blocks as u64, vfs.f_bfree as u64)
}

#[test]
fn guest_statfs_reads_host_storage() {
    let dir = temp_dir("host");
    android_bridge::set_sandbox_dir(&dir.to_string_lossy());
    let sandbox = android_bridge::guest_libsystem::sandbox_base();
    assert_eq!(sandbox, dir);

    // The shared host answer matches a direct statvfs of
    // the data directory: same block size and total, free
    // within a few blocks of drift between the two calls.
    let fs = host_statfs(&sandbox).expect("host statfs of sandbox dir");
    assert!(fs.block_size > 0 && fs.total_blocks > 0);
    assert!(fs.free_blocks <= fs.total_blocks);
    assert!(fs.available_blocks <= fs.free_blocks);
    let used = fs.total_blocks - fs.free_blocks;
    assert!(used <= fs.total_blocks);
    #[cfg(unix)]
    {
        let (block, total, free) = direct_statvfs(&sandbox);
        assert_eq!(fs.block_size, block);
        assert_eq!(fs.total_blocks, total);
        assert!(
            fs.free_blocks.abs_diff(free) <= 1024,
            "free {} vs direct {free}",
            fs.free_blocks
        );
    }

    // Kernel statfs surface reads the same host source.
    let table = GuestFdTable::new();
    let mut batch = ProcessFileBatch::new();
    batch.set_host_storage_dir(Some(sandbox.clone()));
    let kernel_fs = batch.statfs(&table);
    assert_eq!(kernel_fs.total_blocks, fs.total_blocks);
    assert_eq!(kernel_fs.block_size, fs.block_size);
    assert!(kernel_fs.free_blocks.abs_diff(fs.free_blocks) <= 1024);

    // statfs64 surface: dispatch returns free blocks from
    // the same host source.
    let mut batch5 = IpcBatch5::new();
    batch5.set_host_storage_dir(Some(sandbox.clone()));
    let free64 = batch5
        .dispatch(&mut GuestFdTable::new(), 345, &IpcArgs5::default())
        .expect("statfs64 dispatch");
    assert!(free64 >= 0);
    assert!((free64 as u64).abs_diff(fs.free_blocks) <= 1024);
    assert!((free64 as u64) <= fs.total_blocks);

    // Writing a known-size guest file into the sandbox
    // does not increase free space, and total is stable.
    let before = host_statfs(&sandbox).unwrap();
    let payload = vec![0x5au8; 8 * 1024 * 1024];
    std::fs::write(sandbox.join("probe-blob.bin"), &payload).unwrap();
    let after = host_statfs(&sandbox).unwrap();
    assert_eq!(after.total_blocks, before.total_blocks);
    assert!(
        after.free_blocks <= before.free_blocks,
        "free grew after writing 8 MiB: {} -> {}",
        before.free_blocks,
        after.free_blocks
    );
    assert!(after.total_blocks - after.free_blocks >= before.total_blocks - before.free_blocks);
    std::fs::remove_file(sandbox.join("probe-blob.bin")).unwrap();

    // Missing data directory: documented fixed geometry,
    // free <= total, never zeros.
    let missing = dir.join("does-not-exist");
    assert!(host_statfs(&missing).is_none());
    let fallback = guest_statfs_for(
        &table,
        Some(&missing),
        STATFS_FALLBACK_TOTAL_BLOCKS,
        STATFS_FALLBACK_TOTAL_FILES,
    );
    assert_eq!(fallback.total_blocks, STATFS_FALLBACK_TOTAL_BLOCKS);
    assert_eq!(fallback.free_blocks, fallback.total_blocks);
    assert!(fallback.block_size > 0);

    android_bridge::set_sandbox_dir("");
    let _ = std::fs::remove_dir_all(&dir);
}
