//! Probe gate (verify/iosurface-import-order): a
//! shader-read-only import of a shared FP16 IOSurface
//! waits for the writer another context already
//! submitted before creating its view, a writer
//! registered after the import's snapshot does not
//! block it, and a writer that never completes returns
//! the recorded timeout outcome at the bound instead of
//! stalling the importer. Semantics from iDroid
//! 644d828 (#435), round 29; no code copied.

use std::sync::Arc;
use std::time::{Duration, Instant};

use android_bridge::frame::{
    iosurface_scanout_frame_ordered_with_timeout, FrameSink,
};
use darwin_kernel::iokit::{
    iosurface_allocate, IOSurface, IOSurfaceContextId, IOSurfaceImportOutcome,
    IOSurfaceImportUsage, IOSURFACE_FORMAT_RGHA, IOSURFACE_IMPORT_WAIT_TIMEOUT,
};

const WRITER: IOSurfaceContextId = IOSurfaceContextId(1);
const COMPOSITOR: IOSurfaceContextId = IOSurfaceContextId(2);
const LATE_WRITER: IOSurfaceContextId = IOSurfaceContextId(3);

/// The oracle's shape: a shared FP16 surface one
/// context renders into and the compositor samples.
fn shared_fp16_surface() -> Arc<IOSurface> {
    Arc::new(IOSurface::new(
        iosurface_allocate(320, 240, IOSURFACE_FORMAT_RGHA, 8).unwrap(),
    ))
}

fn wait_for_import_in_flight(surface: &IOSurface) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while surface.writer_registry().imports_in_flight() == 0 {
        assert!(Instant::now() < deadline, "import never took its snapshot");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn probe_import_without_writers_creates_view_at_once() {
    let surface = shared_fp16_surface();
    let started = Instant::now();
    let import = surface.import_shader_read_only(COMPOSITOR);
    assert!(started.elapsed() < Duration::from_millis(250));
    assert_eq!(import.outcome, IOSurfaceImportOutcome::NoExternalWriters);
    assert_eq!(
        (
            import.view.width,
            import.view.height,
            import.view.pixel_format
        ),
        (320, 240, IOSURFACE_FORMAT_RGHA)
    );
    assert_eq!(IOSURFACE_IMPORT_WAIT_TIMEOUT, Duration::from_millis(500));
}

#[test]
fn probe_import_waits_for_submitted_writer() {
    // The writer submitted its render pass; the
    // compositor's shader-read-only import must not
    // create its view until that submission completes.
    // The elapsed lower bound is the ordering evidence.
    let surface = shared_fp16_surface();
    let writer = surface.register_writer(WRITER);
    let completer = {
        let surface = Arc::clone(&surface);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            assert!(surface.complete_writer(writer));
        })
    };
    let started = Instant::now();
    let import = surface.import_with_timeout(
        COMPOSITOR,
        IOSurfaceImportUsage::ShaderReadOnly,
        Duration::from_secs(10),
    );
    let elapsed = started.elapsed();
    completer.join().unwrap();
    assert!(elapsed >= Duration::from_millis(60), "elapsed {elapsed:?}");
    match import.outcome {
        IOSurfaceImportOutcome::Waited { writers, waited } => {
            assert_eq!(writers, 1);
            assert!(waited >= Duration::from_millis(60), "waited {waited:?}");
        }
        other => panic!("expected Waited, got {other:?}"),
    }
    assert_eq!(surface.writer_registry().stats().imports_waited, 1);
}

#[test]
fn probe_late_writer_does_not_block_import() {
    // A write submitted after the import's snapshot is
    // out of scope: the import returns on its snapshot
    // writers while the late writer is still pending,
    // and registry access succeeds throughout the wait.
    let surface = shared_fp16_surface();
    let writer = surface.register_writer(WRITER);
    let importer = {
        let surface = Arc::clone(&surface);
        std::thread::spawn(move || {
            surface.import_with_timeout(
                COMPOSITOR,
                IOSurfaceImportUsage::ShaderReadOnly,
                Duration::from_secs(10),
            )
        })
    };
    wait_for_import_in_flight(&surface);
    assert!(!importer.is_finished());
    let late = surface.register_writer(LATE_WRITER);
    assert_eq!(surface.writer_registry().pending_writer_count(), 2);
    assert!(surface.complete_writer(writer));
    let import = importer.join().unwrap();
    match import.outcome {
        IOSurfaceImportOutcome::Waited { writers, .. } => assert_eq!(writers, 1),
        other => panic!("expected Waited, got {other:?}"),
    }
    assert_eq!(surface.writer_registry().pending_writers(), vec![late]);
    assert!(surface.complete_writer(late));
}

#[test]
fn probe_import_timeout_is_bounded_and_recorded() {
    // A writer that never completes cannot stall the
    // importer: the bound expires, the view is created,
    // and the timeout outcome names the pending writer.
    let surface = shared_fp16_surface();
    let writer = surface.register_writer(WRITER);
    let started = Instant::now();
    let import = surface.import_with_timeout(
        COMPOSITOR,
        IOSurfaceImportUsage::ShaderReadOnly,
        Duration::from_millis(80),
    );
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(80), "elapsed {elapsed:?}");
    assert!(elapsed < Duration::from_secs(5), "elapsed {elapsed:?}");
    match import.outcome {
        IOSurfaceImportOutcome::TimedOut {
            writers, pending, ..
        } => {
            assert_eq!(writers, 1);
            assert_eq!(pending, vec![writer]);
        }
        other => panic!("expected TimedOut, got {other:?}"),
    }
    assert_eq!(import.view.context, COMPOSITOR);
    assert_eq!(surface.writer_registry().stats().import_timeouts, 1);
    assert!(surface.complete_writer(writer));
    let import = surface.import_shader_read_only(COMPOSITOR);
    assert_eq!(import.outcome, IOSurfaceImportOutcome::NoExternalWriters);
}
