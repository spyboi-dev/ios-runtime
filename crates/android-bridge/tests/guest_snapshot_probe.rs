//! Guest session snapshots: the counter sample's sandbox
//! state is snapshotted at Count 2, mutated to Count 3,
//! restored, and relaunched back at Count 2. Cross-app
//! restore and a corrupted snapshot file are refused.
//!
//! Fixture: tests/fixtures/sample-counter-app.ipa.
//! Execution asserts run under qemu-aarch64; the snapshot
//! file operations themselves are host-plain.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/sample-counter-app.ipa")
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn temp_root() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join(format!("snapshot-probe-{}", std::process::id()))
}

type Session = android_bridge::hle_dispatch::RealAppSession;

fn launch() -> Session {
    let bytes = std::fs::read(fixture_path()).expect("counter fixture ipa");
    let session =
        android_bridge::hle_dispatch::launch_real_ipa_session_with_system(&bytes, Some(&system_root()))
            .expect("counter launch");
    let report = session.report();
    println!(
        "counter: dispatches={} guest_imp={} unknown={:?} fatal={:?} main_return={:?}",
        report.dispatch_count,
        session.guest_imp_calls(),
        report.unknown_dispatches,
        report.fatal,
        report.main_return
    );
    assert!(report.fatal.is_none(), "counter fatal: {:?}", report.fatal);
    session
}

fn tap_button(session: &mut Session, title: &str) {
    use android_bridge::touch::TouchPhase;
    let rects = session.button_rects();
    let (x, y, w, h, _) = rects
        .iter()
        .find(|(.., t)| t == title)
        .unwrap_or_else(|| {
            panic!(
                "button {title:?} present; have {:?}",
                rects.iter().map(|r| &r.4).collect::<Vec<_>>()
            )
        });
    let (cx, cy) = (*x + w / 2.0, *y + h / 2.0);
    session.touch_window(TouchPhase::Down, cx, cy).expect("touch down");
    assert!(
        session.touch_window(TouchPhase::Up, cx, cy).expect("touch up"),
        "tap {title} delivered"
    );
}

fn has_label(session: &Session, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

#[test]
fn snapshot_restores_counter_state() {
    let root = temp_root();
    let _ = std::fs::remove_dir_all(&root);
    let sandbox = root.join("sandbox");
    let snaps = root.join("snapshots");
    std::fs::create_dir_all(&sandbox).unwrap();
    android_bridge::guest_libsystem::set_sandbox_override(Some(sandbox.clone()));
    let app_id = "com.example.sample.counter";

    {
        let mut session = launch();
        if !session.report().executed {
            android_bridge::guest_libsystem::set_sandbox_override(None);
            return;
        }
        assert!(has_label(&session, "Count: 0"), "initial count");
        tap_button(&mut session, "Add one");
        tap_button(&mut session, "Add one");
        assert!(has_label(&session, "Count: 2"), "count 2 before snapshot");
    }

    let info = android_bridge::snapshot::snapshot_create(
        &sandbox,
        &snaps,
        app_id,
        "two",
        android_bridge::VERSION,
    )
    .expect("snapshot create");
    println!(
        "snapshot two: files={} bytes={} created={}",
        info.file_count, info.total_bytes, info.created_unix
    );
    assert!(info.file_count > 0, "snapshot holds files");
    let listed = android_bridge::snapshot::snapshot_list(&snaps, app_id).expect("list");
    assert_eq!(listed.len(), 1, "one snapshot listed");
    assert_eq!(listed[0].name, "two");

    // Mutate past the snapshot, then restore.
    {
        let mut session = launch();
        assert!(has_label(&session, "Count: 2"), "count 2 on relaunch");
        tap_button(&mut session, "Add one");
        assert!(has_label(&session, "Count: 3"), "count 3 after mutation");
    }
    let restored = android_bridge::snapshot::snapshot_restore(&sandbox, &snaps, app_id, "two")
        .expect("snapshot restore");
    println!(
        "restored two: files={} bytes={}",
        restored.file_count, restored.total_bytes
    );
    {
        let session = launch();
        assert!(
            has_label(&session, "Count: 2"),
            "count back to 2 after restore; labels: {:?}",
            session.ui_stats().label_texts
        );
        let unknown = session.unknown_dispatches();
        println!(
            "restored final: dispatches={} guest_imp={} unknown={:?}",
            session.report().dispatch_count,
            session.guest_imp_calls(),
            unknown
        );
        assert!(unknown.is_empty(), "unknown dispatches: {unknown:?}");
    }

    // Guards: another app id and a corrupted file refuse.
    let mismatch = android_bridge::snapshot::snapshot_restore(
        &sandbox,
        &snaps,
        "com.example.sample.notes",
        "two",
    );
    assert!(
        matches!(
            mismatch,
            Err(android_bridge::snapshot::SnapshotError::AppMismatch { .. })
        ),
        "cross-app restore refused: {mismatch:?}"
    );
    let victim = snaps.join(
        "two/sandbox/var/mobile/Containers/Data/Application/GuestApp/Documents/count.txt",
    );
    std::fs::write(&victim, "9").unwrap();
    let corrupt = android_bridge::snapshot::snapshot_restore(&sandbox, &snaps, app_id, "two");
    assert!(
        matches!(
            corrupt,
            Err(android_bridge::snapshot::SnapshotError::Corrupt(_))
        ),
        "corrupt restore refused: {corrupt:?}"
    );
    android_bridge::snapshot::snapshot_delete(&snaps, app_id, "two").expect("delete");
    assert!(
        android_bridge::snapshot::snapshot_list(&snaps, app_id)
            .unwrap()
            .is_empty(),
        "snapshot deleted"
    );

    android_bridge::guest_libsystem::set_sandbox_override(None);
    let _ = std::fs::remove_dir_all(&root);
}
