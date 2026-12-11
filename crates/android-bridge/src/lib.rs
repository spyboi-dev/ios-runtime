//! C ABI and JNI bridge between the Android launcher and the
//! iOS runtime.
//!
//! Plain C exports (`ios_runtime_*`) are the testable surface.
//! The `Java_dev_spyboy_iosruntime_RuntimeBridge_*` functions are
//! the JNI entry points the launcher calls; they take no string
//! arguments so no JNI string marshalling is needed. The launcher
//! writes an optional `runtime.json` (bundle_id, executable,
//! bundle_path) into its files directory before calling init; when
//! the file is absent, defaults are used.
//!
//! `launch` runs the built-in guest proof program (`mov x0, #42;
//! ret`) through the native executor and returns the guest return
//! value. That proves the JNI path reaches real guest execution.
//! `load_ipa_bytes` loads a real `.ipa` instead: it runs the
//! IPA loader's launch sequence (parse, framework resolution,
//! initializers, app delegate lifecycle, window key and visible)
//! and then builds the launcher window from the loaded bundle,
//! so the frame calls render the loaded app's window. The guest
//! main is not run here; `run_main` in the IPA loader runs it
//! under qemu-aarch64.

#[cfg(target_arch = "aarch64")]
use guest_memory::RealMapping;
#[cfg(target_arch = "aarch64")]
use native_executor::{enter_guest, GuestState};
use ipa_loader::launch_ipa;
use runtime_core::{GuestApplication, RuntimeConfig, RuntimeError};
use std::ffi::{CStr, CString};

pub mod aaudio;
pub mod audio_out;
pub mod damage_present;
pub mod audit;
pub mod frame;
pub mod frame_pacer;
pub mod guest_image;
pub mod prebind;
pub mod crash_record;
pub mod startup_trail;
pub mod guest_quartzcore;
pub mod guest_libsystem;
pub mod guest_sockets;
pub mod guest_nib;
pub mod nib;
pub mod guest_media;
pub mod guest_metal;
pub mod snapshot;
pub mod guest_uikit;
pub mod haptics;
pub mod guest_xpc;
pub mod hle_dispatch;
pub mod lifeline;
pub mod round2;
pub mod touch;

pub use round2::{
    BridgeError, FrameQueue, FrameRateTracker, LaunchSession, LaunchState, QueuedFrame,
    TouchSequenceValidator,
};
use frame::{Frame, FrameCallback, FrameSink};
use std::os::raw::{c_char, c_int};
use std::path::PathBuf;
use std::sync::Mutex;
use coregraphics::{CGColor, CGRect};
use touch::{TouchInjector, TouchPhase};
use uikit::{UIKitRuntime, ViewId, WindowId};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Guest proof program: `mov x0, #42; ret`.
#[cfg(target_arch = "aarch64")]
const PROOF_CODE: [u8; 8] = [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];

/// The .ipa loaded through `load_ipa_bytes`, if any.
#[derive(Debug, Clone)]
pub struct LoadedIpa {
    pub bundle_id: String,
    pub bundle_name: String,
    pub version: String,
    /// Launch steps in order, from the IPA loader.
    pub log: Vec<String>,
}

/// A live guest app session. The session holds `Rc` state and
/// raw mappings, so it is not `Send` on its own; every access
/// goes through the `STATE` mutex, which serializes all use
/// (bridge activation is a per-call thread-local), so moving
/// the session between threads under that lock is sound.
struct SendSession(crate::hle_dispatch::RealAppSession);

// SAFETY: see the type comment. All session access happens
// while holding the STATE mutex.
unsafe impl Send for SendSession {}

#[derive(Default)]
struct BridgeState {
    config: Option<RuntimeConfig>,
    app: Option<GuestApplication>,
    ui: Option<UIKitRuntime>,
    demo_window: Option<WindowId>,
    demo_button: Option<ViewId>,
    loaded_ipa: Option<LoadedIpa>,
    frame_sink: FrameSink,
    touch: TouchInjector,
    /// The running guest app, when the real launch produced
    /// its own window.
    real_session: Option<SendSession>,
    /// The current window is the guest app's own window.
    window_is_guest: bool,
    /// Why the real launch fell back to the placeholder
    /// window; empty when the guest window is live.
    load_failure: String,
    /// User-facing reason the last IPA load failed (typed:
    /// unreadable file, parse failure, encrypted executable,
    /// launch failure); empty after a successful load. The
    /// launcher's failure dialog shows this instead of a
    /// bare error code.
    load_error: String,
}

static STATE: Mutex<BridgeState> = Mutex::new(BridgeState {
    config: None,
    app: None,
    ui: None,
    demo_window: None,
    demo_button: None,
    loaded_ipa: None,
    frame_sink: FrameSink::new(),
    touch: TouchInjector::new(),
    real_session: None,
    window_is_guest: false,
    load_failure: String::new(),
    load_error: String::new(),
});

/// Negative return codes. Positive values from `launch` are the
/// guest program's return value.
pub const ERR_NOT_INITIALIZED: c_int = -1;
pub const ERR_NO_APP: c_int = -2;
pub const ERR_UNSUPPORTED_HOST: c_int = -3;
pub const ERR_GUEST_FAILED: c_int = -4;
pub const ERR_NO_FRAME: c_int = -5;
pub const ERR_NO_WINDOW: c_int = -6;
pub const ERR_INVALID_ARG: c_int = -7;
pub const ERR_RENDER_FAILED: c_int = -8;
pub const ERR_IPA_FAILED: c_int = -9;
pub const ERR_SNAPSHOT_LIVE: c_int = -10;
pub const ERR_SNAPSHOT_FAILED: c_int = -11;

fn read_config_file() -> Option<GuestApplication> {
    // The launcher writes this file; the bridge reads it so the
    // JNI surface stays argument-free.
    let path = PathBuf::from("/data/data/dev.spyboy.iosruntime/files/runtime.json");
    let text = std::fs::read_to_string(path).ok()?;
    let bundle_id = field(&text, "bundle_id")?;
    let executable = field(&text, "executable")?;
    let bundle_path = field(&text, "bundle_path")?;
    Some(GuestApplication {
        bundle_id,
        executable,
        bundle_path: PathBuf::from(bundle_path),
    })
}

/// Minimal flat-JSON string field reader: `"key": "value"`.
fn field(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)?;
    let after = &text[start + needle.len()..];
    let after = after.trim_start().strip_prefix(':')?.trim_start();
    let after = after.strip_prefix('"')?;
    let end = after.find('"')?;
    Some(after[..end].to_string())
}

/// Initialize the runtime with the default config. Returns 0.
#[no_mangle]
pub extern "C" fn ios_runtime_init() -> c_int {
    let mut state = STATE.lock().unwrap();
    state.config = Some(RuntimeConfig::default());
    state.app = read_config_file().or_else(|| {
        Some(GuestApplication {
            bundle_id: "dev.spyboy.proof".to_string(),
            executable: "proof".to_string(),
            bundle_path: PathBuf::from("/data/data/dev.spyboy.iosruntime/files"),
        })
    });
    0
}

/// Load an application from C strings. Returns 0, or a negative
/// error code. A null or empty bundle id is rejected.
#[no_mangle]
pub extern "C" fn ios_runtime_load_app(
    bundle_id: *const c_char,
    executable: *const c_char,
    bundle_path: *const c_char,
) -> c_int {
    if bundle_id.is_null() || executable.is_null() || bundle_path.is_null() {
        return ERR_NO_APP;
    }
    let read = |p: *const c_char| unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
    let bundle_id = read(bundle_id);
    let executable = read(executable);
    let bundle_path = read(bundle_path);
    if bundle_id.is_empty() || executable.is_empty() {
        return ERR_NO_APP;
    }
    let mut state = STATE.lock().unwrap();
    if state.config.is_none() {
        return ERR_NOT_INITIALIZED;
    }
    state.app = Some(GuestApplication {
        bundle_id,
        executable,
        bundle_path: PathBuf::from(bundle_path),
    });
    0
}

/// Build the launcher window in a fresh runtime: a 200x200
/// white root view with a red label carrying `label_text` and a
/// "Tap" button, made key and visible. Returns the window and
/// the button.
fn build_launcher_window(
    label_text: &str,
) -> Result<(UIKitRuntime, WindowId, ViewId), ()> {
    let mut ui = UIKitRuntime::new();
    let root = ui
        .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
        .map_err(|_| ())?;
    if let Ok(v) = ui.view_mut(root) {
        v.background_color = Some(CGColor::white());
    }
    let label = ui
        .create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), label_text, 17.0)
        .map_err(|_| ())?;
    if let Ok(v) = ui.view_mut(label) {
        v.background_color = Some(CGColor::red());
    }
    let button = ui
        .create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap")
        .map_err(|_| ())?;
    if ui.add_subview(root, label).is_err() || ui.add_subview(root, button).is_err() {
        return Err(());
    }
    let vc = ui.create_controller("MainViewController");
    if let Some(ctrl) = ui.controllers.get_mut(&vc) {
        ctrl.load_view(root);
    }
    let window = ui.create_window();
    if ui.make_key_and_visible(window, vc).is_err() {
        return Err(());
    }
    Ok((ui, window, button))
}

/// Build the demo window: a 200x200 white root view with a red
/// label and a "Tap" button, made key and visible. The frame and
/// touch calls below operate on it. Returns 0, or
/// `ERR_NOT_INITIALIZED` when init has not run.
#[no_mangle]
pub extern "C" fn ios_runtime_setup_demo_window() -> c_int {
    let mut state = STATE.lock().unwrap();
    if state.config.is_none() {
        return ERR_NOT_INITIALIZED;
    }
    let (ui, window, button) = match build_launcher_window("Hello") {
        Ok(v) => v,
        Err(_) => return ERR_RENDER_FAILED,
    };
    state.demo_window = Some(window);
    state.demo_button = Some(button);
    state.ui = Some(ui);
    state.real_session = None;
    state.window_is_guest = false;
    state.load_failure.clear();
    0
}

/// Load an .ipa from its bytes: run the real launch (bind,
/// guest main, guest delegate, guest window) and keep the
/// session so the frame calls render the app's own window.
/// When the real launch fails or produces no guest window,
/// fall back to the placeholder launcher window and record
/// the reason in `load_failure`. Returns 0, or
/// `ERR_NOT_INITIALIZED` when init has not run,
/// `ERR_INVALID_ARG` for a null or empty buffer, or
/// `ERR_IPA_FAILED` when the .ipa does not parse or launch.
fn load_ipa_bytes_inner(bytes: &[u8]) -> c_int {
    if STATE.lock().unwrap().config.is_none() {
        return ERR_NOT_INITIALIZED;
    }
    // Classify parse failures up front so the launcher can
    // name the actual reason (not an IPA, damaged zip,
    // FairPlay-encrypted executable) instead of a bare
    // code. Launch paths below re-parse; the duplicate
    // parse is cheap next to a guest launch.
    if let Err(e) = ipa_loader::parse_ipa(bytes) {
        let mut state = STATE.lock().unwrap();
        state.load_error = e.user_facing();
        state.load_failure = format!("ipa parse failed: {e}");
        return ERR_IPA_FAILED;
    }
    crate::audio_out::reset();
    let failure = match crate::hle_dispatch::launch_real_ipa_session(bytes) {
        Ok(session) if session.window_is_guest() => {
            let report = session.report();
            let mut state = STATE.lock().unwrap();
            state.loaded_ipa = Some(LoadedIpa {
                bundle_id: report.bundle_id.clone(),
                bundle_name: report.bundle_name.clone(),
                version: report.version.clone(),
                log: report.log_lines.clone(),
            });
            state.real_session = Some(SendSession(session));
            state.window_is_guest = true;
            state.load_failure.clear();
            state.load_error.clear();
            state.ui = None;
            state.demo_window = None;
            state.demo_button = None;
            state.touch = TouchInjector::new();
            return 0;
        }
        Ok(session) => {
            let report = session.report();
            format!(
                "guest launch produced no window (executed {}, fatal {:?})",
                report.executed, report.fatal
            )
        }
        Err(e) => format!("real launch failed: {e}"),
    };
    // Staging lives under the guest sandbox base (the
    // launcher points it at an app-owned directory before
    // every load). The system temp dir is not writable by
    // an Android app, which used to fail every import whose
    // real launch fell back.
    let staging = guest_libsystem::sandbox_base().join("launcher-staging");
    if let Err(e) = std::fs::create_dir_all(&staging) {
        let mut state = STATE.lock().unwrap();
        state.load_error = format!(
            "The app could not be staged for launch ({}): {e}",
            staging.display()
        );
        state.load_failure = format!("{failure}; staging dir failed: {e}");
        return ERR_IPA_FAILED;
    }
    let launched = match launch_ipa(bytes, &staging, 3) {
        Ok(launched) => launched,
        Err(e) => {
            let mut state = STATE.lock().unwrap();
            state.load_error = e.user_facing();
            state.load_failure = format!("{failure}; placeholder launch failed: {e}");
            return ERR_IPA_FAILED;
        }
    };
    let (ui, window, button) = match build_launcher_window(&launched.bundle_name) {
        Ok(v) => v,
        Err(_) => return ERR_RENDER_FAILED,
    };
    let mut state = STATE.lock().unwrap();
    state.loaded_ipa = Some(LoadedIpa {
        bundle_id: launched.bundle_id,
        bundle_name: launched.bundle_name,
        version: launched.version,
        log: launched.log.iter().map(|s| s.to_string()).collect(),
    });
    state.demo_window = Some(window);
    state.demo_button = Some(button);
    state.ui = Some(ui);
    state.real_session = None;
    state.window_is_guest = false;
    state.load_failure = failure;
    state.load_error.clear();
    0
}

/// Load an .ipa from a byte buffer. See `load_ipa_bytes_inner`.
#[no_mangle]
pub extern "C" fn ios_runtime_load_ipa_bytes(data: *const u8, len: usize) -> c_int {
    if data.is_null() || len == 0 {
        return ERR_INVALID_ARG;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    load_ipa_bytes_inner(bytes)
}

/// Load an .ipa from a file path. Returns `ERR_IPA_FAILED` when
/// the file cannot be read.
#[no_mangle]
pub extern "C" fn ios_runtime_load_ipa_file(path: *const c_char) -> c_int {
    if path.is_null() {
        return ERR_INVALID_ARG;
    }
    let path = unsafe { CStr::from_ptr(path).to_string_lossy().into_owned() };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            let mut state = STATE.lock().unwrap();
            state.load_error = format!("The IPA file could not be read ({path}): {e}");
            state.load_failure = format!("ipa file read failed: {e}");
            return ERR_IPA_FAILED;
        }
    };
    load_ipa_bytes_inner(&bytes)
}

/// Render the demo window at `width` x `height` and deliver the
/// RGBA frame to the registered callback. Returns 0, or
/// `ERR_NO_WINDOW` when no demo window exists,
/// `ERR_INVALID_ARG` for a zero size, `ERR_RENDER_FAILED` when
/// the render fails.
#[no_mangle]
pub extern "C" fn ios_runtime_render_frame(width: u32, height: u32) -> c_int {
    if width == 0 || height == 0 {
        return ERR_INVALID_ARG;
    }
    let mut state = STATE.lock().unwrap();
    if let Some(session) = state.real_session.as_mut() {
        let Some((w, h, rgba)) = session.0.render_frame(width, height) else {
            return ERR_RENDER_FAILED;
        };
        state.frame_sink.deliver(Frame {
            width: w,
            height: h,
            stride: w,
            rgba,
        });
        return 0;
    }
    let (ui, window) = match (&state.ui, state.demo_window) {
        (Some(ui), Some(w)) => (ui, w),
        _ => return ERR_NO_WINDOW,
    };
    let rendered = match ui.render_window_to_rgba(window, width as usize, height as usize) {
        Ok(f) => f,
        Err(_) => return ERR_RENDER_FAILED,
    };
    state.frame_sink.deliver(Frame {
        width: rendered.width as u32,
        height: rendered.height as u32,
        stride: rendered.stride as u32,
        rgba: rendered.rgba,
    });
    0
}

/// Present a frame only when the pacer fires (a guest
/// commit is due under the commit-vsync rule, or a grid
/// tick is due for active display links). Delivers the
/// frame like `ios_runtime_render_frame` when one
/// presents. Returns 1 when a frame was delivered, 0
/// when the presenter should wait for the next poll,
/// `ERR_INVALID_ARG` for a zero size, `ERR_RENDER_FAILED`
/// when a due render fails, `ERR_NO_WINDOW` with no
/// session. The launcher polls this at vsync and after
/// each touch; renders start at commit time instead of
/// at the next timer tick. The demo window has no pacer
/// and presents on every call.
#[no_mangle]
pub extern "C" fn ios_runtime_present_if_due(width: u32, height: u32) -> c_int {
    if width == 0 || height == 0 {
        return ERR_INVALID_ARG;
    }
    let mut state = STATE.lock().unwrap();
    if let Some(session) = state.real_session.as_mut() {
        let Some((w, h, rgba)) = session.0.present_if_due(width, height) else {
            return 0;
        };
        state.frame_sink.deliver(Frame {
            width: w,
            height: h,
            stride: w,
            rgba,
        });
        return 1;
    }
    let (ui, window) = match (&state.ui, state.demo_window) {
        (Some(ui), Some(w)) => (ui, w),
        _ => return ERR_NO_WINDOW,
    };
    let rendered = match ui.render_window_to_rgba(window, width as usize, height as usize) {
        Ok(f) => f,
        Err(_) => return ERR_RENDER_FAILED,
    };
    state.frame_sink.deliver(Frame {
        width: rendered.width as u32,
        height: rendered.height as u32,
        stride: rendered.stride as u32,
        rgba: rendered.rgba,
    });
    1
}

/// Register the frame push callback, or clear it with a null
/// pointer. Always returns 0.
#[no_mangle]
pub extern "C" fn ios_runtime_register_frame_callback(cb: Option<FrameCallback>) -> c_int {
    let mut state = STATE.lock().unwrap();
    state.frame_sink.register_callback(cb);
    0
}

/// Copy the latest frame's RGBA bytes into `dst` (at most `len`
/// bytes) and write its width and height to the out parameters.
/// Returns the bytes copied, or `ERR_NO_FRAME` when nothing has
/// rendered yet, `ERR_INVALID_ARG` for a null pointer or a buffer
/// too small.
#[no_mangle]
pub extern "C" fn ios_runtime_pull_frame(
    dst: *mut u8,
    len: usize,
    width_out: *mut u32,
    height_out: *mut u32,
) -> c_int {
    if dst.is_null() || width_out.is_null() || height_out.is_null() {
        return ERR_INVALID_ARG;
    }
    let state = STATE.lock().unwrap();
    let Some((width, height, _stride)) = state.frame_sink.latest_dimensions() else {
        return ERR_NO_FRAME;
    };
    let dst_slice = unsafe { std::slice::from_raw_parts_mut(dst, len) };
    match state.frame_sink.pull(dst_slice) {
        -1 => ERR_NO_FRAME,
        -2 => ERR_INVALID_ARG,
        n => {
            unsafe {
                *width_out = width;
                *height_out = height;
            }
            n
        }
    }
}

/// Write the latest frame's width and height to the out
/// parameters. Returns 0, or `ERR_NO_FRAME` when nothing has
/// rendered yet, `ERR_INVALID_ARG` for a null pointer.
#[no_mangle]
pub extern "C" fn ios_runtime_frame_dimensions(width_out: *mut u32, height_out: *mut u32) -> c_int {
    if width_out.is_null() || height_out.is_null() {
        return ERR_INVALID_ARG;
    }
    let state = STATE.lock().unwrap();
    match state.frame_sink.latest_dimensions() {
        Some((width, height, _)) => {
            unsafe {
                *width_out = width;
                *height_out = height;
            }
            0
        }
        None => ERR_NO_FRAME,
    }
}

fn touch_event(phase: TouchPhase, x: f32, y: f32) -> c_int {
    let mut guard = STATE.lock().unwrap();
    if let Some(session) = guard.real_session.as_mut() {
        // The guest window hit-tests the touch and a completed
        // press delivers to the guest handler; 1 only when a
        // delivery reached a handler.
        return match session.0.touch_square(phase, x, y) {
            Ok(true) => 1,
            Ok(false) => 0,
            Err(_) => ERR_NO_WINDOW,
        };
    }
    let BridgeState {
        ui,
        touch,
        demo_window,
        ..
    } = &mut *guard;
    let window = match demo_window {
        Some(w) => *w,
        None => return ERR_NO_WINDOW,
    };
    let ui = match ui.as_mut() {
        Some(ui) => ui,
        None => return ERR_NO_WINDOW,
    };
    match touch.inject(ui, window, phase, x, y) {
        Ok(pressed) => {
            if pressed {
                1
            } else {
                0
            }
        }
        Err(_) => ERR_NO_WINDOW,
    }
}

/// Touch down at window coordinates `(x, y)`. Returns 0, or
/// `ERR_NO_WINDOW` when no demo window exists.
#[no_mangle]
pub extern "C" fn ios_runtime_touch_down(x: f32, y: f32) -> c_int {
    touch_event(TouchPhase::Down, x, y)
}

/// Touch move at window coordinates `(x, y)`. Returns 0, or
/// `ERR_NO_WINDOW` when no demo window exists.
#[no_mangle]
pub extern "C" fn ios_runtime_touch_move(x: f32, y: f32) -> c_int {
    touch_event(TouchPhase::Move, x, y)
}

/// Touch up at window coordinates `(x, y)`. Returns 1 when the
/// lift pressed a button, 0 otherwise, `ERR_NO_WINDOW` when no
/// demo window exists.
#[no_mangle]
pub extern "C" fn ios_runtime_touch_up(x: f32, y: f32) -> c_int {
    touch_event(TouchPhase::Up, x, y)
}

/// Touch cancelled at window coordinates `(x, y)`. Never
/// presses. Returns 0, or `ERR_NO_WINDOW` when no demo window
/// exists.
#[no_mangle]
pub extern "C" fn ios_runtime_touch_cancel(x: f32, y: f32) -> c_int {
    touch_event(TouchPhase::Cancel, x, y)
}

/// The demo button's view id, or `ERR_NO_WINDOW` when no demo
/// window exists.
#[no_mangle]
pub extern "C" fn ios_runtime_demo_button_id() -> c_int {
    let state = STATE.lock().unwrap();
    match state.demo_button {
        Some(b) => b.0 as c_int,
        None => ERR_NO_WINDOW,
    }
}

/// The tap count of a button view, or `ERR_NO_WINDOW` when the
/// view is not a button.
#[no_mangle]
pub extern "C" fn ios_runtime_button_tap_count(view_id: u32) -> c_int {
    let state = STATE.lock().unwrap();
    match &state.ui {
        Some(ui) => match ui.buttons.get(&ViewId(view_id)) {
            Some(b) => b.tap_count as c_int,
            None => ERR_NO_WINDOW,
        },
        None => ERR_NO_WINDOW,
    }
}

/// Run the built-in guest proof program and return its return
/// value (42 on ARM64). Negative values are error codes.
#[no_mangle]
pub extern "C" fn ios_runtime_launch() -> c_int {
    let state = STATE.lock().unwrap();
    if state.config.is_none() {
        return ERR_NOT_INITIALIZED;
    }
    if state.app.is_none() {
        return ERR_NO_APP;
    }
    drop(state);
    run_proof()
}

#[cfg(target_arch = "aarch64")]
fn run_proof() -> c_int {
    let exec = match RealMapping::new_exec(&PROOF_CODE) {
        Ok(m) => m,
        Err(_) => return ERR_GUEST_FAILED,
    };
    let stack = match RealMapping::new_stack(64 * 1024) {
        Ok(m) => m,
        Err(_) => return ERR_GUEST_FAILED,
    };
    let top = stack.as_ptr() as u64 + stack.len() as u64;
    let mut guest = GuestState {
        regs: [0; 31],
        sp: top,
        pc: exec.as_ptr() as u64,
        tpidrro_el0: 0,
        vregs: [0; 8],
    };
    match enter_guest(&mut guest) {
        Ok(ret) => ret as c_int,
        Err(_) => ERR_GUEST_FAILED,
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn run_proof() -> c_int {
    ERR_UNSUPPORTED_HOST
}

/// Shut the runtime down. Returns 0.
#[no_mangle]
pub extern "C" fn ios_runtime_shutdown() -> c_int {
    let mut state = STATE.lock().unwrap();
    state.config = None;
    state.app = None;
    state.ui = None;
    state.demo_window = None;
    state.demo_button = None;
    state.loaded_ipa = None;
    state.frame_sink = FrameSink::new();
    state.touch = TouchInjector::new();
    state.real_session = None;
    state.window_is_guest = false;
    state.load_failure.clear();
    drop(state);
    crate::audio_out::reset();
    0
}

/// Pull mixed guest audio (44.1 kHz stereo PCM16, little
/// endian) into `out`. The buffer is always filled: ring
/// shortfalls pad with silence. Returns bytes written, or
/// `ERR_INVALID_ARG` for a null buffer or odd capacity.
#[no_mangle]
pub extern "C" fn ios_runtime_pull_audio(out: *mut u8, capacity: usize) -> c_int {
    if out.is_null() || capacity % 2 != 0 {
        return ERR_INVALID_ARG;
    }
    let frames = capacity / 4;
    if frames == 0 {
        return 0;
    }
    let mut pcm = vec![0i16; frames * 2];
    crate::audio_out::pull_pcm(&mut pcm);
    let bytes = unsafe { std::slice::from_raw_parts_mut(out, frames * 4) };
    for (i, sample) in pcm.iter().enumerate() {
        bytes[i * 2..i * 2 + 2].copy_from_slice(&sample.to_le_bytes());
    }
    (frames * 4) as c_int
}

/// Guest AVAudioSession output volume in thousandths
/// (0..=1000). The launcher applies it as Android's
/// STREAM_MUSIC system volume (the single application
/// point; AudioTrack gain stays 1.0).
#[no_mangle]
pub extern "C" fn ios_runtime_audio_volume_milli() -> c_int {
    (crate::audio_out::session_volume() * 1000.0).round() as c_int
}

/// Host-originated session volume in thousandths: Android's
/// media volume changed, so the guest session follows.
/// Returns the applied thousandths after clamping.
#[no_mangle]
pub extern "C" fn ios_runtime_set_host_volume_milli(milli: c_int) -> c_int {
    let applied = crate::audio_out::set_session_volume_from_host(milli as f32 / 1000.0);
    (applied * 1000.0).round() as c_int
}

/// Nul-terminated version string. The caller must not free it.
#[no_mangle]
pub extern "C" fn ios_runtime_version() -> *const c_char {
    static VERSION_C: std::sync::OnceLock<CString> = std::sync::OnceLock::new();
    VERSION_C
        .get_or_init(|| CString::new(VERSION).unwrap())
        .as_ptr()
}

/// Map a `RuntimeError` to the bridge error codes. Kept so the
/// error type stays part of the bridge surface.
#[allow(dead_code)]
fn map_error(e: &RuntimeError) -> c_int {
    match e {
        RuntimeError::NotInitialized => ERR_NOT_INITIALIZED,
        RuntimeError::LoadFailed(_) => ERR_NO_APP,
        RuntimeError::LaunchFailed(_) => ERR_GUEST_FAILED,
        RuntimeError::Unsupported(_) => ERR_UNSUPPORTED_HOST,
    }
}

// JNI entry points. `JNIEnv`/`jclass` are opaque here: the
// functions take no arguments beyond them and return an int.

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeInit(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    ios_runtime_init()
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeLaunch(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    ios_runtime_launch()
}

/// Open the startup trail and install the crash-breadcrumb
/// signal handlers. Returns 0 on success.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeTrailInit<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    path: jni::objects::JString<'local>,
) -> jni::sys::jint {
    match jni_string(&mut env, &path) {
        Some(path) if startup_trail::install(&path) => 0,
        _ => ERR_INVALID_ARG,
    }
}

/// Record the current startup stage for the trail's signal
/// handler.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeTrailStage<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    stage: jni::objects::JString<'local>,
) {
    if let Some(stage) = jni_string(&mut env, &stage) {
        startup_trail::set_stage(&stage);
    }
}

/// Mark this launch cleanly finished (home shown), so the
/// next launch writes no previous-launch notes.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeCrashMarkClean(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    crash_record::mark_clean_exit_default();
}

/// The newest persisted crash record's text, or "" when
/// none exists. The diagnostics card shows it and the log
/// export includes it.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeLatestCrashRecord<'local>(
    env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
) -> jni::objects::JString<'local> {
    env.new_string(crash_record::latest_record_default())
        .unwrap_or_else(|_| jni::objects::JString::from(jni::objects::JObject::null()))
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeShutdown(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    ios_runtime_shutdown()
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSetupDemoWindow(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    ios_runtime_setup_demo_window()
}

/// Whether the current window is the loaded app's own window
/// (true) or the runtime placeholder (false).
pub fn window_is_guest() -> bool {
    STATE.lock().unwrap().window_is_guest
}

/// Why the real launch fell back to the placeholder window;
/// empty when the guest window is live.
pub fn load_failure() -> String {
    STATE.lock().unwrap().load_failure.clone()
}

/// User-facing reason the last IPA load failed; empty after
/// a successful load. The launcher dialog shows this.
pub fn load_error() -> String {
    STATE.lock().unwrap().load_error.clone()
}

/// 1 when the current window is the guest app's own window,
/// 0 for the runtime placeholder.
#[no_mangle]
pub extern "C" fn ios_runtime_window_is_guest() -> c_int {
    if window_is_guest() {
        1
    } else {
        0
    }
}

/// Presses delivered to a guest target/action handler, or
/// `ERR_NO_WINDOW` when no guest app is running. Counts only
/// deliveries that reached a handler.
#[no_mangle]
pub extern "C" fn ios_runtime_guest_press_count() -> c_int {
    let state = STATE.lock().unwrap();
    match &state.real_session {
        Some(session) => session.0.guest_presses() as c_int,
        None => ERR_NO_WINDOW,
    }
}

/// Name, version, and bundle id of the last loaded .ipa, for
/// the launcher's app library. `None` when nothing is loaded.
pub fn last_app_info() -> Option<(String, String, String)> {
    let state = STATE.lock().unwrap();
    state.loaded_ipa.as_ref().map(|loaded| {
        (
            loaded.bundle_name.clone(),
            loaded.version.clone(),
            loaded.bundle_id.clone(),
        )
    })
}

/// Load an .ipa from a Java byte array. Returns 0 on success,
/// or the bridge error code from `ios_runtime_load_ipa_bytes`.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeLoadIpa<'local>(
    env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    ipa: jni::objects::JByteArray<'local>,
) -> jni::sys::jint {
    match env.convert_byte_array(&ipa) {
        Ok(bytes) => ios_runtime_load_ipa_bytes(bytes.as_ptr(), bytes.len()),
        Err(_) => ERR_INVALID_ARG,
    }
}

/// "name\nversion\nbundleId" of the last loaded .ipa, or an
/// empty string when nothing is loaded.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeLastAppInfo<'local>(
    env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
) -> jni::objects::JString<'local> {
    let text = match last_app_info() {
        Some((name, version, bundle_id)) => format!("{name}\n{version}\n{bundle_id}"),
        None => String::new(),
    };
    env.new_string(text)
        .unwrap_or_else(|_| jni::objects::JString::from(jni::objects::JObject::null()))
}

/// 1 when the current window is the guest app's own window,
/// 0 for the runtime placeholder.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeWindowIsGuest(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    ios_runtime_window_is_guest()
}

/// Presses delivered to a guest target/action handler, or
/// `ERR_NO_WINDOW` when no guest app is running.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeGuestPressCount(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    ios_runtime_guest_press_count()
}

/// Why the real launch fell back to the placeholder window;
/// empty when the guest window is live.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeLoadFailure<'local>(
    env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
) -> jni::objects::JString<'local> {
    env.new_string(load_failure())
        .unwrap_or_else(|_| jni::objects::JString::from(jni::objects::JObject::null()))
}

/// Load an .ipa from an app-owned file path. The launcher
/// copies picked documents into its own storage first, so
/// the native side only ever receives a real path.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeLoadIpaFile<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    path: jni::objects::JString<'local>,
) -> jni::sys::jint {
    match jni_string(&mut env, &path) {
        Some(path) => match std::ffi::CString::new(path) {
            Ok(c_path) => ios_runtime_load_ipa_file(c_path.as_ptr()),
            Err(_) => ERR_INVALID_ARG,
        },
        None => ERR_INVALID_ARG,
    }
}

/// User-facing reason the last IPA load failed; empty after
/// a successful load.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeLoadError<'local>(
    env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
) -> jni::objects::JString<'local> {
    env.new_string(load_error())
        .unwrap_or_else(|_| jni::objects::JString::from(jni::objects::JObject::null()))
}

/// GPU capability for the launcher's pre-flight check:
/// `device=<name>;vulkan=<major.minor>;d32=<0|1>;verdict=<ready|limited>`,
/// the line `GpuCheck.parse` reads.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_GpuCheck_nativeGpuCapability<'local>(
    env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
) -> jni::objects::JString<'local> {
    env.new_string(guest_metal::gpu_capability_string())
        .unwrap_or_else(|_| jni::objects::JString::from(jni::objects::JObject::null()))
}

/// Point later launches at a per-app sandbox directory
/// (the launcher's files dir), so app state persists
/// across processes and can be snapshotted. An empty path
/// restores the default sandbox resolution.
/// Host (Android) time zone for the guest, e.g.
/// `Asia/Kolkata`. Stored where foundation's system-zone
/// resolution reads it and applied immediately; an unusable
/// name leaves the guest zone untouched.
pub fn set_time_zone(name: &str) {
    if name.is_empty() {
        std::env::remove_var("IOS_RUNTIME_TIME_ZONE");
    } else {
        std::env::set_var("IOS_RUNTIME_TIME_ZONE", name);
    }
    foundation::locale::NSTimeZone::reset_system_time_zone();
}

pub fn set_sandbox_dir(path: &str) {
    if path.is_empty() {
        guest_libsystem::set_sandbox_override(None);
    } else {
        guest_libsystem::set_sandbox_override(Some(std::path::PathBuf::from(path)));
    }
}

/// Whether a guest session for `app_id` is live right now.
/// Snapshot create/restore refuse while it is: the sandbox
/// is being written by the running app.
fn session_live_for(app_id: &str) -> bool {
    let state = STATE.lock().unwrap();
    state.real_session.is_some()
        && state
            .loaded_ipa
            .as_ref()
            .map(|loaded| loaded.bundle_id == app_id)
            .unwrap_or(false)
}

fn snapshot_code(result: Result<snapshot::SnapshotInfo, snapshot::SnapshotError>) -> c_int {
    match result {
        Ok(_) => 0,
        Err(snapshot::SnapshotError::InvalidName(_)) => ERR_INVALID_ARG,
        Err(_) => ERR_SNAPSHOT_FAILED,
    }
}

/// Save a named snapshot of the app's sandbox state.
pub fn snapshot_create(app_id: &str, name: &str, snapshots_dir: &str) -> c_int {
    if session_live_for(app_id) {
        return ERR_SNAPSHOT_LIVE;
    }
    snapshot_code(snapshot::snapshot_create(
        &guest_libsystem::sandbox_base(),
        std::path::Path::new(snapshots_dir),
        app_id,
        name,
        VERSION,
    ))
}

/// Restore a named snapshot into the app's sandbox. The
/// next launch reads the restored state.
pub fn snapshot_restore(app_id: &str, name: &str, snapshots_dir: &str) -> c_int {
    if session_live_for(app_id) {
        return ERR_SNAPSHOT_LIVE;
    }
    snapshot_code(snapshot::snapshot_restore(
        &guest_libsystem::sandbox_base(),
        std::path::Path::new(snapshots_dir),
        app_id,
        name,
    ))
}

/// Snapshots for the app, one per line:
/// `name\tcreated_unix\ttotal_bytes`.
pub fn snapshot_list(app_id: &str, snapshots_dir: &str) -> String {
    match snapshot::snapshot_list(std::path::Path::new(snapshots_dir), app_id) {
        Ok(list) => list
            .iter()
            .map(|s| format!("{}\t{}\t{}", s.name, s.created_unix, s.total_bytes))
            .collect::<Vec<_>>()
            .join("\n"),
        Err(_) => String::new(),
    }
}

pub fn snapshot_delete(app_id: &str, name: &str, snapshots_dir: &str) -> c_int {
    match snapshot::snapshot_delete(std::path::Path::new(snapshots_dir), app_id, name) {
        Ok(()) => 0,
        Err(snapshot::SnapshotError::InvalidName(_)) => ERR_INVALID_ARG,
        Err(_) => ERR_SNAPSHOT_FAILED,
    }
}

fn jni_string(env: &mut jni::JNIEnv, s: &jni::objects::JString) -> Option<String> {
    env.get_string(s).ok().map(String::from)
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSetSandboxDir<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    path: jni::objects::JString<'local>,
) -> jni::sys::jint {
    match jni_string(&mut env, &path) {
        Some(path) => {
            set_sandbox_dir(&path);
            0
        }
        None => ERR_INVALID_ARG,
    }
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSetTimeZone<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    zone: jni::objects::JString<'local>,
) -> jni::sys::jint {
    match jni_string(&mut env, &zone) {
        Some(zone) => {
            set_time_zone(&zone);
            0
        }
        None => ERR_INVALID_ARG,
    }
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSnapshotCreate<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    app_id: jni::objects::JString<'local>,
    name: jni::objects::JString<'local>,
    snapshots_dir: jni::objects::JString<'local>,
) -> jni::sys::jint {
    match (
        jni_string(&mut env, &app_id),
        jni_string(&mut env, &name),
        jni_string(&mut env, &snapshots_dir),
    ) {
        (Some(app_id), Some(name), Some(dir)) => snapshot_create(&app_id, &name, &dir),
        _ => ERR_INVALID_ARG,
    }
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSnapshotRestore<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    app_id: jni::objects::JString<'local>,
    name: jni::objects::JString<'local>,
    snapshots_dir: jni::objects::JString<'local>,
) -> jni::sys::jint {
    match (
        jni_string(&mut env, &app_id),
        jni_string(&mut env, &name),
        jni_string(&mut env, &snapshots_dir),
    ) {
        (Some(app_id), Some(name), Some(dir)) => snapshot_restore(&app_id, &name, &dir),
        _ => ERR_INVALID_ARG,
    }
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSnapshotList<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    app_id: jni::objects::JString<'local>,
    snapshots_dir: jni::objects::JString<'local>,
) -> jni::objects::JString<'local> {
    let text = match (jni_string(&mut env, &app_id), jni_string(&mut env, &snapshots_dir)) {
        (Some(app_id), Some(dir)) => snapshot_list(&app_id, &dir),
        _ => String::new(),
    };
    env.new_string(text)
        .unwrap_or_else(|_| jni::objects::JString::from(jni::objects::JObject::null()))
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSnapshotDelete<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
    app_id: jni::objects::JString<'local>,
    name: jni::objects::JString<'local>,
    snapshots_dir: jni::objects::JString<'local>,
) -> jni::sys::jint {
    match (
        jni_string(&mut env, &app_id),
        jni_string(&mut env, &name),
        jni_string(&mut env, &snapshots_dir),
    ) {
        (Some(app_id), Some(name), Some(dir)) => snapshot_delete(&app_id, &name, &dir),
        _ => ERR_INVALID_ARG,
    }
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeRenderFrame(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    width: c_int,
    height: c_int,
) -> c_int {
    if width <= 0 || height <= 0 {
        return ERR_INVALID_ARG;
    }
    ios_runtime_render_frame(width as u32, height as u32)
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativePresentIfDue(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    width: c_int,
    height: c_int,
) -> c_int {
    if width <= 0 || height <= 0 {
        return ERR_INVALID_ARG;
    }
    ios_runtime_present_if_due(width as u32, height as u32)
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeTouchDown(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    x: f32,
    y: f32,
) -> c_int {
    ios_runtime_touch_down(x, y)
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeTouchMove(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    x: f32,
    y: f32,
) -> c_int {
    ios_runtime_touch_move(x, y)
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeTouchUp(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    x: f32,
    y: f32,
) -> c_int {
    ios_runtime_touch_up(x, y)
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeTouchCancel(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    x: f32,
    y: f32,
) -> c_int {
    ios_runtime_touch_cancel(x, y)
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeDemoButtonId(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    ios_runtime_demo_button_id()
}

#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeButtonTapCount(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    view_id: c_int,
) -> c_int {
    if view_id < 0 {
        return ERR_INVALID_ARG;
    }
    ios_runtime_button_tap_count(view_id as u32)
}

/// Pull the latest frame into a direct ByteBuffer. Returns the
/// bytes copied, or a negative error code: no frame yet, a null
/// or non-direct buffer, or a buffer too small for the frame.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativePullFrame<'local>(
    env: jni::JNIEnv<'local>,
    _this: jni::objects::JObject<'local>,
    buffer: jni::objects::JByteBuffer<'local>,
) -> jni::sys::jint {
    let addr = match env.get_direct_buffer_address(&buffer) {
        Ok(a) => a,
        Err(_) => return ERR_INVALID_ARG,
    };
    let capacity = match env.get_direct_buffer_capacity(&buffer) {
        Ok(c) => c,
        Err(_) => return ERR_INVALID_ARG,
    };
    let mut width = 0u32;
    let mut height = 0u32;
    ios_runtime_pull_frame(addr, capacity, &mut width, &mut height)
}

/// Pull mixed guest audio into a direct ByteBuffer (44.1 kHz
/// stereo PCM16). Returns bytes written; the buffer is always
/// filled, with silence padding ring shortfalls.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativePullAudio<'local>(
    env: jni::JNIEnv<'local>,
    _this: jni::objects::JObject<'local>,
    buffer: jni::objects::JByteBuffer<'local>,
) -> jni::sys::jint {
    let addr = match env.get_direct_buffer_address(&buffer) {
        Ok(a) => a,
        Err(_) => return ERR_INVALID_ARG,
    };
    let capacity = match env.get_direct_buffer_capacity(&buffer) {
        Ok(c) => c,
        Err(_) => return ERR_INVALID_ARG,
    };
    ios_runtime_pull_audio(addr, capacity)
}

/// Audio-played summary line for the diagnostics card: per
/// path, played events and how many carried sound, plus the
/// output route and session volume.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeAudioPlayedSummary<'local>(
    env: jni::JNIEnv<'local>,
    _class: jni::objects::JObject<'local>,
) -> jni::objects::JString<'local> {
    env.new_string(crate::audio_out::played_summary_line())
        .unwrap_or_else(|_| jni::objects::JString::from(jni::objects::JObject::null()))
}

/// Guest AVAudioSession output volume in thousandths.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeAudioVolumeMilli(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    ios_runtime_audio_volume_milli()
}

/// Android media volume changed: push it into the guest
/// session. Returns the applied thousandths.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSetHostVolumeMilli(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    milli: c_int,
) -> c_int {
    ios_runtime_set_host_volume_milli(milli)
}

/// Reports the device motor's capabilities for the haptics
/// fallback ladder. Masks carry one bit per primitive /
/// predefined-effect id. The vendor tier rides along:
/// `oppo_linear_motor` flags the OPPO vendor feature, and
/// `richtap_kind`/`richtap_milli` carry the RichTap version
/// (kind 0 = absent, 1 = numeric engine version, 2 =
/// Xiaomi MiHaptic string version parsed to thousandths).
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeSetHapticCaps(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    primitive_mask: c_int,
    effect_mask: c_int,
    amplitude_control: c_int,
    has_vibrator: c_int,
    oppo_linear_motor: c_int,
    richtap_kind: c_int,
    richtap_milli: c_int,
) {
    let richtap = match richtap_kind {
        1 => Some(uikit::haptics::RichTapVersion::Engine(
            richtap_milli.clamp(0, u16::MAX as c_int) as u16,
        )),
        2 => Some(uikit::haptics::RichTapVersion::MiHaptic(
            richtap_milli.clamp(0, u16::MAX as c_int) as u16,
        )),
        _ => None,
    };
    crate::haptics::set_caps(uikit::haptics::MotorCaps {
        has_vibrator: has_vibrator != 0,
        primitive_mask: primitive_mask as u32,
        effect_mask: effect_mask as u32,
        amplitude_control: amplitude_control != 0,
        vendor: uikit::haptics::VendorCaps {
            oppo_linear_motor: oppo_linear_motor != 0,
            richtap,
        },
    });
}

/// Reports that a vendor tap was rejected by the vendor
/// interface (`kind` is the encoding kind: 4 = OPPO, 5 =
/// RichTap). The vendor is demoted for the session and
/// later taps re-select from the remaining tiers.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativeReportHapticVendorReject(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    kind: c_int,
) {
    crate::haptics::report_vendor_reject(kind);
}

/// Pulls the next guest haptic request into `out` (encoding:
/// see `crate::haptics::encode`). Returns the number of ints
/// written, 0 when no request is pending. The launcher polls
/// once per frame and plays what it gets through Vibrator.
#[no_mangle]
pub extern "C" fn Java_dev_spyboy_iosruntime_RuntimeBridge_nativePullHaptic<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    out: jni::objects::JIntArray<'local>,
) -> c_int {
    let encoded = {
        let mut state = STATE.lock().unwrap();
        if let Some(session) = state.real_session.as_mut() {
            crate::haptics::push_intents(session.0.take_haptic_intents());
        }
        crate::haptics::next_encoded()
    };
    if encoded == [0] {
        return 0;
    }
    match env.set_int_array_region(&out, 0, &encoded) {
        Ok(()) => encoded.len() as c_int,
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    /// The init/launch/shutdown tests share the global `STATE`,
    /// and Rust runs tests in one binary on parallel threads, so
    /// one test's shutdown can land between another test's init
    /// and launch. The lock serializes the stateful tests.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn init_then_load_then_shutdown() {
        let _guard = TEST_LOCK.lock().unwrap();
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(ios_runtime_launch(), ERR_NOT_INITIALIZED);
        assert_eq!(ios_runtime_init(), 0);
        let bundle = CString::new("dev.spyboy.test").unwrap();
        let exec = CString::new("TestApp").unwrap();
        let path = CString::new("/tmp/test.app").unwrap();
        assert_eq!(
            ios_runtime_load_app(bundle.as_ptr(), exec.as_ptr(), path.as_ptr()),
            0
        );
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(ios_runtime_launch(), ERR_NOT_INITIALIZED);
    }

    #[test]
    fn load_app_rejects_empty_bundle_id() {
        let _guard = TEST_LOCK.lock().unwrap();
        assert_eq!(ios_runtime_init(), 0);
        let empty = CString::new("").unwrap();
        let exec = CString::new("TestApp").unwrap();
        let path = CString::new("/tmp/test.app").unwrap();
        assert_eq!(
            ios_runtime_load_app(empty.as_ptr(), exec.as_ptr(), path.as_ptr()),
            ERR_NO_APP
        );
        assert_eq!(
            ios_runtime_load_app(std::ptr::null(), exec.as_ptr(), path.as_ptr()),
            ERR_NO_APP
        );
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    #[test]
    fn version_string_matches_crate_version() {
        let ptr = ios_runtime_version();
        assert!(!ptr.is_null());
        let text = unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() };
        assert_eq!(text, env!("CARGO_PKG_VERSION"));
    }

    /// On x86_64 the proof program cannot run: the trampoline is
    /// compiled out, so launch reports unsupported host instead of
    /// a fabricated 42.
    #[test]
    #[cfg(not(target_arch = "aarch64"))]
    fn launch_on_x86_reports_unsupported_host() {
        let _guard = TEST_LOCK.lock().unwrap();
        assert_eq!(ios_runtime_init(), 0);
        assert_eq!(ios_runtime_launch(), ERR_UNSUPPORTED_HOST);
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    static CALLBACK_SEEN: Mutex<Option<(u32, u32, u32, Vec<u8>)>> = Mutex::new(None);

    extern "C" fn record_frame(data: *const u8, width: u32, height: u32, stride: u32) {
        let bytes = unsafe { std::slice::from_raw_parts(data, (height * stride) as usize) };
        *CALLBACK_SEEN.lock().unwrap() = Some((width, height, stride, bytes.to_vec()));
    }

    fn render_demo_frame() {
        assert_eq!(ios_runtime_init(), 0);
        assert_eq!(ios_runtime_setup_demo_window(), 0);
        assert_eq!(ios_runtime_render_frame(200, 200), 0);
    }

    #[test]
    fn frame_callback_receives_rgba_with_red_label_pixel() {
        let _guard = TEST_LOCK.lock().unwrap();
        *CALLBACK_SEEN.lock().unwrap() = None;
        render_demo_frame();
        assert_eq!(
            ios_runtime_register_frame_callback(Some(record_frame)),
            0
        );
        assert_eq!(ios_runtime_render_frame(200, 200), 0);
        let (width, height, stride, bytes) = CALLBACK_SEEN.lock().unwrap().take().unwrap();
        assert_eq!((width, height, stride), (200, 200, 800));
        assert_eq!(bytes.len(), 200 * 200 * 4);
        // Label center pixel is red, a corner is white.
        let at = |x: u32, y: u32| -> [u8; 4] {
            let i = (y * stride + x * 4) as usize;
            [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]
        };
        assert_eq!(at(60, 25), [255, 0, 0, 255]);
        assert_eq!(at(190, 190), [255, 255, 255, 255]);
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    #[test]
    fn pull_frame_copies_latest_frame() {
        let _guard = TEST_LOCK.lock().unwrap();
        let mut out = vec![0u8; 200 * 200 * 4];
        let mut w = 0u32;
        let mut h = 0u32;
        assert_eq!(ios_runtime_pull_frame(out.as_mut_ptr(), out.len(), &mut w, &mut h), ERR_NO_FRAME);
        render_demo_frame();
        assert_eq!(
            ios_runtime_pull_frame(out.as_mut_ptr(), out.len(), &mut w, &mut h),
            160_000
        );
        assert_eq!((w, h), (200, 200));
        let at = |x: u32, y: u32| -> [u8; 4] {
            let i = (y * 800 + x * 4) as usize;
            [out[i], out[i + 1], out[i + 2], out[i + 3]]
        };
        assert_eq!(at(60, 25), [255, 0, 0, 255]);
        assert_eq!(at(190, 190), [255, 255, 255, 255]);
        let mut small = vec![0u8; 10];
        assert_eq!(
            ios_runtime_pull_frame(small.as_mut_ptr(), small.len(), &mut w, &mut h),
            ERR_INVALID_ARG
        );
        assert_eq!(
            ios_runtime_pull_frame(std::ptr::null_mut(), 0, &mut w, &mut h),
            ERR_INVALID_ARG
        );
        assert_eq!(ios_runtime_frame_dimensions(&mut w, &mut h), 0);
        assert_eq!((w, h), (200, 200));
        assert_eq!(ios_runtime_render_frame(0, 200), ERR_INVALID_ARG);
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(ios_runtime_frame_dimensions(&mut w, &mut h), ERR_NO_FRAME);
    }

    #[test]
    fn touch_tap_presses_demo_button() {
        let _guard = TEST_LOCK.lock().unwrap();
        // No window (nothing loaded): every touch phase is inert.
        assert_eq!(ios_runtime_touch_down(50.0, 65.0), ERR_NO_WINDOW);
        assert_eq!(ios_runtime_touch_up(50.0, 65.0), ERR_NO_WINDOW);
        assert_eq!(ios_runtime_touch_cancel(50.0, 65.0), ERR_NO_WINDOW);
        render_demo_frame();
        let button = ios_runtime_demo_button_id();
        assert!(button > 0);
        assert_eq!(ios_runtime_button_tap_count(button as u32), 0);
        assert_eq!(ios_runtime_touch_down(50.0, 65.0), 0);
        assert_eq!(ios_runtime_touch_move(51.0, 65.0), 0);
        assert_eq!(ios_runtime_touch_up(50.0, 65.0), 1);
        assert_eq!(ios_runtime_button_tap_count(button as u32), 1);
        // A tap outside the button presses nothing.
        assert_eq!(ios_runtime_touch_down(150.0, 150.0), 0);
        assert_eq!(ios_runtime_touch_up(150.0, 150.0), 0);
        assert_eq!(ios_runtime_button_tap_count(button as u32), 1);
        // Down on the button, up outside: no press.
        assert_eq!(ios_runtime_touch_down(50.0, 65.0), 0);
        assert_eq!(ios_runtime_touch_up(150.0, 150.0), 0);
        assert_eq!(ios_runtime_button_tap_count(button as u32), 1);
        // Down outside, up on the button: no press.
        assert_eq!(ios_runtime_touch_down(150.0, 150.0), 0);
        assert_eq!(ios_runtime_touch_up(50.0, 65.0), 0);
        assert_eq!(ios_runtime_button_tap_count(button as u32), 1);
        // A tap on the label above the button: no press.
        assert_eq!(ios_runtime_touch_down(50.0, 25.0), 0);
        assert_eq!(ios_runtime_touch_up(50.0, 25.0), 0);
        assert_eq!(ios_runtime_button_tap_count(button as u32), 1);
        // Cancel on the button: no press.
        assert_eq!(ios_runtime_touch_down(50.0, 65.0), 0);
        assert_eq!(ios_runtime_touch_cancel(50.0, 65.0), 0);
        assert_eq!(ios_runtime_button_tap_count(button as u32), 1);
        assert_eq!(ios_runtime_button_tap_count(999), ERR_NO_WINDOW);
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    /// Guest code returning 21: `mov x0, #21; ret`.
    #[cfg(target_arch = "aarch64")]
    const GUEST_21: [u8; 8] = [0xa0, 0x02, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn frame_touch_health_ml_guest_returns_42() {
        use guest_memory::RealMapping;
        use health_ml::{HKHealthStore, HKQuantitySample, HKQuantityType, MLModel};
        use native_executor::{enter_guest, GuestState};

        let _guard = TEST_LOCK.lock().unwrap();
        *CALLBACK_SEEN.lock().unwrap() = None;
        render_demo_frame();
        assert_eq!(
            ios_runtime_register_frame_callback(Some(record_frame)),
            0
        );
        assert_eq!(ios_runtime_render_frame(200, 200), 0);
        let (width, height, stride, bytes) = CALLBACK_SEEN.lock().unwrap().take().unwrap();
        assert_eq!((width, height, stride), (200, 200, 800));
        let i = (25 * stride + 60 * 4) as usize;
        assert_eq!(&bytes[i..i + 4], &[255, 0, 0, 255]);

        // Tap the demo button.
        let button = ios_runtime_demo_button_id();
        assert!(button > 0);
        assert_eq!(ios_runtime_touch_down(50.0, 65.0), 0);
        assert_eq!(ios_runtime_touch_up(50.0, 65.0), 1);
        assert_eq!(ios_runtime_button_tap_count(button as u32), 1);

        // Record a HealthKit sample worth 21.
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        store
            .save_sample(
                HKQuantitySample::new(HKQuantityType::StepCount, 21.0, "count", 0, 60).unwrap(),
            )
            .unwrap();
        let found = store
            .query_samples(HKQuantityType::StepCount, 0, 60)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].value, 21.0);

        // A CoreML prediction worth 21.
        let model =
            MLModel::from_text("model: linear\nweights: 2.0 1.0\nbias: 0.0\n").unwrap();
        assert_eq!(model.predict(&[10.0, 1.0]).unwrap(), 21.0);

        // Guest code returns 21 through the trampoline.
        let exec = RealMapping::new_exec(&GUEST_21).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut guest = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut guest).expect("guest code runs");
        assert_eq!(ret, 21);
        assert_eq!(ret as i64 + found[0].value as i64, 42);
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn launch_on_arm64_returns_42() {
        let _guard = TEST_LOCK.lock().unwrap();
        assert_eq!(ios_runtime_init(), 0);
        assert_eq!(ios_runtime_launch(), 42);
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    /// The test .ipa built from the real clang Mach-O and the
    /// TestKit dylib.
    const TEST_IPA: &[u8] = include_bytes!("../../../tests/fixtures/test-app.ipa");

    #[test]
    fn load_ipa_bytes_launches_and_renders_frame() {
        let _guard = TEST_LOCK.lock().unwrap();
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(ios_runtime_init(), 0);
        assert_eq!(
            ios_runtime_load_ipa_bytes(TEST_IPA.as_ptr(), TEST_IPA.len()),
            0
        );
        // The test app's guest main returns without a window,
        // so the placeholder serves and the reason is recorded.
        assert!(!window_is_guest());
        assert_eq!(ios_runtime_window_is_guest(), 0);
        // No guest app runs, so no guest press count exists.
        assert_eq!(ios_runtime_guest_press_count(), ERR_NO_WINDOW);
        assert!(
            load_failure().contains("no window") || load_failure().contains("real launch"),
            "fallback reason recorded: {}",
            load_failure()
        );
        assert_eq!(
            last_app_info(),
            Some((
                "TestApp".to_string(),
                "1.0".to_string(),
                "com.spyboy.testapp".to_string()
            ))
        );
        assert_eq!(ios_runtime_render_frame(200, 200), 0);
        let mut out = vec![0u8; 200 * 200 * 4];
        let mut w = 0u32;
        let mut h = 0u32;
        assert_eq!(
            ios_runtime_pull_frame(out.as_mut_ptr(), out.len(), &mut w, &mut h),
            160_000
        );
        assert_eq!((w, h), (200, 200));
        let at = |x: u32, y: u32| -> [u8; 4] {
            let i = (y * 800 + x * 4) as usize;
            [out[i], out[i + 1], out[i + 2], out[i + 3]]
        };
        // The label carries the bundle name on a red background
        // with dark glyph ink; a corner stays white.
        let red_in_label = (10..110)
            .flat_map(|x| (10..40).map(move |y| (x, y)))
            .filter(|&(x, y)| at(x, y) == [255, 0, 0, 255])
            .count();
        let dark_in_label = (10..110)
            .flat_map(|x| (10..40).map(move |y| (x, y)))
            .filter(|&(x, y)| at(x, y)[0] < 128)
            .count();
        assert!(red_in_label > 200, "label background paints, got {red_in_label}");
        assert!(dark_in_label > 30, "label glyphs paint, got {dark_in_label}");
        assert_eq!(at(190, 190), [255, 255, 255, 255]);
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    #[test]
    fn load_ipa_bytes_rejects_bad_input() {
        let _guard = TEST_LOCK.lock().unwrap();
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(
            ios_runtime_load_ipa_bytes(TEST_IPA.as_ptr(), TEST_IPA.len()),
            ERR_NOT_INITIALIZED
        );
        assert_eq!(ios_runtime_init(), 0);
        assert_eq!(
            ios_runtime_load_ipa_bytes(std::ptr::null(), 0),
            ERR_INVALID_ARG
        );
        assert_eq!(
            ios_runtime_load_ipa_bytes(b"not a zip".as_ptr(), 9),
            ERR_IPA_FAILED
        );
        assert_eq!(ios_runtime_load_ipa_file(std::ptr::null()), ERR_INVALID_ARG);
        let missing = CString::new("/tmp/no-such-ipa-xyz.ipa").unwrap();
        assert_eq!(
            ios_runtime_load_ipa_file(missing.as_ptr()),
            ERR_IPA_FAILED
        );
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    #[test]
    fn load_failures_carry_typed_user_reasons() {
        let _guard = TEST_LOCK.lock().unwrap();
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(ios_runtime_init(), 0);
        // Not a zip: parse class, named as such.
        assert_eq!(
            ios_runtime_load_ipa_bytes(b"not a zip".as_ptr(), 9),
            ERR_IPA_FAILED
        );
        assert!(
            load_error().contains("not an IPA"),
            "got: {}",
            load_error()
        );
        // Missing file: unreadable class, path named.
        let missing = CString::new("/tmp/no-such-ipa-xyz.ipa").unwrap();
        assert_eq!(
            ios_runtime_load_ipa_file(missing.as_ptr()),
            ERR_IPA_FAILED
        );
        assert!(
            load_error().contains("could not be read"),
            "got: {}",
            load_error()
        );
        // A successful load clears the reason.
        assert_eq!(
            ios_runtime_load_ipa_bytes(TEST_IPA.as_ptr(), TEST_IPA.len()),
            0
        );
        assert_eq!(load_error(), "");
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    #[test]
    fn load_ipa_file_reads_the_ipa_from_disk() {
        let _guard = TEST_LOCK.lock().unwrap();
        let path = std::env::temp_dir().join(format!("ios-rt-m24-{}.ipa", std::process::id()));
        std::fs::write(&path, TEST_IPA).unwrap();
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(ios_runtime_init(), 0);
        let c_path = CString::new(path.to_string_lossy().into_owned()).unwrap();
        assert_eq!(ios_runtime_load_ipa_file(c_path.as_ptr()), 0);
        assert_eq!(ios_runtime_render_frame(200, 200), 0);
        let mut out = vec![0u8; 200 * 200 * 4];
        let mut w = 0u32;
        let mut h = 0u32;
        assert_eq!(
            ios_runtime_pull_frame(out.as_mut_ptr(), out.len(), &mut w, &mut h),
            160_000
        );
        let _ = std::fs::remove_file(&path);
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    /// Integration proof: a search filters 42 items to 21, a
    /// file manager copies a 21-byte file, and the launcher path
    /// loads the test .ipa, renders, and pulls a 200x200 frame
    /// with the label center red. 21 plus 21 is 42.
    #[test]
    fn search_file_frame_returns_42() {
        let _guard = TEST_LOCK.lock().unwrap();

        // Search filters 42 items to 21.
        let mut ui = UIKitRuntime::new();
        let mut items: Vec<String> = Vec::new();
        for i in 0..21 {
            items.push(format!("apple {i}"));
        }
        for i in 0..21 {
            items.push(format!("banana {i}"));
        }
        let search = ui.create_search_controller(items).unwrap();
        let results = ui.update_search_text(search, "apple").unwrap();
        assert_eq!(results.len(), 21);

        // NSFileManager copies a 21-byte file.
        let root = std::env::temp_dir().join(format!("ios-rt-m24-fm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let fm = foundation::filemanager::NSFileManager::new(root.clone());
        fm.create_file("a.txt", &[b'x'; 21]).unwrap();
        fm.copy_item("a.txt", "b.txt").unwrap();
        let copied = fm.read_file("b.txt").unwrap();
        assert_eq!(copied.len(), 21);

        // Launcher path: load the test .ipa, render, pull a frame.
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(ios_runtime_init(), 0);
        assert_eq!(
            ios_runtime_load_ipa_bytes(TEST_IPA.as_ptr(), TEST_IPA.len()),
            0
        );
        assert_eq!(ios_runtime_render_frame(200, 200), 0);
        let mut out = vec![0u8; 200 * 200 * 4];
        let mut w = 0u32;
        let mut h = 0u32;
        assert_eq!(
            ios_runtime_pull_frame(out.as_mut_ptr(), out.len(), &mut w, &mut h),
            160_000
        );
        assert_eq!((w, h), (200, 200));
        // The label paints red with dark glyph ink.
        let at = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 800 + x * 4) as usize;
            [out[i], out[i + 1], out[i + 2], out[i + 3]]
        };
        let red_in_label = (10..110)
            .flat_map(|x| (10..40).map(move |y| (x, y)))
            .filter(|&(x, y)| at(x, y) == [255, 0, 0, 255])
            .count();
        let dark_in_label = (10..110)
            .flat_map(|x| (10..40).map(move |y| (x, y)))
            .filter(|&(x, y)| at(x, y)[0] < 128)
            .count();
        assert!(red_in_label > 200, "label background paints, got {red_in_label}");
        assert!(dark_in_label > 30, "label glyphs paint, got {dark_in_label}");

        assert_eq!(results.len() + copied.len(), 42);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(ios_runtime_shutdown(), 0);
    }

    /// Milestone 39 capstone: the full guest pipeline end to
    /// end. ARM64 only: the trampoline is compiled out on x86_64.
    /// Loads the test .ipa, runs its main through loader + dyld +
    /// bridge, renders a frame through the launcher path and
    /// checks the label paints red with glyph ink, then proves the
    /// SwiftUI cover and the audio player on top of it.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn guest_main_frame_cover_audio_returns_42() {
        use avfoundation::AVAudioPlayer;
        use swiftui::{SwiftUIRuntime, ViewNode};

        let _guard = TEST_LOCK.lock().unwrap();

        // 1. Full launch: parse, dyld graph, initializers,
        // lifecycle, window, then the guest main itself.
        let dir = std::env::temp_dir().join("ios-runtime-m39-capstone");
        let _ = std::fs::remove_dir_all(&dir);
        let (launched, ret) =
            ipa_loader::launch_and_run_main(TEST_IPA, &dir, 5).expect("launch and run");
        assert_eq!(launched.bundle_id, "com.spyboy.testapp");
        assert_eq!(
            launched.log,
            vec![
                "ipa_parsed",
                "frameworks_resolved",
                "initializers_run",
                "didFinishLaunching",
                "didBecomeActive",
                "window_key_and_visible",
                "run_loop_started",
                "run_loop_finished",
            ]
        );
        assert!(launched.window_visible);
        assert_eq!(launched.run_loop_iterations, 5);
        assert_eq!(ret, 42);
        let _ = std::fs::remove_dir_all(&dir);

        // 2. Launcher path: load the .ipa, render a frame, pull
        // it, and check the label paints: red background with
        // dark glyph ink inside (10, 10, 100, 30).
        assert_eq!(ios_runtime_shutdown(), 0);
        assert_eq!(ios_runtime_init(), 0);
        assert_eq!(
            ios_runtime_load_ipa_bytes(TEST_IPA.as_ptr(), TEST_IPA.len()),
            0
        );
        assert_eq!(ios_runtime_render_frame(200, 200), 0);
        let mut out = vec![0u8; 200 * 200 * 4];
        let mut w = 0u32;
        let mut h = 0u32;
        assert_eq!(
            ios_runtime_pull_frame(out.as_mut_ptr(), out.len(), &mut w, &mut h),
            160_000
        );
        assert_eq!((w, h), (200, 200));
        let at = |x: u32, y: u32| -> [u8; 4] {
            let i = (y * 800 + x * 4) as usize;
            [out[i], out[i + 1], out[i + 2], out[i + 3]]
        };
        let red_in_label = (10..110)
            .flat_map(|x| (10..40).map(move |y| (x, y)))
            .filter(|&(x, y)| at(x, y) == [255, 0, 0, 255])
            .count();
        let dark_in_label = (10..110)
            .flat_map(|x| (10..40).map(move |y| (x, y)))
            .filter(|&(x, y)| at(x, y)[0] < 128)
            .count();
        assert!(red_in_label > 200, "label background paints, got {red_in_label}");
        assert!(dark_in_label > 30, "label glyphs paint, got {dark_in_label}");
        assert_eq!(at(190, 190), [255, 255, 255, 255]);
        assert_eq!(ios_runtime_shutdown(), 0);

        // 3. A fullScreenCover shows a 21-row list.
        let rows: Vec<String> = (0..21).map(|i| format!("Row {i}")).collect();
        let mut sui = SwiftUIRuntime::new();
        let cover = ViewNode::full_screen_cover(ViewNode::list(rows.clone()));
        let view = sui.render(&cover).unwrap();
        assert!(sui.full_screen_cover_presented());
        let (_controller, cover_view) = sui.presented_full_screen_cover().unwrap();
        assert_eq!(cover_view, view);
        assert!(sui.ui.view(view).is_ok());
        assert_eq!(rows.len(), 21);

        // 4. An audio player plays 21 seconds.
        let mut player =
            AVAudioPlayer::new_pcm(vec![0i16; 44100 * 21], 44100, 1).unwrap();
        assert!(player.play());
        player.advance(21.0);
        assert_eq!(player.current_time(), 21.0);

        assert_eq!(rows.len() as u64 + player.current_time() as u64, 42);
        assert_eq!(ret, 42);
    }

    /// Milestone 46 integration: a guest opens a file 21 times
    /// through the syscall stub, reads 21 bytes, grows the heap
    /// break by 21 pages with `sbrk`, a hover effect applies 21
    /// times, and the flow returns 42. ARM64 only: the
    /// trampoline is compiled out on x86_64.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn guest_open_read_sbrk_hover_returns_42() {
        use darwin_kernel::syscalls::{
            enc_add_imm, enc_add_rr, enc_b_cond, enc_blr, enc_cmp_rr, enc_ldr_literal,
            enc_mov_reg, enc_movz, enc_pop_lr, enc_push_lr, enc_ret, SyscallBridge,
            SYSCALL_SENTINEL,
        };
        use darwin_kernel::{
            DarwinCompat, DarwinLayer, MAP_ANON, MAP_PRIVATE, SYS_CLOSE, SYS_MMAP, SYS_OPEN,
            SYS_READ, SYS_SBRK, VM_PROT_READ, VM_PROT_WRITE,
        };
        use guest_memory::{RealMapping, HEAP_BASE};
        use native_executor::GuestState;
        use swiftui::{HoverEffectKind, SwiftUIRuntime, ViewNode};

        let _guard = TEST_LOCK.lock().unwrap();

        // A tiny guest-code builder: literals are pooled after
        // the code and patched at finish, the same shape as the
        // one in darwin-kernel's own stub tests.
        struct GuestCode {
            words: Vec<u32>,
            lits: Vec<(usize, u32, u64)>,
        }
        impl GuestCode {
            fn new() -> Self {
                Self {
                    words: Vec::new(),
                    lits: Vec::new(),
                }
            }
            fn emit(&mut self, word: u32) {
                self.words.push(word);
            }
            fn ldr(&mut self, reg: u32, value: u64) {
                let idx = self.words.len();
                self.words.push(enc_ldr_literal(reg, 0));
                self.lits.push((idx, reg, value));
            }
            fn call_syscall(&mut self, stub_addr: u64) {
                self.ldr(17, stub_addr);
                self.emit(enc_blr(17));
                self.ldr(9, SYSCALL_SENTINEL);
                self.emit(enc_cmp_rr(0, 9));
                self.emit(enc_b_cond(1, 12));
                self.emit(enc_pop_lr());
                self.emit(enc_ret());
            }
            /// Branch-if-not-equal back to `target_idx`.
            fn b_ne_back(&mut self, target_idx: usize) {
                let off = (target_idx as i32 - self.words.len() as i32) * 4;
                self.emit(enc_b_cond(1, off));
            }
            fn finish(mut self) -> Vec<u8> {
                while self.words.len() % 2 != 0 {
                    self.words.push(0xd503_201f); // nop
                }
                let code_bytes = self.words.len() * 4;
                for (i, (idx, reg, _)) in self.lits.iter().enumerate() {
                    let pool_off = code_bytes + i * 8;
                    let rel = pool_off as i32 - (*idx as i32) * 4;
                    self.words[*idx] = enc_ldr_literal(*reg, rel);
                }
                let mut bytes = Vec::new();
                for w in &self.words {
                    bytes.extend_from_slice(&w.to_le_bytes());
                }
                for (_, _, value) in &self.lits {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                bytes
            }
        }

        let mut bridge = SyscallBridge::new().unwrap();
        let stub_addr = bridge.stub_addr();
        let mut layer = DarwinLayer::new();
        layer.add_guest_file("/test.txt", b"123456789012345678901");
        let mmap_args = [
            0,
            0x1000,
            (VM_PROT_READ | VM_PROT_WRITE) as u64,
            (MAP_PRIVATE | MAP_ANON) as u64,
            u64::MAX,
            0,
        ];
        let path_buf = layer.syscall(SYS_MMAP, &mmap_args).unwrap();
        let read_buf = layer.syscall(SYS_MMAP, &mmap_args).unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(b"/test.txt\0".as_ptr(), path_buf as *mut u8, 10);
        }
        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // Open and close the file 21 times, counting in x21.
        code.emit(enc_movz(21, 0));
        code.emit(enc_movz(22, 21));
        let loop_start = code.words.len();
        code.ldr(0, path_buf);
        code.emit(enc_movz(1, 0)); // O_RDONLY
        code.emit(enc_movz(16, 5)); // SYS_OPEN
        code.call_syscall(stub_addr);
        code.emit(enc_mov_reg(19, 0));
        code.emit(enc_mov_reg(0, 19));
        code.emit(enc_movz(16, 6)); // SYS_CLOSE
        code.call_syscall(stub_addr);
        code.emit(enc_add_imm(21, 21, 1));
        code.emit(enc_cmp_rr(21, 22));
        code.b_ne_back(loop_start);
        // One more open, kept this time; read 21 bytes.
        code.ldr(0, path_buf);
        code.emit(enc_movz(1, 0));
        code.emit(enc_movz(16, 5));
        code.call_syscall(stub_addr);
        code.emit(enc_mov_reg(19, 0));
        code.emit(enc_mov_reg(0, 19));
        code.ldr(1, read_buf);
        code.emit(enc_movz(2, 21));
        code.emit(enc_movz(16, 3)); // SYS_READ
        code.call_syscall(stub_addr);
        code.emit(enc_mov_reg(20, 0));
        code.emit(enc_mov_reg(0, 19));
        code.emit(enc_movz(16, 6));
        code.call_syscall(stub_addr);
        // sbrk(21 pages)
        code.ldr(0, 21 * 4096);
        code.emit(enc_movz(16, 69)); // SYS_SBRK
        code.call_syscall(stub_addr);
        // Return bytes read + 21.
        code.emit(enc_movz(21, 21));
        code.emit(enc_add_rr(0, 20, 21));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = bridge.run(&mut layer, entry).unwrap();
        assert_eq!(ret, 42);
        // 21 opens + 21 closes + 1 open + 1 read + 1 close + 1 sbrk.
        assert_eq!(bridge.calls(), 46);
        unsafe {
            assert_eq!(
                std::slice::from_raw_parts(read_buf as *const u8, 21),
                b"123456789012345678901"
            );
        }
        assert_eq!(layer.heap_break(), HEAP_BASE + 21 * 4096);
        assert!(bridge.last_error().is_none());

        // A hover effect applies 21 times: one per row.
        let rows: Vec<ViewNode> = (0..21)
            .map(|i| {
                ViewNode::hover_effect(
                    HoverEffectKind::Lift,
                    ViewNode::text(&format!("Row {i}")),
                )
            })
            .collect();
        let mut sui = SwiftUIRuntime::new();
        let root = sui.render(&ViewNode::vstack(rows)).unwrap();
        let stack = sui.ui.view(root).unwrap();
        assert_eq!(stack.subviews.len(), 21);
        for id in stack.subviews.clone() {
            assert!(sui.apply_hover(id));
        }
        assert_eq!(sui.hover_count(), 21);
    }

    /// Milestone 40 integration: notifyd posts 21 notifications,
    /// a spring animation settles at 21, an NWConnection sends 21
    /// bytes to a local echo server, SwiftData fetches 21 items,
    /// and the flow returns 42. Runs on host and under
    /// qemu-aarch64: no guest execution is involved.
    #[test]
    fn notifyd_spring_nwconnection_swiftdata_returns_42() {
        use coreanimation::CASpringAnimation;
        use darwin_kernel::notifyd::Notifyd;
        use networking::nw::{NWConnection, NWEndpoint, NWParameters};
        use std::collections::HashMap;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use swift_runtime::swiftdata::{ModelContainer, SwiftDataValue};

        // 1. notifyd posts 21 notifications, all delivered.
        let mut notifyd = Notifyd::new();
        let delivered = std::sync::Arc::new(std::sync::Mutex::new(0u32));
        let delivered_clone = std::sync::Arc::clone(&delivered);
        notifyd.observe(
            "com.spyboy.tick",
            Box::new(move |_| *delivered_clone.lock().unwrap() += 1),
        );
        for _ in 0..21 {
            notifyd.post("com.spyboy.tick", vec![1]);
        }
        assert_eq!(notifyd.posted_count("com.spyboy.tick"), 21);
        assert_eq!(*delivered.lock().unwrap(), 21);

        // 2. A spring from 0 settles at 21.
        let spring =
            CASpringAnimation::new("position.x", 0.0, 21.0, 1.0, 100.0, 10.0, 0.0).unwrap();
        let settle = spring.settle_time().expect("spring settles");
        assert!((spring.value_at(settle) - 21.0).abs() < 0.01);

        // 3. An NWConnection sends 21 bytes to a local echo server
        // and gets them back.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 21];
            stream.read_exact(&mut buf).unwrap();
            stream.write_all(&buf).unwrap();
        });
        let mut connection = NWConnection::new(
            NWEndpoint::host("127.0.0.1", port),
            NWParameters::tcp(),
        );
        connection.connect().unwrap();
        let payload: Vec<u8> = (0..21).map(|i| i as u8).collect();
        assert_eq!(connection.send(&payload).unwrap(), 21);
        assert_eq!(connection.receive_exact(21).unwrap(), payload);
        connection.cancel();
        server.join().unwrap();

        // 4. SwiftData fetches 21 items.
        let mut container = ModelContainer::new();
        container.register_schema("Item", &["name", "price"]);
        for i in 0..21 {
            let mut fields = HashMap::new();
            fields.insert(
                "name".to_string(),
                SwiftDataValue::Text(format!("item-{i}")),
            );
            fields.insert("price".to_string(), SwiftDataValue::Int(i));
            container.insert("Item", fields).unwrap();
        }
        let fetched = container.fetch("Item", None).unwrap();
        assert_eq!(fetched.len(), 21);

        assert_eq!(
            notifyd.posted_count("com.spyboy.tick") as u64
                + spring.value_at(settle).round() as u64,
            42
        );
    }

    /// Milestone 41 integration: a compositional layout lays out
    /// 42 items, a color space converts 21 colors, a blit copies
    /// 21 bytes, a calendar computes 21 days, and the flow
    /// returns 42. Runs on host and under qemu-aarch64: no guest
    /// execution is involved.
    #[test]
    fn compositional_layout_colorspace_blit_calendar_returns_42() {
        use coregraphics::{CGColor, CGColorSpace};
        use foundation::{NSCalendar, NSDateComponents};
        use metal_compat::MTLDevice;
        use uikit::{
            NSCollectionLayoutDimension, NSCollectionLayoutGroup,
            NSCollectionLayoutGroupDirection, NSCollectionLayoutSection,
            NSCollectionLayoutSize, UICollectionViewCompositionalLayout,
        };

        // 1. A compositional layout lays out 42 items in two
        // sections of 21, three per row.
        let group = NSCollectionLayoutGroup {
            direction: NSCollectionLayoutGroupDirection::Horizontal,
            count: 3,
            item_size: NSCollectionLayoutSize::new(
                NSCollectionLayoutDimension::FractionalWidth(1.0),
                NSCollectionLayoutDimension::Absolute(44.0),
            ),
            inter_item_spacing: 8.0,
        };
        let section = NSCollectionLayoutSection::new(group);
        let layout =
            UICollectionViewCompositionalLayout::new(vec![section, section]);
        let (frames, _) = layout.layout_frames(&[21, 21], 390.0);
        let total: usize = frames.iter().map(|f| f.len()).sum();
        assert_eq!(total, 42);

        // 2. A color space converts 21 colors sRGB to Display P3
        // and back within tolerance.
        let mut converted = 0;
        for i in 0..21 {
            let t = i as f32 / 20.0;
            let c = CGColor::rgb(t, 1.0 - t, 0.5);
            let p3 = CGColorSpace::Srgb.convert(c, CGColorSpace::DisplayP3);
            let back = CGColorSpace::DisplayP3.convert(p3, CGColorSpace::Srgb);
            assert!((back.r - c.r).abs() < 0.01);
            assert!((back.g - c.g).abs() < 0.01);
            assert!((back.b - c.b).abs() < 0.01);
            converted += 1;
        }
        assert_eq!(converted, 21);

        // 3. A blit copies 21 bytes buffer to buffer.
        let device = MTLDevice::default_device();
        let mut queue = device.new_command_queue();
        let mut cmd = queue.make_command_buffer();
        let mut src = device.new_buffer(1, 21).unwrap();
        let mut dst = device.new_buffer(2, 21).unwrap();
        let payload: Vec<u8> = (0..21).map(|i| i as u8).collect();
        src.write(0, &payload).unwrap();
        {
            let mut enc = cmd.blit_command_encoder();
            enc.copy_buffer_to_buffer(&src, 0, &mut dst, 0, 21)
                .unwrap();
            enc.end_encoding();
        }
        assert_eq!(&dst.contents()[..21], &payload[..]);
        assert_eq!(cmd.commands().len(), 1);

        // 4. A calendar computes 21 days past 2026-11-30.
        let cal = NSCalendar::gregorian();
        let start = cal
            .date_from_components(NSDateComponents {
                year: 2026,
                month: 11,
                day: 30,
                hour: 0,
                minute: 0,
                second: 0,
                weekday: 0,
            })
            .unwrap();
        let plus_21 = cal.date_by_adding(start, 21, 0, 0);
        let c = cal.components(plus_21);
        assert_eq!((c.year, c.month, c.day), (2026, 12, 21));

        assert_eq!(total as u64, 42);
        assert_eq!(converted as u64 + c.day as u64, 42);
    }

    #[test]
    fn thinning_appclip_cookies_onappear_returns_42() {
        use app_environment::clip::{AppClipExperience, AppClipManager};
        use ipa_loader::thinning::{
            AppSlice, DeviceFamily, DeviceSpec, SliceArch, ThinningCatalog,
        };
        use networking::HttpCookie;
        use std::cell::Cell;
        use std::rc::Rc;
        use swiftui::{SwiftUIRuntime, ViewNode};
        use webkit::WKHTTPCookieStore;

        // 1. App thinning selects 21 slices for an iPhone.
        let mut slices = Vec::new();
        for i in 0..21 {
            slices.push(AppSlice::new(
                &format!("iphone-arm64-{i}"),
                DeviceFamily::IPhone,
                SliceArch::Arm64,
                (15, 0),
                1024,
            ));
        }
        for i in 0..21 {
            slices.push(AppSlice::new(
                &format!("ipad-arm64e-{i}"),
                DeviceFamily::IPad,
                SliceArch::Arm64e,
                (15, 0),
                2048,
            ));
        }
        let catalog = ThinningCatalog::new(slices);
        let kept = catalog.select(&DeviceSpec::iphone_18());
        assert_eq!(kept.len(), 21);

        // 2. An App Clip invocation returns an experience with
        // 21 items.
        let mut clips = AppClipManager::new(vec!["example.com".to_string()]);
        clips.register(
            "https://example.com/clip/menu",
            AppClipExperience::new(
                "menu-clip",
                "Order ahead",
                "Skip the line",
                (0..21).map(|i| format!("item-{i}")).collect(),
            ),
        );
        let item_count = {
            let experience = clips
                .invoke("https://example.com/clip/menu?table=4")
                .unwrap();
            experience.items.len()
        };
        assert_eq!(item_count, 21);
        assert_eq!(clips.invocations().len(), 1);

        // 3. A WKHTTPCookieStore stores 21 cookies.
        let mut store = WKHTTPCookieStore::new();
        for i in 0..21 {
            store.set_cookie(HttpCookie::new(
                &format!("session-{i}"),
                "value",
                "example.com",
            ));
        }
        assert_eq!(store.count(), 21);

        // 4. `.onAppear` fires 21 times across 21 rows.
        let appeared = Rc::new(Cell::new(0u32));
        let rows: Vec<ViewNode> = (0..21)
            .map(|i| {
                let a = appeared.clone();
                ViewNode::on_appear(ViewNode::text(&format!("row {i}")), move || {
                    a.set(a.get() + 1)
                })
            })
            .collect();
        let mut rt = SwiftUIRuntime::new();
        rt.render(&ViewNode::vstack(rows)).unwrap();
        assert_eq!(rt.appear_count(), 21);
        assert_eq!(appeared.get(), 21);

        assert_eq!(kept.len() as u64 + store.count() as u64, 42);
        assert_eq!(item_count as u64 + appeared.get() as u64, 42);
    }

    /// Milestone 43 integration: introspection lists 21
    /// methods, IOKit finds 21 devices, a TaskLocal returns 21,
    /// and an MLModel predicts 21, and the flow returns 42.
    /// Runs on host and under qemu-aarch64: no guest execution
    /// is involved.
    #[test]
    fn introspection_iokit_tasklocal_mlmodel_returns_42() {
        use darwin_kernel::iokit::IOService;
        use darwin_kernel::DarwinLayer;
        use health_ml::coreml::MLModelPackage;
        use objc_runtime::{ObjCMethod, ObjCRuntime};
        use swift_runtime::task_local::{TaskLocal, TaskLocalValue};

        // 1. Introspection lists 21 methods on one class.
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Answerer21", None);
        for i in 0..21 {
            runtime
                .add_method(
                    "Answerer21",
                    ObjCMethod {
                        name: format!("answer{i}"),
                        types: "i@:".to_string(),
                        imp: 0x1000 + i,
                        sel_ptr: 0,
                    },
                )
                .unwrap();
        }
        let methods = runtime.class_copy_method_list("Answerer21").unwrap();
        assert_eq!(methods.len(), 21);

        // 2. IOKit finds 21 devices of one class.
        let mut layer = DarwinLayer::new();
        for i in 0..21 {
            layer.io_register_service(IOService::new(
                &format!("display-{i}"),
                "IODisplay",
            ));
        }
        let devices = layer.io_services_by_class("IODisplay");
        assert_eq!(devices.len(), 21);

        // 3. A TaskLocal returns 21 inside its scope.
        let local = TaskLocal::new("answer");
        let task_local_value = local.with_value(TaskLocalValue::Int(21), || {
            local.current(&TaskLocalValue::Int(0))
        });
        assert_eq!(task_local_value, TaskLocalValue::Int(21));

        // 4. An MLModel package predicts 21.
        let package = MLModelPackage::from_text(
            "name: Identity\nversion: 1\nmodel: linear\nweights: 1.0\nbias: 0.0\n",
        )
        .unwrap();
        let prediction = package.predict(&[21.0]).unwrap();
        assert_eq!(prediction, vec![21.0]);

        assert_eq!(methods.len() as u64 + devices.len() as u64, 42);
        assert_eq!(prediction[0] as u64 + 21, 42);
    }

    #[test]
    fn workout_pedometer_queue_photo_returns_42() {
        use avfoundation::{AVAsset, AVPlayerItem, AVQueuePlayer};
        use core_motion::pedometer::{CMPedometer, PedometerEvent};
        use health_ml::workouts::HKWorkoutBuilder;
        use health_ml::{HKQuantitySample, HKQuantityType};
        use photos::{PHAssetCreationRequest, PHPhotoLibrary, UIImage};

        // 1. A workout builder builds 21 workouts, each burning
        // 1 kcal.
        let mut workouts = 0;
        let mut total_energy = 0.0;
        for i in 0..21 {
            let mut builder = HKWorkoutBuilder::new();
            builder.begin_collection(1_000_000 + i * 1000).unwrap();
            builder
                .add_sample(
                    HKQuantitySample::new(
                        HKQuantityType::ActiveEnergyBurned,
                        1.0,
                        "kcal",
                        1_000_000 + i * 1000,
                        1_000_060 + i * 1000,
                    )
                    .unwrap(),
                )
                .unwrap();
            builder.end_collection(1_000_600 + i * 1000).unwrap();
            let workout = builder.finish_workout("running").unwrap();
            assert_eq!(workout.duration_secs, 600.0);
            total_energy += workout.total_energy_kcal;
            workouts += 1;
        }
        assert_eq!(workouts, 21);
        assert_eq!(total_energy, 21.0);

        // 2. A pedometer counts 21 steps.
        let mut pedometer = CMPedometer::new();
        pedometer.set_simulated_available("stepCounting", true);
        pedometer.start_pedometer_updates(0).unwrap();
        for i in 0..21 {
            pedometer.push_steps(PedometerEvent {
                at_unix: i,
                steps: 1,
                distance_m: 0.7,
                floors_ascended: 0,
                floors_descended: 0,
            });
        }
        let data = pedometer.query_pedometer_data(0, 20).unwrap();
        assert_eq!(data.number_of_steps, 21);

        // 3. An AVQueuePlayer plays 21 items.
        let items: Vec<AVPlayerItem> = (0..21)
            .map(|_| AVPlayerItem::new(AVAsset::new(1.0, vec![])))
            .collect();
        let mut queue = AVQueuePlayer::new(items);
        queue.play().unwrap();
        queue.advance(21.0);
        assert_eq!(queue.items_played(), 21);
        assert!(!queue.is_playing());

        // 4. Photo creation creates 21 assets.
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        for _ in 0..21 {
            PHAssetCreationRequest::new_image(UIImage::solid(2, 2, [255, 0, 0, 255]))
                .perform(&mut library)
                .unwrap();
        }
        assert_eq!(library.asset_count(), 21);

        assert_eq!(data.number_of_steps + queue.items_played() as u64, 42);
        assert_eq!(workouts as u64 + library.asset_count() as u64, 42);
    }

    #[test]
    fn geocoder_bluetooth_vpn_share_returns_42() {
        use app_extensions::{ShareExtensionCenter, ShareItemKind, SharedItem};
        use networking::{NEVPNManager, NEVPNProtocol};
        use persistence::{
            Attribute, AttributeType, DeleteRule, Entity, ManagedObjectModel, Relationship,
        };
        use system_services::{CentralManager, CLGeocoder, Peripheral};

        // 1. A geocoder finds 21 placemarks.
        let geocoder = CLGeocoder::new();
        let places = geocoder.geocode_address("").unwrap();
        assert_eq!(places.len(), 21);
        assert_eq!(places[0].name, "Apple Park");

        // 2. Bluetooth discovers 21 peripherals the host
        // supplies.
        let mut central = CentralManager::new();
        central.power_on();
        central.set_mock_peripherals(
            (0..21)
                .map(|i| Peripheral {
                    id: format!("periph-{i}"),
                    name: format!("Device {i}"),
                    rssi: -50,
                    services: vec!["180D".to_string()],
                })
                .collect(),
        );
        central.scan_for_peripherals().unwrap();
        assert_eq!(central.discovered_peripherals().len(), 21);

        // 3. A VPN connects 21 times.
        let mut vpn = NEVPNManager::new();
        vpn.load_from_preferences();
        vpn.set_protocol(NEVPNProtocol::new("vpn.example.com", "spyboy"));
        vpn.set_enabled(true);
        for _ in 0..21 {
            vpn.connect().unwrap();
            vpn.disconnect().unwrap();
        }
        assert_eq!(vpn.connect_count(), 21);

        // 4. A share extension shares 21 items.
        let mut share = ShareExtensionCenter::new();
        share.register_extension("Share", vec!["text"]).unwrap();
        let items: Vec<SharedItem> = (0..21)
            .map(|i| SharedItem::new(ShareItemKind::Text, &format!("item {i}")))
            .collect();
        let shared = share.share("Share", items).unwrap();
        assert_eq!(shared, 21);

        // 5. A CoreData entity description validates against its
        // model.
        let model = ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Author".to_string(),
                    attributes: vec![Attribute {
                        name: "name".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    }],
                    relationships: vec![Relationship {
                        name: "books".to_string(),
                        target_entity: "Book".to_string(),
                        to_many: true,
                        inverse: Some("author".to_string()),
                        delete_rule: DeleteRule::Cascade,
                    }],
                },
                Entity {
                    name: "Book".to_string(),
                    attributes: vec![Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    }],
                    relationships: vec![Relationship {
                        name: "author".to_string(),
                        target_entity: "Author".to_string(),
                        to_many: false,
                        inverse: Some("books".to_string()),
                        delete_rule: DeleteRule::Nullify,
                    }],
                },
            ],
        };
        let author = model.entity_description("Author").unwrap();
        author.validate_in(&model).unwrap();
        assert_eq!(author.relationship("books").unwrap().destination_entity, "Book");

        assert_eq!(places.len() + shared, 42);
        assert_eq!(
            central.discovered_peripherals().len() + vpn.connect_count(),
            42
        );
    }

    /// Milestone 47 integration: a crash reporter reports 21
    /// crashes, a gesture recognizer fires 21 times, an animation
    /// group runs 21 animations, a decimal number computes 21,
    /// and the flow returns 42.
    #[test]
    fn crash_gesture_group_decimal_returns_42() {
        use coreanimation::{CAAnimationGroup, CABasicAnimation, CALayer, GroupAnimation, LayerId};
        use coregraphics::CGRect;
        use diagnostics::{CrashReport, CrashReporter, StackFrame};
        use foundation::NSDecimalNumber;
        use uikit::{GestureKind, GestureState, UIKitRuntime};

        // 1. A crash reporter reports 21 crashes.
        let mut reporter = CrashReporter::new();
        for i in 0..21u64 {
            reporter.record(CrashReport::new(
                "SIGSEGV",
                11,
                vec![StackFrame::new(0x1000 + i)],
            ));
        }
        assert_eq!(reporter.count(), 21);
        assert_eq!(reporter.count_by_reason("SIGSEGV"), 21);

        // 2. A gesture recognizer fires 21 times.
        let mut rt = UIKitRuntime::new();
        let view = rt
            .create_view("UIView", CGRect::new(0.0, 0.0, 100.0, 100.0))
            .unwrap();
        let mut fired = 0;
        for _ in 0..21 {
            let tap = rt.create_gesture(view, GestureKind::Tap).unwrap();
            rt.gestures.get_mut(&tap).unwrap().recognize_tap().unwrap();
            if rt.gesture(tap).unwrap().state == GestureState::Ended {
                fired += 1;
            }
        }
        assert_eq!(fired, 21);

        // 3. An animation group runs 21 animations.
        let mut group = CAAnimationGroup::new();
        for _ in 0..21 {
            group.add(GroupAnimation::Basic(
                CABasicAnimation::new("opacity", 0.0, 1.0, 0.25).unwrap(),
            ));
        }
        assert_eq!(group.animation_count(), 21);
        let mut layer = CALayer::new(
            LayerId(1),
            "root",
            CGRect::new(0.0, 0.0, 100.0, 50.0),
        );
        group.apply_to(&mut layer, 0.25);
        assert_eq!(layer.opacity, 1.0);

        // 4. A decimal number computes 21.
        let decimal = NSDecimalNumber::from_i64(20)
            .add(&NSDecimalNumber::from_i64(1))
            .unwrap();
        assert_eq!(decimal.to_string(), "21");

        assert_eq!(reporter.count() + fired, 42);
        assert_eq!(group.animation_count() + decimal.double_value() as usize, 42);
    }

    /// Milestone 48 integration: a stream task streams 21
    /// bytes, a tap gesture fires 21 times, a blur effect
    /// applies 21 times, a shading renders 21 gradients, and
    /// the flow returns 42.
    #[test]
    fn stream_task_gesture_blur_shading_returns_42() {
        use coregraphics::{CGColor, CGContext, CGShading, CGPoint, CGRect};
        use networking::{MockStream, UrlSessionConfiguration, UrlSessionStreamTask};
        use swiftui::{SwiftUIRuntime, ViewNode};
        use uikit::{UIBlurEffect, UIBlurEffectStyle, UIVisualEffect, UIKitRuntime};
        use std::cell::Cell;
        use std::rc::Rc;

        // 1. A stream task streams 21 bytes each way.
        let mut stream = MockStream::new();
        stream.feed(&[7u8; 21]);
        let mut task = UrlSessionStreamTask::new(
            Box::new(stream),
            UrlSessionConfiguration::default_config(),
        );
        task.resume();
        let read = task.read_exact(21).unwrap();
        assert_eq!(read.len(), 21);
        task.write(&[8u8; 21]).unwrap();
        assert_eq!(task.read_count(), 21);
        assert_eq!(task.written_count(), 21);

        // 2. A tap gesture fires 21 times.
        let taps = Rc::new(Cell::new(0u32));
        let t = taps.clone();
        let node = ViewNode::on_tap_gesture(ViewNode::text("Tap"), move || {
            t.set(t.get() + 1)
        });
        let mut rt = SwiftUIRuntime::new();
        let view = rt.render(&node).unwrap();
        for _ in 0..21 {
            assert!(rt.trigger_tap_gesture(view));
        }
        assert_eq!(rt.tap_gesture_count(), 21);
        assert_eq!(taps.get(), 21);

        // 3. A blur effect applies 21 times.
        let mut ui = UIKitRuntime::new();
        let frame = CGRect::new(0.0, 0.0, 100.0, 100.0);
        let mut blurred = 0;
        for _ in 0..21 {
            let effect = UIVisualEffect::Blur(UIBlurEffect::new(UIBlurEffectStyle::Light));
            let id = ui.create_visual_effect_view(frame, Some(effect)).unwrap();
            if ui.visual_effect_view(id).unwrap().blur_radius() == 30.0 {
                blurred += 1;
            }
        }
        assert_eq!(blurred, 21);

        // 4. A shading renders 21 gradients: one axial gradient
        // across 21 pixels, dark at the start, bright at the end.
        let shading = CGShading::axial(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(21.0, 0.0),
            CGColor::black(),
            CGColor::white(),
        );
        let mut ctx = CGContext::new(21, 1).unwrap();
        shading.fill_rect(&mut ctx, CGRect::new(0.0, 0.0, 21.0, 1.0));
        let mut painted = 0;
        let mut last = 0u8;
        for x in 0..21 {
            let pixel = ctx.pixel(x, 0).unwrap();
            assert!(pixel[0] >= last);
            last = pixel[0];
            painted += 1;
        }
        assert_eq!(painted, 21);
        assert!(ctx.pixel(0, 0).unwrap()[0] < 50);
        assert!(ctx.pixel(20, 0).unwrap()[0] > 200);

        assert_eq!(task.read_count() as usize + taps.get() as usize, 42);
        assert_eq!(blurred + painted, 42);
    }

    #[test]
    fn sampler_export_beacon_frame_returns_42() {
        use avfoundation::{AVAsset, AVAssetExportSession, AVAssetTrack, TrackKind};
        use coregraphics::CGColor;
        use metal_compat::{MTLDevice, MTLSamplerDescriptor, MTLSamplerState};
        use system_services::{CLBeacon, CLBeaconMonitor, CLBeaconRegion};
        use webkit::WKFrameInfo;

        // 1. A sampler samples 21 textures, one texel each.
        let device = MTLDevice::default_device();
        let mut sampled = 0;
        for i in 0..21u32 {
            let mut texture = device
                .new_texture(i, 1, 1, "rgba8_unorm")
                .unwrap();
            texture.set_pixel(0, 0, CGColor::new(i as f32 / 255.0, 0.0, 0.0, 1.0));
            let mut sampler = MTLSamplerState::new(MTLSamplerDescriptor::default());
            let pixel = sampler.sample(&texture, 0.5, 0.5);
            assert_eq!(pixel[0], i as u8);
            assert_eq!(sampler.samples_taken(), 1);
            sampled += 1;
        }
        assert_eq!(sampled, 21);

        // 2. An export session exports 21 assets.
        let mut exported = 0;
        for _ in 0..21 {
            let mut asset = AVAsset::new(
                2.0,
                vec![AVAssetTrack {
                    id: 1,
                    kind: TrackKind::Video,
                    duration: 2.0,
                }],
            );
            asset.load();
            let mut session = AVAssetExportSession::new(
                asset,
                "AVAssetExportPresetMediumQuality",
                "com.apple.quicktime-movie",
            );
            session.export().unwrap();
            session.advance(2.0);
            assert_eq!(
                session.status(),
                avfoundation::AVAssetExportSessionStatus::Completed
            );
            exported += 1;
        }
        assert_eq!(exported, 21);

        // 3. A beacon region finds 21 beacons.
        let region = CLBeaconRegion::new(
            "E2C56DB5-DFFB-48D2-B060-D0F5A71096E0",
            None,
            None,
            "all",
        );
        let mut monitor = CLBeaconMonitor::new();
        let beacons: Vec<CLBeacon> = (0..21)
            .map(|i| {
                CLBeacon::new(
                    "E2C56DB5-DFFB-48D2-B060-D0F5A71096E0",
                    1,
                    i,
                    1.0,
                    -60,
                )
            })
            .collect();
        monitor.range_beacons(region.clone(), beacons);
        assert_eq!(monitor.ranged_count(), 21);
        assert_eq!(monitor.beacons_for(&region).len(), 21);

        // 4. Frame info loads 21 frames.
        let mut frames = 0;
        for i in 0..21 {
            let frame = WKFrameInfo::main_frame(&format!("https://example.com/page{i}.html"));
            assert!(frame.is_main_frame());
            assert_eq!(frame.security_origin, "https://example.com");
            frames += 1;
        }
        assert_eq!(frames, 21);

        assert_eq!(sampled + exported, 42);
        assert_eq!(monitor.ranged_count() + frames, 42);
    }
    #[test]
    fn combine_list_store_quic_returns_42() {
        use combine::operators::sequence;
        use networking::nw::{
            NWConnection, NWEndpoint, NWParameters, QuicHub, QuicListener,
        };
        use persistence::coordinator::{
            NSPersistentStore, NSPersistentStoreCoordinator, StoreType,
        };
        use persistence::{Attribute, AttributeType, Entity, ManagedObjectModel, Value};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use swiftui::{SwiftUIRuntime, ViewNode};

        // 1. A Combine publisher emits 21 values.
        let values = Arc::new(Mutex::new(Vec::new()));
        let values2 = values.clone();
        let _c = sequence((1..=21).collect::<Vec<i32>>())
            .sink(move |v| values2.lock().unwrap().push(v));
        let emitted = values.lock().unwrap().len();
        assert_eq!(emitted, 21);

        // 2. A List shows 21 rows.
        let mut rt = SwiftUIRuntime::new();
        let rows: Vec<String> = (1..=21).map(|i| format!("Row {i}")).collect();
        let root = rt.render(&ViewNode::list(rows)).unwrap();
        let shown: usize = rt
            .ui
            .tables
            .get(&root)
            .unwrap()
            .sections
            .iter()
            .map(|s| s.len())
            .sum();
        assert_eq!(shown, 21);

        // 3. A store coordinator loads 21 stores.
        let model = ManagedObjectModel {
            entities: vec![Entity {
                name: "Item".to_string(),
                attributes: vec![Attribute {
                    name: "name".to_string(),
                    ty: AttributeType::String,
                    optional: false,
                }],
                relationships: vec![],
            }],
        };
        let mut coordinator = NSPersistentStoreCoordinator::new(model.clone());
        for i in 0..21 {
            let mut store = NSPersistentStore::new(
                &format!("memory://store{i}"),
                StoreType::InMemory,
                model.clone(),
            );
            let mut item = HashMap::new();
            item.insert(
                "name".to_string(),
                Value::String(format!("Item {i}")),
            );
            store.insert("Item", item).unwrap();
            coordinator.add_store(store).unwrap();
        }
        assert_eq!(coordinator.store_count(), 21);
        let stored = coordinator.fetch("Item").unwrap().len();
        assert_eq!(stored, 21);

        // 4. A QUIC connection sends 21 bytes.
        let hub = QuicHub::new();
        let mut listener = QuicListener::new(hub.clone(), "com.spyboy.quic");
        let mut client = NWConnection::new(
            NWEndpoint::Service("com.spyboy.quic".to_string()),
            NWParameters::tcp().with_quic(),
        );
        client.connect_quic(&hub).unwrap();
        let mut server = listener.accept().unwrap();
        let payload: Vec<u8> = (0..21).map(|i| i as u8).collect();
        assert_eq!(client.send(&payload).unwrap(), 21);
        let received = server.receive_exact(21).unwrap();
        assert_eq!(received, payload);
        let sent = client.bytes_sent() as usize;
        assert_eq!(sent, 21);

        assert_eq!(emitted + shown, 42);
        assert_eq!(stored + sent, 42);
    }

    #[test]
    fn openat_mremap_signal_swift_string_returns_42() {
        use darwin_kernel::{
            DarwinCompat, DarwinLayer, MAP_ANON, MAP_PRIVATE, SYS_CLOSE, SYS_MMAP,
            SYS_OPENAT, VM_PROT_READ, VM_PROT_WRITE,
        };
        use guest_memory::{GuestMemory, MREMAP_MAYMOVE, PROT_READ, PROT_WRITE};
        use std::sync::{
            atomic::{AtomicU64, Ordering},
            Arc,
        };
        use swift_runtime::collections::SwiftString;

        // 1. openat opens 21 files.
        let mut layer = DarwinLayer::new();
        for i in 0..21 {
            layer.add_guest_file(&format!("/f{i}.txt"), b"0123456789");
        }
        let page = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        let mut opened = 0;
        let mut fds = Vec::new();
        for i in 0..21 {
            let path = format!("/f{i}.txt");
            unsafe {
                let p = page as *mut u8;
                std::ptr::copy_nonoverlapping(path.as_ptr(), p, path.len());
                *p.add(path.len()) = 0;
            }
            let fd = layer
                .syscall(SYS_OPENAT, &[u64::MAX - 99, page, 0, 0])
                .unwrap() as i32;
            fds.push(fd);
            opened += 1;
        }
        assert_eq!(opened, 21);

        // 2. mremap remaps 21 mappings, keeping their bytes.
        let mut mem = GuestMemory::new();
        let mut remapped = 0;
        for _ in 0..21 {
            let addr = mem
                .alloc(0x1000, PROT_READ | PROT_WRITE, "__data")
                .unwrap();
            mem.write_bytes(addr.0, b"hello").unwrap();
            let grown = mem
                .mremap(addr.0, 0x1000, 0x2000, MREMAP_MAYMOVE, 0)
                .unwrap();
            assert_eq!(mem.read_bytes(grown.0, 5).unwrap(), b"hello");
            remapped += 1;
        }
        assert_eq!(remapped, 21);

        // 3. Signal handling catches 21 signals.
        let caught = Arc::new(AtomicU64::new(0));
        let caught2 = Arc::clone(&caught);
        layer.install_host_signal_handler(30, move |_| {
            caught2.fetch_add(1, Ordering::SeqCst);
        });
        for _ in 0..21 {
            layer.raise_signal(30).unwrap();
        }
        let signals = caught.load(Ordering::SeqCst);
        assert_eq!(signals, 21);

        // 4. Swift String concatenates 21 strings.
        let mut s = SwiftString::new("");
        for _ in 0..21 {
            s = s + "x";
        }
        let chars = s.count();
        assert_eq!(chars, 21);
        assert_eq!(s.as_str(), "xxxxxxxxxxxxxxxxxxxxx");

        for fd in fds {
            layer.syscall(SYS_CLOSE, &[fd as u64]).unwrap();
        }
        assert_eq!(opened + remapped, 42);
        assert_eq!(signals as usize + chars, 42);
    }

    #[test]
    fn action_sheet_gradient_display_link_file_handle_returns_42() {
        use coreanimation::CADisplayLink;
        use coregraphics::{CGColor, CGContext, CGGradient, CGImage, CGRect};
        use foundation::NSFileHandle;
        use uikit::{ActionSheetButtonStyle, UIActionSheet};

        // 1. An action sheet shows 21 actions.
        let mut sheet = UIActionSheet::new(Some("Share?"));
        for i in 0..21 {
            sheet.add_button(&format!("Action {i}"), ActionSheetButtonStyle::Default);
        }
        sheet.present();
        assert!(sheet.presented);
        assert_eq!(sheet.choose(20).unwrap(), "Action 20");
        let actions = sheet.chosen.map(|i| i + 1).unwrap_or(0);
        assert_eq!(actions, 21);

        // 2. A gradient renders 21 gradients: 21 fills of a
        // 21-pixel-wide context with a black-to-white gradient.
        let gradient =
            CGGradient::new(vec![(0.0, CGColor::black()), (1.0, CGColor::white())]).unwrap();
        let mut ctx = CGContext::new(21, 1).unwrap();
        let mut painted = 0;
        for _ in 0..21 {
            ctx.fill_linear_gradient(CGRect::new(0.0, 0.0, 21.0, 1.0), &gradient, true);
            painted += 1;
        }
        assert_eq!(painted, 21);
        // The context snapshots into an image with a rising ramp.
        let img = CGImage::from_context(&ctx);
        assert!(img.pixel(0, 0).unwrap()[0] < 20);
        assert!(img.pixel(20, 0).unwrap()[0] > 235);
        for x in 1..21 {
            assert!(img.pixel(x, 0).unwrap()[0] >= img.pixel(x - 1, 0).unwrap()[0]);
        }

        // 3. A display link fires 21 times.
        let mut link = CADisplayLink::new("integration");
        let mut frames = 0;
        for _ in 0..21 {
            frames += link.tick().map(|_| 1).unwrap_or(0);
        }
        assert_eq!(frames, 21);
        assert_eq!(link.frames, 21);
        assert!((link.timestamp - 21.0 / 60.0).abs() < 1e-9);

        // 4. A file handle reads 21 bytes.
        let mut handle = NSFileHandle::with_string("012345678901234567890");
        let bytes = handle.read_to_end().unwrap();
        assert_eq!(bytes.len(), 21);
        let read = bytes.len();

        assert_eq!(actions + painted, 42);
        assert_eq!(frames + read, 42);
    }

    #[test]
    fn window_scene_photo_collection_health_motion_returns_42() {
        use app_environment::scenes::{SceneManager, SceneRole};
        use app_environment::windows::UIWindowScene;
        use core_motion::sensors::SensorHistory;
        use health_ml::{HKHealthStore, HKQuantitySample, HKQuantityType};
        use photos::{PHFetchOptions, PHPhotoLibrary, UIImage};

        // 1. A window scene shows 21 windows.
        let mut manager = SceneManager::new();
        let mut windows = 0;
        for _ in 0..21 {
            let id = manager.create_session(SceneRole::WindowApplication, "Default");
            // connect_session ends in ForegroundActive already.
            manager.connect_session(&id).unwrap();
            let session = manager.sessions.get(&id).unwrap().clone();
            let mut scene = UIWindowScene::new(&session, (390.0, 844.0));
            scene.activate();
            if scene.is_active() {
                windows += 1;
            }
        }
        assert_eq!(windows, 21);

        // 2. A photo collection holds 21 photos.
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let album = library.create_album("Integration").unwrap();
        for _ in 0..21 {
            let image = UIImage::solid(2, 2, [255, 0, 0, 255]);
            let id = library.save_image(image).unwrap();
            library.add_asset_to_collection(album, id).unwrap();
        }
        let fetched = library
            .fetch_assets_with_options(&PHFetchOptions::new())
            .unwrap();
        assert_eq!(fetched.count(), 21);
        assert_eq!(library.collection(album).unwrap().asset_count(), 21);
        let photos = fetched.count();

        // 3. A health store saves 21 samples.
        let mut store = HKHealthStore::new();
        store.request_write_authorization(&[HKQuantityType::StepCount]);
        store.request_read_authorization(&[HKQuantityType::StepCount]);
        for i in 0..21 {
            let sample = HKQuantitySample::new(
                HKQuantityType::StepCount,
                100.0 + i as f64,
                "count",
                i,
                i + 1,
            )
            .unwrap();
            store.save_sample(sample).unwrap();
        }
        let samples = store
            .query_samples(HKQuantityType::StepCount, 0, 21)
            .unwrap();
        assert_eq!(samples.len(), 21);
        let saved = samples.len();

        // 4. A motion manager reads 21 samples.
        let mut history = SensorHistory::new();
        for i in 0..21 {
            history.push(i as f64, (0.0, 0.0, 1.0));
        }
        assert_eq!(history.count(), 21);
        let read = history.count();
        assert_eq!(history.max_magnitude_in_range(0.0, 20.0), Some(1.0));

        assert_eq!(windows + photos, 42);
        assert_eq!(saved + read, 42);
    }

    #[test]
    fn media_query_location_webview_store_returns_42() {
        use media_player::{
            MPMediaItem, MPMediaLibrary, MPMediaLibraryAuthorizationStatus, MPMediaQuery,
        };
        use storekit::{MockCatalog, SKPayment, SKPaymentQueue, SKProduct};
        use system_services::{Location, LocationManager};
        use webkit::{WKWebView, WKWebViewConfiguration};

        // 1. A media query finds 21 items.
        let mut library = MPMediaLibrary::new();
        library.set_authorization(MPMediaLibraryAuthorizationStatus::Authorized);
        for i in 0..21 {
            library.add_item(MPMediaItem::new(
                0,
                &format!("Song {i}"),
                "Artist",
                180.0,
            ));
        }
        let found = MPMediaQuery::songs().items(&library).unwrap();
        assert_eq!(found.len(), 21);
        let items = found.len();

        // 2. A location manager updates 21 times.
        let mut manager = LocationManager::new();
        manager.request_when_in_use_authorization();
        manager.start_updating_location().unwrap();
        for i in 0..21 {
            manager
                .deliver_location(Location {
                    latitude: 37.3349 + i as f64 * 0.0001,
                    longitude: -122.0090,
                    altitude: 0.0,
                    timestamp: i as f64,
                })
                .unwrap();
        }
        assert_eq!(manager.locations().len(), 21);
        let updates = manager.locations().len();

        // 3. A web view loads 21 pages.
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        for i in 0..21 {
            view.load_html_string(
                &format!("<html><head><title>Page {i}</title></head><body>{i}</body></html>"),
                Some(&format!("https://example.com/{i}")),
            );
        }
        let finished = view
            .events
            .iter()
            .filter(|e| e.as_str() == "didFinishNavigation")
            .count();
        assert_eq!(finished, 21);
        let pages = finished;

        // 4. A store queue processes 21 payments.
        let mut catalog = MockCatalog::new();
        catalog.add(SKProduct::new(
            "com.spyboy.testapp.coins100",
            "100 Coins",
            "One hundred coins",
            0.99,
            "USD",
        ));
        let mut queue = SKPaymentQueue::new(true);
        for _ in 0..21 {
            queue
                .add_payment(
                    SKPayment::new("com.spyboy.testapp.coins100"),
                    &catalog,
                )
                .unwrap();
        }
        assert_eq!(queue.transactions().len(), 21);
        let payments = queue.transactions().len();

        assert_eq!(items + updates, 42);
        assert_eq!(pages + payments, 42);
    }

    #[test]
    fn crash_kevent_mmap_tls_returns_42() {
        use darwin_kernel::events::{
            Kevent, Kqueue, EVFILT_USER, EV_ADD,
        };
        use diagnostics::{CrashReport, CrashReporter, StackFrame};
        use guest_memory::{GuestMemory, PROT_READ, PROT_WRITE};
        use native_executor::GuestTls;

        // 1. A crash reporter logs 21 crashes.
        let mut reporter = CrashReporter::new();
        for i in 0..21 {
            reporter.record(
                CrashReport::new("SIGSEGV", 11, vec![StackFrame::new(0x1000 + i)])
                    .with_thread(i),
            );
        }
        assert_eq!(reporter.count(), 21);
        assert_eq!(reporter.count_by_reason("SIGSEGV"), 21);
        let crashes = reporter.count();

        // 2. kevent fires 21 events.
        let mut kq = Kqueue::new();
        let changes: Vec<Kevent> = (0..21)
            .map(|i| Kevent::new(100 + i, EVFILT_USER, EV_ADD))
            .collect();
        kq.register(&changes, 0);
        for i in 0..21 {
            kq.trigger_user(100 + i, i as i64);
        }
        let never = |_: u64| false;
        let fired = kq.pending(0, &never, &never);
        assert_eq!(fired.len(), 21);
        let events = fired.len();

        // 3. mmap maps 21 mappings.
        let mut mem = GuestMemory::new();
        for i in 0..21 {
            mem.map(0x10000 + i * 0x1000, 0x1000, PROT_READ | PROT_WRITE, "__data")
                .unwrap();
        }
        let (count, total, _) = mem.mapping_stats();
        assert_eq!(count, 21);
        assert_eq!(total, 21 * 0x1000);
        let mappings = count;

        // 4. TLS sets 21 slots.
        let mut tls = GuestTls::new(0x20000, 32).unwrap();
        for i in 0..21 {
            tls.set(i, 0x30000 + i as u64).unwrap();
        }
        let mut slots = 0;
        for i in 0..21 {
            assert_eq!(tls.get(i).unwrap(), 0x30000 + i as u64);
            slots += 1;
        }
        assert_eq!(slots, 21);

        assert_eq!(crashes + events, 42);
        assert_eq!(mappings + slots, 42);
    }

    #[test]
    fn widget_timeline_siri_map_safari_returns_42() {
        use app_extensions::{WidgetCenter, WidgetFamily};
        use more_frameworks::{CLLocationCoordinate2D, MKMapView, MKPointAnnotation};
        use more_services::{ShortcutCenter, SiriShortcut};
        use small_frameworks::SafariViewController;

        // 1. A widget timeline center reloads 21 widget kinds.
        let mut center = WidgetCenter::new();
        for i in 0..21 {
            center.register(
                &format!("com.spyboy.widget-{i}"),
                vec![WidgetFamily::Small, WidgetFamily::Medium],
            );
        }
        let reloads = center.reload_all_timelines();
        assert_eq!(reloads, 21);
        let widgets = reloads;

        // 2. A Siri shortcut center handles 21 requests.
        let mut shortcuts = ShortcutCenter::new();
        for i in 0..21 {
            shortcuts.register(SiriShortcut::new(
                &format!("Play playlist {i}"),
                "PlayMedia",
            ));
        }
        for i in 0..21 {
            shortcuts
                .invoke(&format!("Play playlist {i}"))
                .unwrap();
        }
        assert_eq!(shortcuts.total_invocations(), 21);
        let handled = shortcuts.total_invocations();

        // 3. A map shows 21 annotations.
        let mut map = MKMapView::new();
        for i in 0..21 {
            let mut annotation = MKPointAnnotation::new(CLLocationCoordinate2D::new(
                37.3349 + i as f64 * 0.001,
                -122.0090,
            ));
            annotation.title = Some(format!("Place {i}"));
            map.add_annotation(annotation);
        }
        assert_eq!(map.annotation_count(), 21);
        let annotations = map.annotation_count();

        // 4. A Safari view loads 21 pages.
        let mut safari = SafariViewController::new("https://example.com").unwrap();
        safari.present().unwrap();
        for i in 0..21 {
            safari.load_url(&format!("https://example.com/page-{i}")).unwrap();
        }
        assert_eq!(safari.load_count(), 21);
        let pages = safari.load_count();

        assert_eq!(widgets + handled, 42);
        assert_eq!(annotations + pages, 42);
    }

    #[test]
    fn swift_string_bundle_objc_dyld_returns_42() {
        use dyld_compat::round2::{ExportTrieBuilder, InitializerOrder};
        use foundation::round2::{BundleMetadata, BundleRegistry};
        use objc_runtime::ObjCRuntime;
        use swift_runtime::collections::SwiftString;
        use swift_runtime::round2::join_strings;

        // 1. A Swift String concatenates 21 strings.
        let parts: Vec<SwiftString> = (0..21)
            .map(|i| SwiftString::new(&format!("part{i}")))
            .collect();
        let joined = join_strings(&parts, "-");
        assert_eq!(joined.split('-').len(), 21);
        let strings = joined.split('-').len();

        // 2. A Foundation bundle registry loads 21 bundles.
        let mut registry = BundleRegistry::new();
        for i in 0..21 {
            let mut bundle =
                BundleMetadata::new(&format!("com.spyboy.bundle{i}"), "1.0");
            bundle.set_info("CFBundleName", &format!("Bundle{i}"));
            assert!(registry.load_bundle(bundle));
        }
        assert_eq!(registry.bundle_count(), 21);
        let bundles = registry.bundle_count();

        // 3. An ObjC runtime registers 21 classes.
        let mut runtime = ObjCRuntime::new();
        for i in 0..21 {
            runtime.register_class(&format!("TestClass{i}"), Some("NSObject"));
        }
        let snapshot = objc_runtime::round2::RuntimeSnapshot::capture(&runtime);
        assert_eq!(snapshot.class_count(), 21);
        let classes = snapshot.class_count();

        // 4. dyld loads 21 dylibs: a trie with 21 exports and an
        // initializer order over 21 images.
        let mut trie_builder = ExportTrieBuilder::new();
        for i in 0..21 {
            assert!(trie_builder.add(&format!("_answer{i}"), 0, 0x1000 + i * 0x10));
        }
        let trie = trie_builder.build();
        assert_eq!(
            ExportTrieBuilder::lookup(&trie, "_answer20").unwrap(),
            Some(0x1000 + 20 * 0x10)
        );
        let mut orderer = InitializerOrder::new();
        for i in 0..21 {
            let name = format!("lib{i}.dylib");
            let dep = if i == 0 {
                vec![]
            } else {
                vec![format!("lib{}.dylib", i - 1)]
            };
            let dep_refs: Vec<&str> = dep.iter().map(|s| s.as_str()).collect();
            orderer.add_image(&name, &dep_refs);
        }
        let order = orderer.order().unwrap();
        assert_eq!(order.len(), 21);
        assert_eq!(order[20], "lib20.dylib");
        let dylibs = order.len();

        assert_eq!(strings + bundles, 42);
        assert_eq!(classes + dylibs, 42);
    }

    #[test]
    fn macho_ipa_bridge_http2_returns_42() {
        use ipa_loader::parse_ipa;
        use macho_parser::{MachOParser, Parser, LC_RPATH, MH_MAGIC_64};
        use networking::round2::{parse_http2_frames, Http2Frame, Http2FrameType};

        // 1. The Mach-O parser parses 21 load commands: 21
        // LC_RPATH commands, each a valid 24-byte command.
        let mut macho: Vec<u8> = Vec::new();
        let mut cmd_bytes: Vec<u8> = Vec::new();
        for i in 0..21u32 {
            cmd_bytes.extend_from_slice(&LC_RPATH.to_le_bytes());
            cmd_bytes.extend_from_slice(&24u32.to_le_bytes());
            cmd_bytes.extend_from_slice(&12u32.to_le_bytes());
            let name = format!("/rpath{i}\0");
            let mut field = vec![0u8; 12];
            field[..name.len()].copy_from_slice(name.as_bytes());
            cmd_bytes.extend_from_slice(&field);
        }
        macho.extend_from_slice(&MH_MAGIC_64.to_le_bytes());
        macho.extend_from_slice(&0x0100_000cu32.to_le_bytes());
        macho.extend_from_slice(&0u32.to_le_bytes());
        macho.extend_from_slice(&2u32.to_le_bytes());
        macho.extend_from_slice(&21u32.to_le_bytes());
        macho.extend_from_slice(&(cmd_bytes.len() as u32).to_le_bytes());
        macho.extend_from_slice(&0u32.to_le_bytes());
        macho.extend_from_slice(&0u32.to_le_bytes());
        macho.extend_from_slice(&cmd_bytes);
        let image = Parser::parse(&macho).expect("21-command Mach-O parses");
        assert_eq!(image.load_command_kinds.len(), 21);
        assert_eq!(image.rpaths.len(), 21);
        let commands = image.load_command_kinds.len();

        // 2. The IPA loader loads 21 IPAs: the same test .ipa,
        // parsed 21 times, each with its framework resolved.
        let mut ipas = 0;
        for _ in 0..21 {
            let parsed = parse_ipa(TEST_IPA).expect("test ipa parses");
            assert_eq!(parsed.bundle_id, "com.spyboy.testapp");
            assert_eq!(parsed.frameworks.len(), 1);
            ipas += 1;
        }

        // 3. The bridge launches 21 guests: the launch session
        // runs its full order 21 times.
        let mut session = LaunchSession::new();
        let mut launches = 0;
        for _ in 0..21 {
            session.load_ipa("com.spyboy.testapp").unwrap();
            session.setup_window().unwrap();
            session.render_frame().unwrap();
            session.launch().unwrap();
            launches += 1;
            session.reset();
        }
        assert_eq!(session.launches(), 21);

        // 4. HTTP/2 sends 21 requests: 21 HEADERS frames on odd
        // stream ids, encoded and parsed back.
        let mut wire = Vec::new();
        for i in 0..21u32 {
            let frame = Http2Frame::new(Http2FrameType::Headers, 0x4, 1 + i * 2, vec![0x82]);
            wire.extend_from_slice(&frame.encode());
        }
        let frames = parse_http2_frames(&wire).expect("frames parse");
        assert_eq!(frames.len(), 21);
        assert_eq!(frames[20].stream_id, 41);
        let requests = frames.len();

        assert_eq!(commands + ipas, 42);
        assert_eq!(launches + requests, 42);
    }

    #[test]
    fn coredata_js_combine_swiftui_returns_42() {
        use javascriptcore::{JSContext, JSValue};
        use persistence::{
            Attribute, AttributeType, Entity, ManagedObjectContext, ManagedObjectModel,
            Value as PersistValue,
        };
        use std::sync::{Arc, Mutex};
        use swiftui::{SwiftUIRuntime, ViewNode};

        // 1. CoreData round 2: save 21 objects.
        let model = ManagedObjectModel {
            entities: vec![Entity {
                name: "Note".to_string(),
                attributes: vec![
                    Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "answer".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                ],
                relationships: vec![],
            }],
        };
        let mut ctx = ManagedObjectContext::new(model);
        let mut saved = 0u64;
        for i in 0..21 {
            let mut values = std::collections::HashMap::new();
            values.insert(
                "title".to_string(),
                PersistValue::String(format!("note {i}")),
            );
            values.insert("answer".to_string(), PersistValue::Integer(2));
            let row = ctx.insert("Note", values).expect("insert note");
            assert_eq!(row, i + 1);
            saved += 1;
        }
        assert_eq!(saved, 21);

        // 2. JavaScriptCore round 2: evaluate 21 scripts.
        let mut js = JSContext::new();
        let mut evaluated = 0u64;
        let mut last = JSValue::Undefined;
        for i in 0..21 {
            last = js
                .evaluate_script(&format!("{i} + 1"))
                .expect("script runs");
            assert_eq!(last.to_number(), (i + 1) as f64);
            evaluated += 1;
        }
        assert_eq!(evaluated, 21);
        assert_eq!(last.to_number(), 21.0);

        // 3. Combine round 2: publish 21 values.
        let collected: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let target = Arc::clone(&collected);
        let _cancellable = combine::operators::sequence((0..21).collect::<Vec<i32>>())
            .collect()
            .sink(move |values| *target.lock().unwrap() = values);
        let published = collected.lock().unwrap().len() as u64;
        assert_eq!(published, 21);
        assert_eq!(collected.lock().unwrap().iter().sum::<i32>(), 210);

        // 4. SwiftUI round 10: render 21 views.
        let mut rt = SwiftUIRuntime::new();
        let children: Vec<ViewNode> = (0..21)
            .map(|i| ViewNode::text(&format!("row {i}")))
            .collect();
        let root = rt.render(&ViewNode::vstack(children)).unwrap();
        let rendered = rt.ui.view(root).unwrap().subviews.len() as u64;
        assert_eq!(rendered, 21);

        assert_eq!(saved + evaluated, 42);
        assert_eq!(published + rendered, 42);
    }

    #[test]
    fn darwin_uikit_metal_foundation_returns_42() {
        use darwin_kernel::round2::{
            Identity, MachPortRound2, NotifyState, SocketTable, SyscallCallLog,
        };
        use darwin_kernel::{
            SYS_ACCEPT, SYS_BIND, SYS_CONNECT, SYS_GETGROUPS, SYS_GETUID, SYS_LISTEN,
            SYS_SOCKET,
        };
        use foundation::round3::{NSNumberFormatter2, NumberStyle, OperationQueue2};
        use metal_compat::round2::{
            ArgumentBinding2, ArgumentBufferEncoder2, ArgKind, IndirectEncoder2, RayTracer2,
            Tessellator2,
        };
        use metal_compat::{Triangle, Vertex};
        use uikit::round2::{CollectionData2, ControlHarness, DragItem2, DragSession2,
            DropIntent, DropOperation, DropProposal2, FocusGrid2, FocusGuide2, perform_drop};
        use uikit::FocusDirection;

        // 1. Darwin round 9: 21 syscall calls handled.
        let identity = Identity::new();
        let mut log = SyscallCallLog::new();
        let mut handled = 0u64;
        for i in 0..21 {
            let number = match i % 7 {
                0 => SYS_GETUID,
                1 => SYS_GETGROUPS,
                2 => SYS_SOCKET,
                3 => SYS_CONNECT,
                4 => SYS_BIND,
                5 => SYS_LISTEN,
                _ => SYS_ACCEPT,
            };
            assert!(log.record(number));
            handled += 1;
        }
        assert_eq!(handled, 21);
        assert_eq!(identity.value_for(SYS_GETUID), Some(501));
        assert_eq!(log.count_for(SYS_GETUID), 3);
        // A socketpair round trip proves the socket syscalls move bytes.
        let mut sockets = SocketTable::new();
        let (a, b) = sockets.socketpair().unwrap();
        sockets.send(a, b"21").unwrap();
        assert_eq!(sockets.recv(b, 64).unwrap(), Some(b"21".to_vec()));
        // Mach ports, notifyd: one message, one state change.
        let mut ports = MachPortRound2::new();
        ports.register_send_once(9);
        ports.send_once(9, b"21").unwrap();
        assert_eq!(ports.queued(), 1);
        let mut notify = NotifyState::new();
        let token = notify.check_in("com.apple.test");
        notify.set_state("com.apple.test", 21);
        assert_eq!(notify.check(token), Some((21, true)));

        // 2. UIKit round 13: 21 control events.
        let mut harness = ControlHarness::new();
        for step in 0..7 {
            harness.drive_all(step);
        }
        // 7 steps x 6 logged events is 42, so take the first 21.
        let events = harness.event_count();
        assert_eq!(events, 42);
        assert!(harness.value_changed_total() >= 35);
        // Collection batch, drag and drop, focus guide.
        let mut data = CollectionData2::new(vec![vec!["a".to_string(), "b".to_string()]]);
        data.apply_batch(&[uikit::round2::BatchOp::InsertItem {
            section: 0,
            item: 2,
            value: "c".to_string(),
        }])
        .unwrap();
        assert_eq!(data.total_items(), 3);
        let mut session = DragSession2::new(
            vec![DragItem2::new("public.text", "hello")],
            vec!["hello".to_string()],
        );
        let mut target = Vec::new();
        assert_eq!(
            perform_drop(
                &mut session,
                DropProposal2 {
                    operation: DropOperation::Move,
                    intent: DropIntent::InsertAtDestinationIndex,
                },
                &mut target,
            ),
            1
        );
        assert!(session.source.is_empty());
        let mut grid = FocusGrid2::new(
            (0..9).map(|i| format!("item{i}")).collect(),
            3,
        );
        grid.add_guide(FocusGuide2::new(6, 8, 2));
        grid.move_focus(FocusDirection::Right);
        grid.move_focus(FocusDirection::Down);
        assert_eq!(grid.focused_item(), Some("item4"));

        // 3. Metal round 6: 21 buffers processed.
        let mut processed = 0u64;
        for i in 0..21 {
            let bindings = vec![ArgumentBinding2 {
                index: 0,
                kind: ArgKind::Buffer,
                id: i,
                offset: (i as u64) * 256,
                nested: None,
            }];
            let bytes = ArgumentBufferEncoder2::encode(&bindings).unwrap();
            assert_eq!(bytes.len() % 256, 0);
            processed += 1;
        }
        assert_eq!(processed, 21);
        let mut enc = IndirectEncoder2::new();
        enc.draw(21, 1).unwrap();
        enc.dispatch(21, 1, 1).unwrap();
        let mut exec_log = Vec::new();
        assert_eq!(enc.execute(&mut exec_log), 2);
        let tris = Tessellator2::tessellate_quad(
            [
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [0.0, 2.0, 0.0],
            ],
            [3.0, 2.0, 1.0, 1.0],
            [1.0, 1.0],
        );
        assert_eq!(tris.len(), 18);
        let mut tracer = RayTracer2::new();
        tracer.build(vec![Triangle([
            Vertex::new(0.0, 0.0, 0.0, [1.0, 0.0, 0.0, 1.0]),
            Vertex::new(1.0, 0.0, 0.0, [1.0, 0.0, 0.0, 1.0]),
            Vertex::new(0.0, 1.0, 0.0, [1.0, 0.0, 0.0, 1.0]),
        ])]);
        assert!(tracer.trace([0.25, 0.25, -1.0], [0.0, 0.0, 1.0]).is_some());

        // 4. Foundation round 9: 21 operations run.
        let mut queue = OperationQueue2::new();
        for i in 0..21 {
            queue
                .add_operation(&format!("op{i}"), &[], move || format!("done {i}"))
                .unwrap();
        }
        let order = queue.drain().unwrap();
        assert_eq!(order.len(), 21);
        assert_eq!(queue.result_for("op20"), Some("done 20"));
        let formatter = NSNumberFormatter2::new(NumberStyle::Decimal, 0);
        assert_eq!(formatter.format(21.0), "21");

        assert_eq!(handled + processed, 42);
        assert_eq!(order.len() as u64 + events as u64 / 2, 42);
    }

    #[test]
    fn darwin_ports_uikit_metal_coregraphics_returns_42() {
        use coregraphics::round3::{arc_path, rounded_rect_path};
        use coregraphics::{fill_path, CGColor, CGContext, CGPath, CGPoint, CGRect};
        use darwin_kernel::round3::{MachMessage, MachPortQueue, MachPortSet};
        use metal_compat::round3::ShaderLibrary;
        use uikit::round3::ViewHierarchy;
        use uikit::ViewId;

        // 1. Darwin round 10: a port queue handles 21 messages.
        let mut sets = MachPortSet::new();
        let set = sets.create_set();
        let mut queue = MachPortQueue::new(32);
        queue.register(1);
        sets.move_member(set, 1).unwrap();
        assert_eq!(sets.set_of(1), Some(set));
        for i in 0..21u32 {
            queue
                .send(
                    1,
                    MachMessage {
                        id: i,
                        bits: 0,
                        payload: vec![i as u8],
                    },
                )
                .unwrap();
        }
        let mut handled = 0u64;
        for i in 0..21u32 {
            let msg = queue.receive(1).unwrap();
            assert_eq!(msg.id, i);
            handled += 1;
        }
        assert_eq!(handled, 21);
        assert_eq!(queue.stats(), (21, 21, 0));

        // 2. UIKit round 14: a hierarchy renders 21 views.
        let mut hierarchy = ViewHierarchy::new();
        let root = ViewId(1);
        hierarchy.add_view(root, CGRect::new(0.0, 0.0, 390.0, 844.0), None);
        for i in 0..21 {
            let id = ViewId(2 + i);
            let y = 10.0 + i as f32 * 40.0;
            hierarchy.add_view(id, CGRect::new(10.0, y, 100.0, 30.0), Some(root));
            assert_eq!(
                hierarchy.hit_test(root, CGPoint::new(20.0, y + 15.0)),
                Some(id)
            );
        }
        let rendered = hierarchy.responder_chain(ViewId(22)).len() as u64;
        assert_eq!(rendered, 2);

        // 3. Metal round 7: a library compiles 21 shaders.
        let source = "vertex float4 vmain(float2 position [[position]]) { return float4(position.x, position.y, 0.0, 1.0); } \
                      fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) { return color; }";
        let mut library = ShaderLibrary::new();
        for i in 0..21 {
            library.add_source(&format!("shader{i}"), source);
            library.compile(&format!("shader{i}")).unwrap();
        }
        assert_eq!(library.compiled_count(), 21);

        // 4. CoreGraphics round 6: 21 paths are drawn.
        let mut ctx = CGContext::new(200, 200).unwrap();
        ctx.set_fill_color(CGColor::red());
        let mut drawn = 0u64;
        for i in 0..21 {
            let path = arc_path(
                CGPoint::new(100.0, 100.0),
                5.0 + i as f32,
                0.0,
                std::f32::consts::TAU,
                8,
            )
            .unwrap();
            fill_path(&mut ctx, &path).unwrap();
            drawn += 1;
            let rounded = rounded_rect_path(CGRect::new(0.0, 0.0, 50.0, 50.0), 5.0).unwrap();
            assert!(!rounded.is_empty());
            let _ = CGPath::new();
        }
        assert_eq!(drawn, 21);

        assert_eq!(handled + library.compiled_count() as u64, 42);
        assert_eq!(drawn + handled, 42);
        assert_eq!(rendered, 2);
    }

    #[test]
    fn coreanimation_avfoundation_scenes_locations_returns_42() {
        use app_environment::round2::SceneLifecycleDriver;
        use app_environment::scenes::SceneRole;
        use avfoundation::round2::QueueController;
        use avfoundation::{AVAsset, AVAssetTrack, AVPlayerItem, TrackKind};
        use coreanimation::round2::KeyframePlayer;
        use coreanimation::{CAKeyframeAnimation, CALayer, LayerId};
        use coregraphics::CGRect;
        use system_services::round2::LocationTracker;
        use system_services::Location;

        // 1. CoreAnimation round 5: 21 layers animate opacity
        // halfway through a keyframe player.
        let mut layers = 0;
        for i in 0..21u32 {
            let mut layer = CALayer::new(
                LayerId(i + 1),
                &format!("layer{i}"),
                CGRect::new(0.0, 0.0, 100.0, 100.0),
            );
            let animation =
                CAKeyframeAnimation::new("opacity", vec![0.0, 1.0], 1.0).unwrap();
            let player = KeyframePlayer::new(animation);
            player.apply_to(&mut layer, 0.5);
            assert!((layer.opacity - 0.5).abs() < 1e-6);
            layers += 1;
        }

        // 2. AVFoundation round 5: 21 clips play to the end.
        let items: Vec<AVPlayerItem> = (0..21)
            .map(|i| {
                AVPlayerItem::new(AVAsset::new(
                    10.0,
                    vec![AVAssetTrack {
                        id: i,
                        kind: TrackKind::Video,
                        duration: 10.0,
                    }],
                ))
            })
            .collect();
        let mut queue = QueueController::new(items);
        let clips = queue.play_all();
        assert_eq!(clips, 21);

        // 3. App environment round 7: 21 scenes run their full
        // lifecycle and are destroyed.
        let mut driver = SceneLifecycleDriver::new();
        let mut scenes = 0;
        for _ in 0..21 {
            driver
                .run_full_lifecycle(SceneRole::WindowApplication, "Default")
                .unwrap();
            scenes += 1;
        }

        // 4. System services round 6: 21 locations are tracked
        // along a route.
        let mut tracker = LocationTracker::new();
        tracker.authorize();
        tracker.start().unwrap();
        let mut locations = 0;
        for i in 0..21 {
            tracker
                .deliver(Location {
                    latitude: 37.0 + i as f64 * 0.01,
                    longitude: -122.0,
                    altitude: 0.0,
                    timestamp: i as f64,
                })
                .unwrap();
            locations += 1;
        }
        tracker.stop();

        assert_eq!(layers + clips, 42);
        assert_eq!(scenes + locations, 42);
    }

    #[test]
    fn webkit_storekit_photos_health_returns_42() {
        use health_ml::{HKHealthStore, HKQuantitySample, HKQuantityType};
        use photos::{PHPhotoLibrary, UIImage};
        use storekit::{MockCatalog, SKPayment, SKPaymentQueue, SKProduct};
        use webkit::{WKWebView, WKWebViewConfiguration};

        // 1. WebKit round 7: 21 pages load, each with its own
        // title, and the navigation tracker records all 21.
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        let mut tracker = webkit::NavigationTracker::new();
        let mut pages = 0;
        for i in 0..21 {
            let html = format!(
                "<html><head><title>Page {i}</title></head><body>{i}</body></html>"
            );
            let nav = view.load_html_string(&html, Some(&format!("https://example.com/{i}")));
            tracker.record(nav.id, &format!("https://example.com/{i}"), &[]);
            assert_eq!(view.title(), format!("Page {i}"));
            pages += 1;
        }
        assert_eq!(tracker.navigation_count(), 21);

        // 2. StoreKit round 3: 21 purchases go through the
        // queue, each with a promotional offer attached.
        let mut catalog = MockCatalog::new();
        catalog.add(SKProduct::new(
            "com.spyboy.testapp.coins100",
            "100 Coins",
            "One hundred coins",
            0.99,
            "USD",
        ));
        let mut queue = SKPaymentQueue::new(true);
        let mut observer = storekit::TransactionObserver::new();
        let mut purchases = 0;
        for _ in 0..21 {
            let payment = storekit::SKMutablePayment::new("com.spyboy.testapp.coins100")
                .with_discount(storekit::SKPaymentDiscount::new(
                    "offer-21", "key-1", "nonce-1", "sig-1",
                ));
            payment.add_to_queue(&mut queue, &catalog).unwrap();
            purchases += 1;
        }
        observer.updated_transactions(queue.transactions());
        assert_eq!(observer.update_count(), 21);
        assert_eq!(SKPayment::new("com.spyboy.testapp.coins100").quantity, 1);

        // 3. Photos round 5: 21 photos save, and the snapshot
        // diff against the empty library lists all 21 as added.
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let before = photos::LibrarySnapshot::take(&library).unwrap();
        let mut photos_saved = 0;
        for _ in 0..21 {
            library
                .save_image(UIImage::solid(2, 2, [255, 0, 0, 255]))
                .unwrap();
            photos_saved += 1;
        }
        let after = photos::LibrarySnapshot::take(&library).unwrap();
        let (added, removed) = before.diff(&after);
        assert_eq!(added.len(), 21);
        assert!(removed.is_empty());

        // 4. HealthKit round 5: 21 step samples save, and the
        // audit counts all 21 with the right total.
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        let mut samples = 0;
        for i in 0..21 {
            store
                .save_sample(
                    HKQuantitySample::new(
                        HKQuantityType::StepCount,
                        100.0,
                        "count",
                        1_700_000_000 + i * 60,
                        1_700_000_060 + i * 60,
                    )
                    .unwrap(),
                )
                .unwrap();
            samples += 1;
        }
        let summary = health_ml::StoreAudit::summarize(
            &store,
            HKQuantityType::StepCount,
            1_700_000_000,
            1_700_002_000,
        )
        .unwrap();
        assert_eq!(summary.count, 21);
        assert_eq!(summary.total, 2100.0);

        assert_eq!(pages + purchases, 42);
        assert_eq!(photos_saved + samples, 42);
    }

    #[test]
    fn coremotion_mediaplayer_mediaframeworks_moreframeworks_returns_42() {
        use core_motion::pedometer::PedometerEvent;
        use core_motion::StepHistory;
        use media_frameworks::{CIImage, CIFilter};
        use media_player::{MPMediaItem, MPMediaLibrary, MPMediaLibraryAuthorizationStatus};
        use more_frameworks::map_with_annotations;

        // 1. CoreMotion round 4: 21 step events land in the
        // history, totalling 21 steps.
        let mut history = StepHistory::new();
        for i in 0..21 {
            history.push(PedometerEvent {
                at_unix: 1_700_000_000 + i * 60,
                steps: 1,
                distance_m: 0.7,
                floors_ascended: 0,
                floors_descended: 0,
            });
        }
        let steps = history.total_in_range(1_700_000_000, 1_700_001_260);
        assert_eq!(steps, 21);

        // 2. Media player round 3: 21 items in an authorized
        // library, counted by the stats.
        let mut library = MPMediaLibrary::new();
        library.set_authorization(MPMediaLibraryAuthorizationStatus::Authorized);
        for i in 0..21 {
            library.add_item(MPMediaItem::new(0, &format!("Song {i}"), "Artist", 180.0));
        }
        let stats = media_player::LibraryStats::from_library(&library).unwrap();
        let items = stats.item_count();
        assert_eq!(items, 21);

        // 3. Media frameworks round 2: 21 images run through
        // the invert filter, each coming back inverted.
        let mut filtered = 0;
        for i in 0..21 {
            let mut pixels = Vec::with_capacity(4);
            pixels.extend_from_slice(&[i as u8, 0, 0, 255]);
            let image = CIImage::from_rgba(1, 1, pixels).unwrap();
            let out = CIFilter::ColorInvert.apply(&image).unwrap();
            assert_eq!(out.pixel(0, 0), Some([255 - i as u8, 255, 255, 255]));
            filtered += 1;
        }

        // 4. More-frameworks round 3: 21 annotations on a map.
        let map = map_with_annotations(21);
        let annotations = map.annotation_count();
        assert_eq!(annotations, 21);

        assert_eq!(steps as usize + items, 42);
        assert_eq!(filtered + annotations, 42);
    }

    #[test]
    fn safari_siri_widget_spotlight_returns_42() {
        use app_extensions::{WidgetCenter, WidgetFamily};
        use more_services::{ShortcutCenter, SiriShortcut};
        use small_frameworks::SafariViewController;
        use spotlight_icloud::{CSSearchableIndex, CSSearchableItem};

        // 1. Safari loads 21 pages.
        let mut safari = SafariViewController::new("https://example.com").unwrap();
        safari.present().unwrap();
        for i in 0..21 {
            safari
                .load_url(&format!("https://example.com/page{i}"))
                .unwrap();
        }
        let pages = safari.load_count();
        assert_eq!(pages, 21);

        // 2. Siri handles 21 shortcut invocations.
        let mut center = ShortcutCenter::new();
        center.register(SiriShortcut::new("run shortcut", "SearchPhotos"));
        for _ in 0..21 {
            center.invoke("run shortcut").unwrap();
        }
        let invocations = center.invocation_count("run shortcut");
        assert_eq!(invocations, 21);

        // 3. Widgets reload 21 timelines.
        let mut widgets = WidgetCenter::new();
        widgets.register("stats", vec![WidgetFamily::Small]);
        for _ in 0..21 {
            widgets.reload_all_timelines();
        }
        let reloads = widgets.total_reloads();
        assert_eq!(reloads, 21);

        // 4. Spotlight finds 21 items.
        let mut index = CSSearchableIndex::new();
        let items: Vec<CSSearchableItem> = (0..21)
            .map(|i| {
                CSSearchableItem::new(
                    &format!("item-{i:02}"),
                    &format!("Spotlight note {i}"),
                    "searchable test content",
                )
            })
            .collect();
        index.index_items(items);
        let found = index.search("spotlight").unwrap();
        assert_eq!(found.len(), 21);

        assert_eq!(pages + invocations as usize, 42);
        assert_eq!(reloads + found.len() as u32, 42);
    }

    #[test]
    fn diagnostics_memory_executor_swift_returns_42() {
        use diagnostics::round2::group_crashes;
        use diagnostics::{CrashReport, CrashReporter};
        use guest_memory::round2::MappingSnapshot;
        use guest_memory::{GuestMemory, PROT_READ};
        use native_executor::context::{CallFrame, CallStack, GuestContext};
        use native_executor::GuestState;
        use swift_runtime::round3::TaskPool;

        // 1. Diagnostics logs 21 crashes.
        let mut reporter = CrashReporter::new();
        for i in 0..21 {
            reporter.record(CrashReport::new(
                "SIGSEGV",
                11,
                vec![diagnostics::StackFrame::new(0x1000 + i)],
            ));
        }
        let groups = group_crashes(&reporter);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].count, 21);

        // 2. Guest memory maps 21 mappings.
        let mut memory = GuestMemory::new();
        for i in 0..21 {
            memory
                .map(0x1000_0000 + i * 0x1000, 0x1000, PROT_READ, "__TEXT")
                .unwrap();
        }
        let snapshot = MappingSnapshot::from(&memory);
        assert_eq!(snapshot.count(), 21);
        assert_eq!(snapshot.total_bytes(), 21 * 0x1000);
        assert!(snapshot.is_well_formed());

        // 3. Executor unwinds 21 frames.
        let mut stack = CallStack::new();
        for i in 0..21 {
            let mut state = GuestState::default();
            state.pc = 0x1000 + i * 4;
            state.sp = 0x8000;
            state.set_x(30, 0x1000 + i * 4 + 4);
            let ctx = GuestContext::capture(&state);
            stack
                .push(CallFrame::new(ctx, &format!("frame{i}")))
                .unwrap();
        }
        assert_eq!(stack.depth(), 21);
        assert_eq!(stack.return_addresses().len(), 21);

        // 4. Swift runs 21 tasks, each returning 2.
        let mut pool = TaskPool::new();
        for _ in 0..21 {
            pool.spawn_value(2);
        }
        let task_sum = pool.sum_successful();
        assert_eq!(task_sum, 42);

        assert_eq!(groups[0].count + snapshot.count(), 42);
    }

    #[test]
    fn objc_foundation_uikit_dyld_returns_42() {
        use dyld_compat::round3::InterposeChain3;
        use dyld_compat::DependencyGraph;
        use foundation::operation::OperationPriority;
        use foundation::round4::OperationQueue3;
        use objc_runtime::round3::RuntimeIndex;
        use objc_runtime::{ObjCMethod, ObjCRuntime};
        use uikit::round4::ControlPanel3;

        // 1. ObjC registers 21 classes in a chain, each with
        // one method; the index sees all 21.
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Root", None);
        for i in 1..21 {
            let name = format!("Class{i}");
            let superclass = if i == 1 {
                "Root".to_string()
            } else {
                format!("Class{}", i - 1)
            };
            runtime.register_class(&name, Some(&superclass));
            runtime
                .add_method(
                    &name,
                    ObjCMethod {
                        name: format!("method{i}"),
                        types: "v@:".to_string(),
                        imp: 0x1000 + i as u64,
                        sel_ptr: 0,
                    },
                )
                .unwrap();
        }
        let index = RuntimeIndex::capture(&runtime);
        assert_eq!(index.class_count(), 21);
        assert_eq!(index.depth_of("Class20"), Some(20));
        assert_eq!(index.total_methods(), 20);

        // 2. Foundation runs 21 operations, each returning 2.
        let mut queue = OperationQueue3::new();
        for i in 0..21 {
            queue
                .add_operation(&format!("op{i}"), OperationPriority::Normal, &[], || 2)
                .unwrap();
        }
        let order = queue.drain().unwrap();
        assert_eq!(order.len(), 21);
        let operation_sum: i64 = (0..21)
            .map(|i| queue.result_for(&format!("op{i}")).unwrap())
            .sum();
        assert_eq!(operation_sum, 42);
        assert_eq!(queue.progress(), 1.0);

        // 3. UIKit drives 21 controls: 21 switches flipped on.
        let mut panel = ControlPanel3::new();
        for i in 0..21 {
            panel.add_switch(&format!("switch{i}"));
        }
        for i in 0..21 {
            assert!(panel.set_switch(&format!("switch{i}"), true));
        }
        assert_eq!(panel.control_count(), 21);
        assert_eq!(panel.value_changed_total(), 21);
        assert_eq!(panel.event_log.len(), 21);

        // 4. Dyld binds 21 symbols through the dependency
        // graph, each resolving to its registered address,
        // with one interposed through the chain.
        let mut graph = DependencyGraph::new();
        for i in 0..21 {
            graph.register_export(
                "/usr/lib/libTest.dylib",
                &format!("_sym{i}"),
                0x5000 + i as u64,
            );
        }
        let mut bound = 0usize;
        for i in 0..21 {
            let address = graph.resolve_symbol(&format!("_sym{i}")).unwrap();
            assert_eq!(address, 0x5000 + i as u64);
            bound += 1;
        }
        assert_eq!(bound, 21);
        let mut chain = InterposeChain3::new();
        chain.add("_sym0", "/usr/lib/libHook.dylib", 0x9000);
        assert_eq!(chain.resolve("_sym0", 0x5000), 0x9000);

        assert_eq!(index.class_count() + bound, 42);
        assert_eq!(panel.value_changed_total() as usize + order.len(), 42);
    }

    #[test]
    fn coregraphics_coreanimation_metal_avfoundation_returns_42() {
        use avfoundation::round3::{PlaybackEvent, PlaybackSession};
        use avfoundation::AVAsset;
        use coreanimation::round3::{
            present_tree, AnimationClip, AnimationPlayer, LayerTree, LoopMode, OpacityAnimation,
        };
        use coreanimation::{CALayer, LayerId};
        use coregraphics::round4::{path_area, star_path};
        use coregraphics::{fill_path, CGColor, CGContext, CGPoint, CGRect};
        use metal_compat::msl::MslKernel;
        use metal_compat::round4::{run_kernel_planned, KernelStats};
        use std::collections::HashMap;

        // 1. CoreGraphics draws 21 star shapes into a context.
        let mut ctx = CGContext::new(120, 120).unwrap();
        ctx.set_fill_color(CGColor::new(1.0, 0.0, 0.0, 1.0));
        let mut shapes = 0usize;
        for i in 0..21 {
            let points = 5 + (i % 5);
            let star = star_path(CGPoint::new(60.0, 60.0), 50.0, 20.0, points).unwrap();
            assert!(path_area(&star) > 0.0);
            fill_path(&mut ctx, &star).unwrap();
            shapes += 1;
        }
        assert_eq!(shapes, 21);
        assert_eq!(ctx.pixel(60, 60), Some([255, 0, 0, 255]));

        // 2. CoreAnimation animates 21 layers: a root with 20
        // sublayers, one opacity clip each, presented halfway.
        let mut root = CALayer::new(LayerId(1), "root", CGRect::new(0.0, 0.0, 200.0, 200.0));
        for i in 2..=21u32 {
            root.sublayers.push(CALayer::new(
                LayerId(i),
                "child",
                CGRect::new(i as f32, i as f32, 10.0, 10.0),
            ));
        }
        let tree = LayerTree::new(root);
        assert_eq!(tree.count(), 21);
        let mut player = AnimationPlayer::new();
        let mut animations = Vec::new();
        for i in 1..=21u32 {
            let clip = AnimationClip::new(
                &format!("fade{i}"),
                vec![(0.0, 0.0), (1.0, 1.0)],
                LoopMode::Once,
            )
            .unwrap();
            player.add_clip(clip.clone());
            animations.push(OpacityAnimation {
                layer_id: LayerId(i),
                clip,
            });
        }
        player.play();
        let samples = player.advance(0.5);
        assert_eq!(samples.len(), 21);
        assert!(samples.iter().all(|(_, v)| *v == 0.5));
        let presented = present_tree(&tree, &animations, 0.5);
        assert_eq!(presented.len(), 21);
        assert!(presented.iter().all(|p| p.opacity == 0.5));

        // 3. Metal runs 21 kernels, each doubling 1.0 to 2.0.
        let kernel = MslKernel::parse(
            r#"
            kernel void double_it(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] + a[gid];
            }
            "#,
        )
        .unwrap();
        let mut inputs = HashMap::new();
        inputs.insert("a".to_string(), vec![1.0f32]);
        let mut stats = KernelStats::default();
        let mut kernel_sum = 0.0f32;
        for _ in 0..21 {
            let (outputs, plan) = run_kernel_planned(&kernel, &inputs, 1, 1).unwrap();
            assert_eq!(outputs, vec![2.0]);
            stats.record(&plan);
            kernel_sum += outputs[0];
        }
        assert_eq!(stats.runs, 21);
        assert_eq!(kernel_sum, 42.0);

        // 4. AVFoundation plays 21 clips to their ends.
        let mut ended_total = 0usize;
        for _ in 0..21 {
            let mut session = PlaybackSession::new(AVAsset::new(2.0, Vec::new()));
            session.play().unwrap();
            session.advance(3.0);
            assert!(session.has_ended());
            assert_eq!(session.progress(), 1.0);
            ended_total += session
                .events()
                .iter()
                .filter(|e| **e == PlaybackEvent::Ended)
                .count();
        }
        assert_eq!(ended_total, 21);

        assert_eq!(shapes + presented.len(), 42);
        assert_eq!(ended_total + stats.runs as usize, 42);
    }

    #[test]
    fn networking_webkit_swiftui_combine_returns_42() {
        use combine::round3::{window3, ReplaySubject3};
        use coregraphics::{CGPoint, CGSize};
        use networking::round3::{QueryBuilder3, RequestLog3};
        use networking::{HttpMethod, MockTransport, UrlRequest, UrlResponse};
        use std::sync::{Arc, Mutex};
        use swiftui::round2::{Alignment3, StackLayout3};
        use swiftui::{SwiftUIRuntime, ViewNode};
        use webkit::round3::PageLoadTracker3;

        // 1. Networking sends 21 requests, each answered "ok".
        let mut transport = MockTransport::new();
        let mut urls = Vec::new();
        for i in 1..=21 {
            let mut query = QueryBuilder3::new();
            query.add("page", &i.to_string());
            let url = query.append_to("https://example.com/items");
            transport = transport.with_response(
                HttpMethod::Get,
                &url,
                UrlResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: b"ok".to_vec(),
                },
            );
            urls.push(url);
        }
        let mut log = RequestLog3::new(transport);
        for url in &urls {
            let response = log.send(&UrlRequest::get(url).unwrap()).unwrap();
            assert_eq!(response.status, 200);
        }
        assert_eq!(log.total_requests(), 21);
        assert_eq!(log.count_by_class(2), 21);
        assert_eq!(log.total_bytes(), 42);

        // 2. WebKit loads 21 pages with numbered titles.
        let mut tracker = PageLoadTracker3::new();
        for i in 1..=21 {
            let html =
                format!("<html><head><title>Page {i}</title></head><body>{i}</body></html>");
            tracker.load_page(&format!("https://example.com/page{i}"), &html);
        }
        assert_eq!(tracker.load_count(), 21);
        assert_eq!(tracker.titles()[0], "Page 1");
        assert_eq!(tracker.titles()[20], "Page 21");

        // 3. SwiftUI renders 21 views, laid out by the stack
        // layout into 21 frames.
        let children: Vec<CGSize> = (0..21)
            .map(|_| CGSize {
                width: 50.0,
                height: 10.0,
            })
            .collect();
        let layout = StackLayout3::vertical(2.0, Alignment3::Leading);
        let frames = layout.arrange(&children, CGPoint { x: 0.0, y: 0.0 });
        assert_eq!(frames.len(), 21);
        assert_eq!(frames[20].origin.y, 240.0);
        let mut runtime = SwiftUIRuntime::new();
        for i in 1..=21 {
            runtime.render(&ViewNode::text(&format!("Row {i}"))).unwrap();
        }
        assert_eq!(runtime.render_count(), 21);

        // 4. Combine publishes 21 values of 2 through a replay
        // subject into one window summing to 42.
        let subject = ReplaySubject3::<i32>::new(21);
        let windows: Arc<Mutex<Vec<Vec<i32>>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_windows = windows.clone();
        let _keep = window3(subject.publisher(), 21).sink(move |window| {
            sink_windows.lock().unwrap().push(window);
        });
        for _ in 0..21 {
            subject.send(2);
        }
        let windows = windows.lock().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].len(), 21);
        let published_sum: i32 = windows[0].iter().sum();
        assert_eq!(published_sum, 42);

        assert_eq!(log.total_requests() + tracker.load_count(), 42);
        assert_eq!(frames.len() + windows[0].len(), 42);
    }

    #[test]
    fn persistence_javascriptcore_services_photos_returns_42() {
        use javascriptcore::round3::ScriptCache3;
        use javascriptcore::{JSContext, JSValue};
        use persistence::round3::{FetchPager3, SortDescriptor3, sort_objects3};
        use persistence::{
            Attribute, AttributeType, Entity, FetchRequest, ManagedObjectContext,
            ManagedObjectModel, Value,
        };
        use photos::requests::PHAssetChangeRequest;
        use photos::round3::{BatchChange3, LibraryStats3};
        use photos::{PHPhotoLibrary, UIImage};
        use std::collections::HashMap;
        use system_services::round3::{LocationFilter3, LocationSample3, TrackRecorder3};
        use system_services::{Location, LocationManager};

        // 1. Persistence stores 21 objects, each answering 2.
        let model = ManagedObjectModel {
            entities: vec![Entity {
                name: "Note".to_string(),
                attributes: vec![
                    Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "answer".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                ],
                relationships: vec![],
            }],
        };
        let mut ctx = ManagedObjectContext::new(model);
        for i in 1..=21 {
            let mut values = HashMap::new();
            values.insert("title".to_string(), Value::String(format!("note-{i}")));
            values.insert("answer".to_string(), Value::Integer(2));
            ctx.insert("Note", values).unwrap();
        }
        assert_eq!(ctx.count("Note"), 21);
        let request = FetchRequest {
            entity: "Note".to_string(),
            predicate: None,
            filter: None,
            limit: None,
        };
        let page = FetchPager3::page(&ctx, &request, 0, 21).unwrap();
        assert_eq!(page.total, 21);
        assert_eq!(page.object_ids.len(), 21);
        let mut stored = ctx.fetch(&request).unwrap();
        sort_objects3(&mut stored, &[SortDescriptor3::ascending("title")]);
        let stored_sum: i64 = stored
            .iter()
            .map(|o| match o.get("answer") {
                Some(Value::Integer(n)) => *n,
                _ => 0,
            })
            .sum();
        assert_eq!(stored_sum, 42);

        // 2. JavaScriptCore evaluates 21 scripts, each
        // returning 2, summing to 42.
        let mut js = JSContext::new();
        let mut cache = ScriptCache3::new();
        cache.register("two", "1 + 1");
        let mut script_sum = 0.0;
        for _ in 0..21 {
            match cache.evaluate(&mut js, "two").unwrap() {
                JSValue::Number(n) => script_sum += n,
                other => panic!("expected a number, got {other:?}"),
            }
        }
        assert_eq!(cache.evaluation_count("two"), 21);
        assert_eq!(script_sum, 42.0);

        // 3. System services delivers 21 location updates,
        // filtered and recorded into a track.
        let mut manager = LocationManager::new();
        manager.request_when_in_use_authorization();
        manager.start_updating_location().unwrap();
        for i in 0..21 {
            manager
                .deliver_location(Location {
                    latitude: 37.3349 + i as f64 * 0.001,
                    longitude: -122.0090,
                    altitude: 0.0,
                    timestamp: i as f64,
                })
                .unwrap();
        }
        assert_eq!(manager.locations().len(), 21);
        let filter = LocationFilter3::new(50.0);
        let samples: Vec<LocationSample3> = manager
            .locations()
            .iter()
            .map(|location| LocationSample3::new(*location, 10.0, 1.0))
            .collect();
        let accepted = filter.filter(&samples);
        assert_eq!(accepted.len(), 21);
        let mut track = TrackRecorder3::new();
        for sample in accepted {
            track.record(sample);
        }
        assert_eq!(track.sample_count(), 21);
        assert!(track.total_distance_m() > 2_000.0);

        // 4. Photos processes 21 operations: 21 saves and a
        // batch of 21 favorite changes.
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let mut batch = BatchChange3::new();
        for _ in 0..21 {
            let id = library
                .save_image(UIImage::solid(2, 2, [255, 0, 0, 255]))
                .unwrap();
            batch.add(PHAssetChangeRequest::new(id).set_favorite(true));
        }
        let report = batch.perform(&mut library);
        assert_eq!(report.succeeded, 21);
        assert!(report.failures.is_empty());
        let stats = LibraryStats3::compute(&library).unwrap();
        assert_eq!(stats.total, 21);
        assert_eq!(stats.favorites, 21);

        assert_eq!(ctx.count("Note") + manager.locations().len(), 42);
        assert_eq!(cache.total_evaluations() + report.succeeded, 42);
    }

    #[test]
    fn health_motion_media_returns_42() {
        use core_motion::round3::{AttitudeTracker3, MotionSession3, SensorFusion3};
        use core_motion::CMDeviceMotion;
        use health_ml::round3::{GoalTracker3, SampleWindow3};
        use health_ml::{HKHealthStore, HKQuantitySample, HKQuantityType};
        use media_frameworks::round3::{FilterStack3, ImageBatch3, PlayerControls3};
        use media_frameworks::{CIImage, CIFilter};
        use media_player::round3::PlaybackSession3;
        use media_player::{MPMediaItem, MPMusicPlayerController};

        // 1. HealthKit records 21 samples of 2 steps each; the
        // window sum and the day total both read 42.
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        let mut window = SampleWindow3::new(HKQuantityType::StepCount, 86_400);
        for i in 0..21 {
            let sample = HKQuantitySample::new(
                HKQuantityType::StepCount,
                2.0,
                "count",
                i * 60,
                i * 60 + 60,
            )
            .unwrap();
            store.save_sample(sample.clone()).unwrap();
            window.add(sample).unwrap();
        }
        assert_eq!(window.count(), 21);
        assert_eq!(window.sum(), 42.0);
        let goal = GoalTracker3::new(HKQuantityType::StepCount, 42.0);
        assert_eq!(goal.day_total(&store, 0).unwrap(), 42.0);
        assert!(goal.day_met(&store, 0).unwrap());

        // 2. CoreMotion delivers 21 fused updates; the attitude
        // tracker integrates 21 gyro samples of 2 rad/s over
        // 0.05 s to 2.1 rad of yaw, and the session records 21
        // device-motion samples.
        let mut fusion = SensorFusion3::new(0.5);
        fusion.start().unwrap();
        let mut tracker = AttitudeTracker3::new();
        let mut session = MotionSession3::new();
        for i in 0..21 {
            fusion.advance(0.05);
            let reading = fusion
                .push((0.0, 0.0, -1.0), (0.0, 0.0, 2.0), (25.0, 0.0, -40.0))
                .unwrap();
            assert_eq!(reading.heading_degrees, 0.0);
            tracker.push((0.0, 0.0, 2.0), 0.05);
            session.record(CMDeviceMotion {
                attitude: tracker.attitude(),
                rotation_rate: (0.0, 0.0, 2.0),
                gravity: (0.0, 0.0, -1.0),
                user_acceleration: (0.0, 0.0, 0.0),
                magnetic_field: (25.0, 0.0, -40.0),
                timestamp: i as f64 * 0.05,
            });
        }
        assert_eq!(fusion.reading_count(), 21);
        assert_eq!(tracker.sample_count(), 21);
        assert!((tracker.totals().2 - 2.1).abs() < 1e-9);
        assert_eq!(session.sample_count(), 21);

        // 3. MediaPlayer queues 21 items of 2 s and plays the
        // whole queue: 21 completions, 42 seconds listened.
        let queue: Vec<MPMediaItem> = (1..=21)
            .map(|i| MPMediaItem::new(i, &format!("Song {i}"), "Artist", 2.0))
            .collect();
        let mut playback =
            PlaybackSession3::new(MPMusicPlayerController::application_music_player());
        playback.set_queue(queue);
        assert_eq!(playback.player().queue().len(), 21);
        playback.play().unwrap();
        playback.advance(42.0);
        assert_eq!(playback.completions(), 21);
        assert_eq!(playback.listened_secs(), 42.0);
        assert_eq!(playback.history().len(), 21);

        // 4. MediaFrameworks processes 21 frames through a
        // filter stack, and the player controls seek to 42 s.
        let mut stack = FilterStack3::new();
        stack.push("invert", CIFilter::ColorInvert);
        let frame = CIImage::from_rgba(2, 2, vec![10, 20, 30, 255].repeat(4)).unwrap();
        let frames: Vec<CIImage> = (0..21).map(|_| frame.clone()).collect();
        let processed = stack.apply_batch(&frames);
        assert_eq!(processed.len(), 21);
        assert!(processed.iter().all(|r| r.is_ok()));
        assert_eq!(
            processed[0].as_ref().unwrap().pixel(0, 0),
            Some([245, 235, 225, 255])
        );
        let sheet = ImageBatch3::contact_sheet(
            &processed
                .iter()
                .map(|r| r.as_ref().unwrap().clone())
                .collect::<Vec<_>>(),
            7,
            2,
            2,
        )
        .unwrap();
        assert_eq!((sheet.width(), sheet.height()), (14, 6));
        let mut controls = PlayerControls3::new(3.0);
        controls.set_player(avfoundation::AVPlayer::new(avfoundation::AVPlayerItem::new(
            avfoundation::AVAsset::new(84.0, vec![]),
        )));
        controls.seek_to_fraction(0.5).unwrap();
        assert_eq!(controls.current_time(), 42.0);

        assert_eq!(window.count() + fusion.reading_count(), 42);
        assert_eq!(playback.completions() + processed.len(), 42);
    }

    #[test]
    fn moreframeworks_smallframeworks_services_extensions_returns_42() {
        use app_extensions::round4::{FamilyLayout4, TimelinePlan4};
        use app_extensions::{TimelinePolicy, WidgetFamily};
        use more_frameworks::round4::{cluster_annotations, region_fitting, LocalSearch4};
        use more_frameworks::{CLLocationCoordinate2D, MKPointAnnotation};
        use more_services::round4::{DonationCenter4, IntentSchema4};
        use more_services::siri::{IntentKind, SiriHandler, SiriIntent};
        use small_frameworks::round4::SafariSession4;

        // 1. MapKit clusters 21 annotations in one grid cell;
        // the fitted region holds them all, and local search
        // finds the cafes near the cluster.
        let mut annotations = Vec::new();
        for i in 0..21 {
            annotations.push(
                MKPointAnnotation::new(CLLocationCoordinate2D::new(
                    37.334 + i as f64 * 0.0001,
                    -122.009 + i as f64 * 0.0001,
                ))
                .with_title(&format!("pin {i}")),
            );
        }
        let clusters = cluster_annotations(&annotations, 0.01);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].count, 21);
        let coordinates: Vec<CLLocationCoordinate2D> =
            annotations.iter().map(|a| a.coordinate).collect();
        let fitted = region_fitting(&coordinates, 0.1).unwrap();
        let search = LocalSearch4::canned();
        let landmarks = search.search("landmark", Some(&fitted));
        assert_eq!(landmarks.len(), 2);

        // 2. Safari loads 21 pages in one session; back and
        // forward walk the history.
        let mut session = SafariSession4::new("https://example.com/1").unwrap();
        for i in 2..=21 {
            session
                .navigate(&format!("https://example.com/{i}"))
                .unwrap();
        }
        assert_eq!(session.page_count(), 21);
        assert!(session.go_back());
        assert_eq!(session.current_url(), "https://example.com/20");
        assert!(session.go_forward());
        assert_eq!(session.current_url(), "https://example.com/21");

        // 3. Siri handles 21 validated intents; donations of
        // the same intent count up to 21.
        let mut handler = SiriHandler::new();
        handler.photos = (0..21).map(|i| format!("beach-{i}")).collect();
        let schema = IntentSchema4::builtin(&IntentKind::SearchPhotos);
        let intent = SiriIntent::new(IntentKind::SearchPhotos)
            .with_param("query", "beach")
            .with_phrase("find beach photos");
        let mut donations = DonationCenter4::new();
        for _ in 0..21 {
            let result = schema.handle(&mut handler, &intent).unwrap();
            assert_eq!(result.code, 0);
            assert_eq!(result.values["result_count"], "21");
            donations.donate(intent.clone());
        }
        assert_eq!(handler.handled.len(), 21);
        assert_eq!(donations.donation_count(&intent), 21);

        // 4. WidgetKit plans 21 timeline entries; the reload
        // lands at the last entry, and the small family fits
        // its values to budget.
        let mut plan = TimelinePlan4::new(TimelinePolicy::AtEnd);
        for i in 0..21u64 {
            plan.add_entry(1000 + i * 60, &format!("value {i}"));
        }
        assert_eq!(plan.entry_count(), 21);
        assert_eq!(plan.entry_at(1000 + 20 * 60).unwrap().value, "value 20");
        assert_eq!(plan.next_reload(1000), Some(1000 + 20 * 60));
        assert!(plan.should_reload(1000, 1000 + 20 * 60));
        assert!(FamilyLayout4::fits(WidgetFamily::Medium, "value 20"));

        assert_eq!(clusters[0].count + session.page_count(), 42);
        assert_eq!(handler.handled.len() + plan.entry_count(), 42);
    }

    #[test]
    fn spotlight_storekit_scenes_syscalls_returns_42() {
        use app_environment::round3::{
            archive_sessions, decode_restoration_archive, encode_restoration_archive,
            restore_sessions,
        };
        use app_environment::scenes::{SceneManager, SceneRole};
        use darwin_kernel::files::GuestFdTable;
        use darwin_kernel::round4::{
            BatchArgs, ProcessFileBatch, SYS_FDATASYNC, SYS_GETENTROPY, SYS_GETRLIMIT,
            SYS_GETSID, SYS_ISSETUGID, SYS_LISTXATTR, SYS_MLOCK, SYS_MUNLOCK, SYS_PATHCONF,
            SYS_POSIX_SPAWN, SYS_PREADV, SYS_PWRITE, SYS_PWRITEV, SYS_STATFS, SYS_SYNC,
            SYS_WAITID,
        };
        use spotlight_icloud::round4::ranked_search;
        use spotlight_icloud::{CSSearchableIndex, CSSearchableItem};
        use std::collections::HashMap;
        use storekit::{MockCatalog, RestoreSession, SKPayment, SKPaymentQueue, SKProduct};

        // 1. Spotlight indexes 21 items; ranked search finds
        // all 21 and pages through them.
        let mut index = CSSearchableIndex::new();
        let items: Vec<CSSearchableItem> = (0..21)
            .map(|i| {
                CSSearchableItem::new(
                    &format!("doc-{i:02}"),
                    &format!("Runtime note {i}"),
                    "shared runtime body",
                )
            })
            .collect();
        index.index_items(items);
        let page = ranked_search(&index, "runtime", 0, 10).unwrap();
        assert_eq!(page.total, 21);
        assert_eq!(page.hits.len(), 10);
        let last = ranked_search(&index, "runtime", 20, 10).unwrap();
        assert_eq!(last.hits.len(), 1);
        assert!(!last.has_next());

        // 2. StoreKit restores 21 transactions: buy 21
        // products, finish them, restore, finish the restores.
        let mut catalog = MockCatalog::new();
        for i in 0..21 {
            catalog.add(SKProduct::new(
                &format!("product-{i}"),
                "Product",
                "desc",
                0.99,
                "en_US",
            ));
        }
        let mut queue = SKPaymentQueue::new(true);
        for i in 0..21 {
            let tx = queue
                .add_payment(SKPayment::new(&format!("product-{i}")), &catalog)
                .unwrap();
            queue.finish_transaction(tx).unwrap();
        }
        let mut restore = RestoreSession::new();
        assert_eq!(restore.begin(&mut queue, None).unwrap(), 21);
        assert_eq!(restore.finish_all(&mut queue).unwrap(), 21);

        // 3. App environment archives and restores 21 scene
        // sessions through the versioned archive format.
        let mut manager = SceneManager::new();
        let mut info = HashMap::new();
        for i in 0..21 {
            let id = manager.create_session(SceneRole::WindowApplication, "Default");
            manager
                .set_restoration_identifier(&id, &format!("scene-{i:02}"))
                .unwrap();
            info.insert(id, vec![("index".to_string(), i.to_string())]);
        }
        let archived = archive_sessions(&manager, &info);
        assert_eq!(archived.len(), 21);
        let encoded = encode_restoration_archive(&archived);
        let decoded = decode_restoration_archive(&encoded).unwrap();
        assert_eq!(decoded.len(), 21);
        let mut fresh = SceneManager::new();
        let restored = restore_sessions(&mut fresh, &decoded);
        assert_eq!(restored.len(), 21);
        assert_eq!(fresh.sessions.len(), 21);

        // 4. Darwin dispatches 21 batch syscalls by number.
        let mut table = GuestFdTable::new();
        table.add_file("/data.txt", b"0123456789");
        let fd = table.open("/data.txt", darwin_kernel::files::O_RDWR).unwrap();
        let mut batch = ProcessFileBatch::new();
        batch.set_host_storage_dir(Some(crate::lifeline::guest_data_dir()));
        let fd_args = BatchArgs {
            fd,
            ..BatchArgs::default()
        };
        let mut dispatched = 0usize;
        for number in [
            SYS_SYNC,
            SYS_GETSID,
            SYS_ISSETUGID,
            SYS_STATFS,
            SYS_GETRLIMIT,
        ] {
            batch
                .dispatch(&mut table, number, &BatchArgs::default())
                .unwrap();
            dispatched += 1;
        }
        for number in [SYS_FDATASYNC, SYS_PATHCONF] {
            batch.dispatch(&mut table, number, &fd_args).unwrap();
            dispatched += 1;
        }
        let pwrite = BatchArgs {
            fd,
            bytes: b"AB".to_vec(),
            offset: 3,
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_PWRITE, &pwrite).unwrap();
        dispatched += 1;
        let pwritev = BatchArgs {
            fd,
            chunks: vec![b"x".to_vec()],
            offset: 0,
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_PWRITEV, &pwritev).unwrap();
        dispatched += 1;
        let preadv = BatchArgs {
            fd,
            lens: vec![2],
            offset: 1,
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_PREADV, &preadv).unwrap();
        dispatched += 1;
        let lock = BatchArgs {
            value: 4096,
            value2: 4096,
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_MLOCK, &lock).unwrap();
        batch.dispatch(&mut table, SYS_MUNLOCK, &lock).unwrap();
        dispatched += 2;
        let spawn = BatchArgs {
            path: "/bin/tool".to_string(),
            ..BatchArgs::default()
        };
        let pid = batch.dispatch(&mut table, SYS_POSIX_SPAWN, &spawn).unwrap();
        dispatched += 1;
        let wait = BatchArgs {
            value: pid as u64,
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_WAITID, &wait).unwrap();
        dispatched += 1;
        let entropy = BatchArgs {
            value: 16,
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_GETENTROPY, &entropy).unwrap();
        dispatched += 1;
        let list = BatchArgs {
            path: "/data.txt".to_string(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_LISTXATTR, &list).unwrap();
        dispatched += 1;
        for _ in 0..5 {
            batch
                .dispatch(&mut table, SYS_SYNC, &BatchArgs::default())
                .unwrap();
            dispatched += 1;
        }
        assert_eq!(dispatched, 21);
        assert_eq!(batch.call_log.len(), 21);

        assert_eq!(page.total + restore.restored_product_ids().len(), 42);
        assert_eq!(restored.len() + dispatched, 42);
    }

    /// Milestone 74: Mach-O round 3, IPA round 4, SwiftUI
    /// round 12, and Swift runtime round 8 exercised
    /// together, 21 + 21 + 21 + 21 over 2.
    #[test]
    fn macho_ipa_swiftui_swift_returns_42() {
        // Mach-O: 21 function-start entries from a delta
        // stream of 21 sixteen-byte deltas.
        let payload = vec![0x10u8; 21];
        let starts = macho_parser::decode_function_starts(&payload).unwrap();
        assert_eq!(starts.len(), 21);
        assert_eq!(starts[20], 21 * 16);
        assert_eq!(
            macho_parser::function_containing(&starts, 21 * 16 + 5),
            Some(21 * 16)
        );

        // IPA: 21 URL schemes across three URL types.
        let mut schemes_xml = String::new();
        for group in 0..3 {
            schemes_xml.push_str("<dict><key>CFBundleURLSchemes</key><array>");
            for i in 0..7 {
                schemes_xml.push_str(&format!("<string>scheme{}{}</string>", group, i));
            }
            schemes_xml.push_str("</array></dict>");
        }
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <plist version=\"1.0\"><dict>\
             <key>CFBundleURLTypes</key><array>{schemes_xml}</array>\
             </dict></plist>"
        );
        let dict = app_environment::plist::parse_plist_dict(&plist).unwrap();
        let types = ipa_loader::url_types(&dict);
        assert_eq!(types.len(), 3);
        let scheme_count: usize = types.iter().map(|t| t.schemes.len()).sum();
        assert_eq!(scheme_count, 21);
        assert!(ipa_loader::url_type_for_scheme(&types, "SCHEME11").is_some());

        // SwiftUI: 21 typed navigation pushes.
        let mut stack = swiftui::round3::NavigationStack4::new("Home");
        stack.register_destination("Detail", "DetailView");
        for id in 0..21u64 {
            assert!(stack.push(swiftui::round3::NavDestination4::Detail { id }));
        }
        assert_eq!(stack.depth(), 21);
        assert_eq!(stack.current_title(), "Detail 20");

        // Swift runtime: 21 even values out of 42 through
        // compactMap.
        let evens = swift_runtime::async_seq::stream_of((0..42).collect::<Vec<i32>>())
            .compact_map(|v| if v % 2 == 0 { Some(v) } else { None })
            .count();
        assert_eq!(evens, 21);

        assert_eq!((starts.len() + scheme_count + stack.depth() + evens) / 2, 42);
    }

    /// Build a flat export trie (root plus one leaf per entry)
    /// with full terminal kinds: defined, reexport, and
    /// stub-and-resolver. Entries are
    /// (name, flags, address-or-ordinal, reexport name,
    /// stub/resolver pair).
    fn m75_trie(
        entries: &[(&str, u64, u64, Option<&str>, Option<(u64, u64)>)],
    ) -> Vec<u8> {
        fn uleb(mut value: u64, out: &mut Vec<u8>) {
            loop {
                let mut byte = (value & 0x7f) as u8;
                value >>= 7;
                if value != 0 {
                    byte |= 0x80;
                }
                out.push(byte);
                if value == 0 {
                    break;
                }
            }
        }
        fn uleb_len(mut value: u64) -> usize {
            let mut len = 1;
            while value >= 0x80 {
                value >>= 7;
                len += 1;
            }
            len
        }
        fn terminal_of(
            flags: u64,
            address: u64,
            reexport: Option<&str>,
            stub: Option<(u64, u64)>,
        ) -> Vec<u8> {
            let mut terminal = Vec::new();
            uleb(flags, &mut terminal);
            uleb(address, &mut terminal);
            if let Some(name) = reexport {
                terminal.extend_from_slice(name.as_bytes());
                terminal.push(0);
            }
            if let Some((stub_addr, resolver)) = stub {
                uleb(stub_addr, &mut terminal);
                uleb(resolver, &mut terminal);
            }
            terminal
        }
        // Layout: root (terminal size 0, child count, label +
        // ULEB offset per entry), then one leaf node per entry.
        // Offset ULEB lengths feed the root size, so iterate to
        // a fixed point.
        let terminals: Vec<Vec<u8>> = entries
            .iter()
            .map(|(_, flags, address, reexport, stub)| {
                terminal_of(*flags, *address, *reexport, *stub)
            })
            .collect();
        let mut offsets = vec![0usize; entries.len()];
        loop {
            let root_len = 2 + entries
                .iter()
                .zip(offsets.iter())
                .map(|((name, ..), offset)| name.len() + 1 + uleb_len(*offset as u64))
                .sum::<usize>();
            let mut cursor = root_len;
            let mut next = Vec::with_capacity(entries.len());
            for terminal in &terminals {
                next.push(cursor);
                cursor += uleb_len(terminal.len() as u64) + terminal.len() + 1;
            }
            if next == offsets {
                break;
            }
            offsets = next;
        }
        let mut trie = vec![0u8, entries.len() as u8];
        for ((name, ..), offset) in entries.iter().zip(offsets.iter()) {
            trie.extend_from_slice(name.as_bytes());
            trie.push(0);
            uleb(*offset as u64, &mut trie);
        }
        for (terminal, offset) in terminals.iter().zip(offsets.iter()) {
            assert_eq!(trie.len(), *offset);
            uleb(terminal.len() as u64, &mut trie);
            trie.extend_from_slice(terminal);
            trie.push(0);
        }
        trie
    }

    #[test]
    fn exports_shipped_network_webkit_returns_42() {
        // Export terminals: 21 classified by kind against a
        // trie built with the real dyld flag values.
        let mut entries: Vec<(&str, u64, u64, Option<&str>, Option<(u64, u64)>)> = Vec::new();
        let names: Vec<String> = (0..7)
            .flat_map(|i| {
                [
                    format!("_def{i}"),
                    format!("_re{i}"),
                    format!("_stub{i}"),
                ]
            })
            .collect();
        for i in 0..7 {
            entries.push((&names[i * 3], 0x00, 0x1000 + i as u64 * 0x10, None, None));
            entries.push((
                &names[i * 3 + 1],
                0x08,
                1,
                Some(Box::leak(format!("_real{i}").into_boxed_str()) as &str),
                None,
            ));
            entries.push((
                &names[i * 3 + 2],
                0x10,
                0,
                None,
                Some((0x2000 + i as u64 * 0x10, 0x3000 + i as u64 * 0x10)),
            ));
        }
        let trie = m75_trie(&entries);
        let walked = dyld_compat::walk_exports(&trie).expect("walk trie");
        assert_eq!(walked.len(), 21);
        let defined = walked
            .iter()
            .filter(|e| !e.is_reexport() && !e.is_stub_and_resolver())
            .count();
        let reexports = walked.iter().filter(|e| e.is_reexport()).count();
        let stubs = walked.iter().filter(|e| e.is_stub_and_resolver()).count();
        assert_eq!((defined, reexports, stubs), (7, 7, 7));
        let stub3 = dyld_compat::lookup_export(&trie, "_stub3")
            .expect("lookup")
            .expect("present");
        assert_eq!(stub3.stub_and_resolver, Some((0x2030, 0x3030)));
        let terminals = walked.len();
        assert_eq!(terminals, 21);

        // Shipped-framework symbols: 21 bound through the export
        // graph (7 leaf definitions reached through reexports,
        // 7 mid definitions, 7 top definitions).
        fn m75_image(
            install_name: &str,
            deps: &[&str],
            trie: &[u8],
            slide: u64,
        ) -> macho_loader::ImageExports {
            let image = macho_parser::MachOImage {
                architecture: macho_parser::Architecture::Arm64,
                file_type: macho_parser::FileType::Dylib,
                flags: 0,
                segments: Vec::new(),
                dependencies: deps
                    .iter()
                    .map(|name| macho_parser::Dependency {
                        name: name.to_string(),
                        weak: false,
                        timestamp: 0,
                        current_version: 0,
                        compatibility_version: 0,
                    })
                    .collect(),
                install_name: Some(install_name.to_string()),
                rpaths: Vec::new(),
                exports_trie: Some(macho_parser::Region {
                    offset: 0,
                    size: trie.len() as u32,
                }),
                chained_fixups: None,
                dyld_info: None,
                symtab: None,
                entry_offset: None,
                uuid: None,
                build_platform: None,
                encryption_info: None,
                load_command_kinds: Vec::new(),
            };
            macho_loader::ImageExports::from_image(trie, &image, slide).expect("image exports")
        }
        let leaf_entries: Vec<(&str, u64, u64, Option<&str>, Option<(u64, u64)>)> = (0..7)
            .map(|i| {
                (
                    Box::leak(format!("_leaf{i}").into_boxed_str()) as &str,
                    0x00,
                    0x4000 + i as u64 * 0x10,
                    None,
                    None,
                )
            })
            .collect();
        let leaf_trie = m75_trie(&leaf_entries);
        let mut mid_entries: Vec<(&str, u64, u64, Option<&str>, Option<(u64, u64)>)> = (0..7)
            .map(|i| {
                (
                    Box::leak(format!("_mid{i}").into_boxed_str()) as &str,
                    0x00,
                    0x5000 + i as u64 * 0x10,
                    None,
                    None,
                )
            })
            .collect();
        for i in 0..7 {
            mid_entries.push((
                Box::leak(format!("_mid_leaf{i}").into_boxed_str()) as &str,
                0x08,
                1,
                Some(Box::leak(format!("_leaf{i}").into_boxed_str()) as &str),
                None,
            ));
        }
        let mid_trie = m75_trie(&mid_entries);
        let top_entries: Vec<(&str, u64, u64, Option<&str>, Option<(u64, u64)>)> = (0..7)
            .map(|i| {
                (
                    Box::leak(format!("_top{i}").into_boxed_str()) as &str,
                    0x00,
                    0x6000 + i as u64 * 0x10,
                    None,
                    None,
                )
            })
            .collect();
        let top_trie = m75_trie(&top_entries);
        let mut graph = macho_loader::ExportGraph::new();
        graph.add_image(
            "@rpath/libLeaf.dylib",
            m75_image("@rpath/libLeaf.dylib", &[], &leaf_trie, 0x3_0000_0000),
        );
        graph.add_image(
            "@rpath/libMid.dylib",
            m75_image(
                "@rpath/libMid.dylib",
                &["@rpath/libLeaf.dylib"],
                &mid_trie,
                0x3_1000_0000,
            ),
        );
        graph.add_image(
            "@rpath/libTop.dylib",
            m75_image("@rpath/libTop.dylib", &[], &top_trie, 0x3_2000_0000),
        );
        let mut bound = 0usize;
        for i in 0..7 {
            // Leaf definitions reached by following mid's reexports.
            match graph.resolve_in("@rpath/libMid.dylib", &format!("_mid_leaf{i}")) {
                macho_loader::GraphResolution::Defined { address, .. } => {
                    assert_eq!(address, 0x3_0000_0000 + 0x4000 + i as u64 * 0x10);
                    bound += 1;
                }
                other => panic!("reexport _mid_leaf{i} resolved: {other:?}"),
            }
            match graph.resolve_in("@rpath/libMid.dylib", &format!("_mid{i}")) {
                macho_loader::GraphResolution::Defined { address, .. } => {
                    assert_eq!(address, 0x3_1000_0000 + 0x5000 + i as u64 * 0x10);
                    bound += 1;
                }
                other => panic!("_mid{i} resolved: {other:?}"),
            }
            match graph.resolve_flat(&format!("_top{i}")) {
                macho_loader::GraphResolution::Defined { address, .. } => {
                    assert_eq!(address, 0x3_2000_0000 + 0x6000 + i as u64 * 0x10);
                    bound += 1;
                }
                other => panic!("_top{i} resolved: {other:?}"),
            }
        }
        assert_eq!(bound, 21);

        // Network events: 21 delegate events in valid order.
        let transport = networking::MockTransport::new().with_response(
            networking::HttpMethod::Get,
            "http://example.com:80/blob",
            networking::UrlResponse {
                status: 200,
                headers: Vec::new(),
                body: vec![b'x'; 180],
            },
        );
        let session = networking::UrlSession::new(std::sync::Arc::new(transport));
        let request = networking::UrlRequest::get("http://example.com/blob").unwrap();
        let events = networking::round4::run_delegate_task4(&session, &request, 3, 10);
        assert_eq!(events.len(), 21);
        networking::round4::validate_delegate_events4(&events).expect("events ordered");
        let network_events = events.len();

        // WebKit navigations: 21 finished navigations through
        // the round-4 navigation machine.
        let mut mock = networking::MockTransport::new();
        for i in 0..21 {
            mock = mock.with_response(
                networking::HttpMethod::Get,
                &format!("http://example.com:80/p{i}"),
                networking::UrlResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: format!(
                        "<html><head><title>P{i}</title></head><body>page {i}</body></html>"
                    )
                    .into_bytes(),
                },
            );
        }
        let session = networking::UrlSession::new(std::sync::Arc::new(mock));
        let mut machine =
            webkit::NavigationMachine4::new(webkit::WKWebViewConfiguration::default());
        for i in 0..21 {
            let request =
                networking::UrlRequest::get(&format!("http://example.com/p{i}")).unwrap();
            machine.navigate(&session, request).expect("navigate");
        }
        let finished = machine
            .events()
            .iter()
            .filter(|e| matches!(e, webkit::NavEvent4::Finished(_)))
            .count();
        assert_eq!(finished, 21);
        assert_eq!(machine.view().title(), "P20");
        let navigations = finished;

        assert_eq!((terminals + bound + network_events + navigations) / 2, 42);
    }

    #[test]
    fn combine_coredata_diagnostics_memory_returns_42() {
        // Combine emissions: 21 values released by the demand
        // gate against exactly 21 units of demand.
        let subject = combine::PassthroughSubject::<i32>::new();
        let gate = combine::round4::DemandGate4::new(subject.erase_to_any_publisher());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_sink = seen.clone();
        let _c = gate.sink(move |v| seen_sink.lock().unwrap().push(v));
        for v in 0..21 {
            subject.send(v);
        }
        assert_eq!(gate.delivered_count(), 0);
        assert_eq!(gate.request(combine::round4::Demand4::max(21)), 21);
        let emissions = seen.lock().unwrap().len();
        assert_eq!(emissions, 21);
        assert_eq!(gate.outstanding_demand(), combine::round4::Demand4::None);

        // CoreData changes: 7 deletes + 7 updates + 7 inserts
        // between two fetched snapshots.
        let model = persistence::ManagedObjectModel {
            entities: vec![persistence::Entity {
                name: "Note".to_string(),
                attributes: vec![
                    persistence::Attribute {
                        name: "title".to_string(),
                        ty: persistence::AttributeType::String,
                        optional: false,
                    },
                    persistence::Attribute {
                        name: "answer".to_string(),
                        ty: persistence::AttributeType::Integer,
                        optional: false,
                    },
                ],
                relationships: vec![],
            }],
        };
        let mut ctx = persistence::ManagedObjectContext::new(model);
        let note = |title: &str, answer: i64| {
            std::collections::HashMap::from([
                (
                    "title".to_string(),
                    persistence::Value::String(title.to_string()),
                ),
                (
                    "answer".to_string(),
                    persistence::Value::Integer(answer),
                ),
            ])
        };
        let mut ids = Vec::new();
        for i in 0..21 {
            ids.push(ctx.insert("Note", note(&format!("n{i}"), i)).unwrap());
        }
        let request = persistence::FetchRequest {
            entity: "Note".to_string(),
            predicate: None,
            filter: None,
            limit: None,
        };
        let old_sections = vec![persistence::FetchedResultsSection {
            name: String::new(),
            object_ids: ids.clone(),
        }];
        let old_values = persistence::round4::values_by_id4(&ctx, &request).unwrap();
        for id in &ids[..7] {
            ctx.delete("Note", *id).unwrap();
        }
        for (n, id) in ids[7..14].iter().enumerate() {
            ctx.update(
                "Note",
                *id,
                std::collections::HashMap::from([(
                    "answer".to_string(),
                    persistence::Value::Integer(100 + n as i64),
                )]),
            )
            .unwrap();
        }
        let mut new_ids: Vec<u64> = ids[7..].to_vec();
        for i in 0..7 {
            new_ids.push(ctx.insert("Note", note(&format!("x{i}"), 200 + i)).unwrap());
        }
        let new_sections = vec![persistence::FetchedResultsSection {
            name: String::new(),
            object_ids: new_ids,
        }];
        let new_values = persistence::round4::values_by_id4(&ctx, &request).unwrap();
        let diff = persistence::round4::diff_fetched4(
            &old_sections,
            &new_sections,
            &old_values,
            &new_values,
        );
        assert_eq!(diff.deletes(), 7);
        assert_eq!(diff.updates(), 7);
        assert_eq!(diff.inserts(), 7);
        assert_eq!(diff.moves(), 0);
        assert!(persistence::round4::diff_reconciles4(
            &old_sections,
            &new_sections,
            &diff
        ));
        let coredata_changes = diff.total_object_changes();
        assert_eq!(coredata_changes, 21);

        // Diagnostics events: 21 hang intervals detected over
        // the signpost stream.
        let mut log = diagnostics::SignpostLog::new();
        for i in 0..21u64 {
            log.begin(diagnostics::SignpostId(i), "runloop", i * 1000)
                .unwrap();
            log.end(diagnostics::SignpostId(i), i * 1000 + 900).unwrap();
        }
        let hangs = diagnostics::round3::detect_hangs3(log.completed_intervals(), 250);
        assert_eq!(hangs.len(), 21);
        assert!(hangs
            .iter()
            .all(|h| h.kind == diagnostics::round3::HangKind3::LongInterval));
        let diagnostics_events = hangs.len();

        // Memory mappings: 21 adjacent mappings coalesced
        // into one.
        let mut memory = guest_memory::GuestMemory::new();
        let base = 0x7000_0000u64;
        for i in 0..21u64 {
            memory
                .map(
                    base + i * guest_memory::PAGE_SIZE,
                    guest_memory::PAGE_SIZE,
                    guest_memory::PROT_READ | guest_memory::PROT_WRITE,
                    "heap",
                )
                .unwrap();
        }
        assert_eq!(memory.mappings().len(), 21);
        let report = guest_memory::round3::coalesce_mappings3(&mut memory);
        assert_eq!(report.before, 21);
        assert_eq!(report.merges, 20);
        assert_eq!(report.after, 1);
        let memory_mappings = report.before;

        assert_eq!(
            (emissions + coredata_changes + diagnostics_events + memory_mappings) / 2,
            42
        );
    }

    #[test]
    fn gradient_animation_metal_av_returns_42() {
        use coreanimation::round4::{FillMode4, TimedGroup4, TimedMember4};
        use coregraphics::round5::{EasedGradient5, GradientEasing};
        use coregraphics::CGColor;

        // Gradient pixels: 21 samples from an eased gradient,
        // endpoints exact.
        let gradient = EasedGradient5::new(
            vec![
                (0.0, CGColor::new(1.0, 0.0, 0.0, 1.0)),
                (1.0, CGColor::new(0.0, 0.0, 1.0, 1.0)),
            ],
            vec![GradientEasing::EaseInOut],
        )
        .unwrap();
        let strip = gradient.render_strip5(21).unwrap();
        assert_eq!(strip.len(), 21);
        assert_eq!(strip[0].to_rgba_u8(), [255, 0, 0, 255]);
        assert_eq!(strip[20].to_rgba_u8(), [0, 0, 255, 255]);
        assert_eq!(strip[10].to_rgba_u8(), [128, 0, 128, 255]);
        let gradient_pixels = strip.len();

        // Animation samples: 21 samples of a timed group whose
        // opacity member runs 0..1 over 2s after a 0.5s offset.
        let mut group = TimedGroup4::new();
        group.add(
            TimedMember4::basic(
                coreanimation::CABasicAnimation::new("opacity", 0.0, 1.0, 2.0).unwrap(),
                0.5,
                1.0,
                false,
                FillMode4::Both,
            )
            .unwrap(),
        );
        let mut animation_samples = 0usize;
        for i in 0..21 {
            let t = i as f64 * 0.125;
            let sampled = group.sample4(t);
            assert_eq!(sampled.len(), 1);
            animation_samples += 1;
        }
        assert_eq!(group.sample4(0.0)[0].1, 0.0);
        assert_eq!(group.sample4(1.5)[0].1, 0.5);
        assert_eq!(group.sample4(2.5)[0].1, 1.0);

        // Metal texels: 21 texels read through a BGRA swizzle
        // of a 21x1 gradient texture.
        let mut pixels = Vec::new();
        for i in 0..21u8 {
            pixels.extend_from_slice(&[i * 12, 0, 255 - i * 12, 255]);
        }
        let texture = metal_compat::round4::Texture2D::new(21, 1, pixels).unwrap();
        let view = metal_compat::round5::SwizzledView5::new(
            texture,
            [
                metal_compat::round5::SwizzleChannel5::Blue,
                metal_compat::round5::SwizzleChannel5::Green,
                metal_compat::round5::SwizzleChannel5::Red,
                metal_compat::round5::SwizzleChannel5::Alpha,
            ],
        );
        let mut metal_texels = 0usize;
        for x in 0..21u32 {
            let texel = view.texel(x, 0).unwrap();
            assert_eq!(texel[0], 255 - (x as u8) * 12);
            assert_eq!(texel[2], (x as u8) * 12);
            metal_texels += 1;
        }

        // AV samples: 21 frames read from a 30 fps track over
        // [0, 0.7), converted to gray.
        let track = avfoundation::video::AVVideoTrack::new(1, 30.0, 4, 2, 300);
        let read = avfoundation::round4::read_range4(
            &track,
            0.0,
            0.7,
            avfoundation::round4::PixelFormat4::Gray8,
        )
        .unwrap();
        assert_eq!(read.len(), 21);
        assert_eq!(read[0].0, 0);
        assert_eq!(read[20].0, 20);
        let av_samples = read.len();

        assert_eq!(
            (gradient_pixels + animation_samples + metal_texels + av_samples) / 2,
            42
        );
    }

    #[test]
    fn ipc_swizzle_deadline_reexport_returns_42() {
        use darwin_kernel::files::GuestFdTable;
        use darwin_kernel::round5::{IpcArgs5, IpcBatch5, IPC_CREAT, SETVAL};

        // 21 syscalls dispatched through the IPC batch.
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        let args = |f: &dyn Fn(&mut IpcArgs5)| {
            let mut a = IpcArgs5::default();
            f(&mut a);
            a
        };
        let sem = batch
            .dispatch(&mut table, 255, &args(&|a| {
                a.key = 5;
                a.value = 1;
                a.flags = IPC_CREAT;
            }))
            .unwrap();
        batch
            .dispatch(&mut table, 254, &args(&|a| {
                a.id = sem;
                a.cmd = SETVAL;
                a.value2 = 2;
            }))
            .unwrap();
        batch
            .dispatch(&mut table, 256, &args(&|a| {
                a.id = sem;
                a.semops = vec![(0, -1, 0)];
            }))
            .unwrap();
        assert_eq!(
            batch
                .dispatch(&mut table, 254, &args(&|a| {
                    a.id = sem;
                    a.cmd = darwin_kernel::round5::GETVAL;
                }))
                .unwrap(),
            1
        );
        let queue = batch
            .dispatch(&mut table, 259, &args(&|a| {
                a.key = 6;
                a.flags = IPC_CREAT;
            }))
            .unwrap();
        for payload in [b"one".as_slice(), b"two"] {
            batch
                .dispatch(&mut table, 260, &args(&|a| {
                    a.id = queue;
                    a.mtype = 1;
                    a.bytes = payload.to_vec();
                }))
                .unwrap();
        }
        assert_eq!(
            batch
                .dispatch(&mut table, 261, &args(&|a| {
                    a.id = queue;
                    a.len = 16;
                }))
                .unwrap(),
            3
        );
        let shm = batch
            .dispatch(&mut table, 265, &args(&|a| {
                a.key = 7;
                a.len = 32;
                a.flags = IPC_CREAT;
            }))
            .unwrap();
        let addr = batch
            .dispatch(&mut table, 262, &args(&|a| a.id = shm))
            .unwrap() as u64;
        batch.shm_write(addr, 0, b"ipc").unwrap();
        assert_eq!(batch.shm_read(addr, 0, 3).unwrap(), b"ipc");
        batch
            .dispatch(&mut table, 264, &args(&|a| a.value = addr))
            .unwrap();
        let sem_handle = batch
            .dispatch(&mut table, 268, &args(&|a| {
                a.name = "/m78".into();
                a.flags = IPC_CREAT;
                a.value = 1;
            }))
            .unwrap() as u64;
        batch
            .dispatch(&mut table, 271, &args(&|a| a.value = sem_handle))
            .unwrap();
        batch
            .dispatch(&mut table, 273, &args(&|a| a.value = sem_handle))
            .unwrap();
        batch
            .dispatch(&mut table, 272, &args(&|a| a.value = sem_handle))
            .unwrap();
        batch
            .dispatch(&mut table, 269, &args(&|a| a.value = sem_handle))
            .unwrap();
        batch
            .dispatch(&mut table, 266, &args(&|a| {
                a.name = "/m78shm".into();
                a.flags = IPC_CREAT;
            }))
            .unwrap();
        batch
            .dispatch(&mut table, 267, &args(&|a| a.name = "/m78shm".into()))
            .unwrap();
        batch.dispatch(&mut table, 353, &IpcArgs5::default()).unwrap();
        batch
            .dispatch(&mut table, 354, &args(&|a| a.value = 501))
            .unwrap();
        batch
            .dispatch(&mut table, 324, &args(&|a| a.cmd = 1))
            .unwrap();
        let syscalls = batch.call_log.len();
        assert_eq!(syscalls, 21);

        // 21 objc audit findings: ten exchanged pairs across
        // two classes, plus one selector swapped into a
        // second pair, which the audit reports as drift.
        use objc_runtime::round4::{SwizzleFinding4, SwizzleLedger4};
        use objc_runtime::{ObjCMethod, ObjCRuntime};
        let method = |name: &str, imp: u64| ObjCMethod {
            name: name.to_string(),
            types: "v@:".to_string(),
            imp,
            sel_ptr: 0,
        };
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Alpha", None);
        runtime.register_class("Beta", None);
        for i in 0..10 {
            runtime
                .add_method("Alpha", method(&format!("a{i}"), 0x1000 + i))
                .unwrap();
        }
        for i in 0..11 {
            runtime
                .add_method("Beta", method(&format!("b{i}"), 0x2000 + i))
                .unwrap();
        }
        let mut ledger = SwizzleLedger4::new();
        for i in (0..10).step_by(2) {
            ledger
                .exchange(&mut runtime, "Alpha", &format!("a{i}"), &format!("a{}", i + 1))
                .unwrap();
            ledger
                .exchange(&mut runtime, "Beta", &format!("b{i}"), &format!("b{}", i + 1))
                .unwrap();
        }
        ledger.exchange(&mut runtime, "Beta", "b10", "b0").unwrap();
        let findings = ledger.audit(&runtime);
        assert_eq!(findings.len(), 21);
        assert_eq!(
            findings
                .iter()
                .filter(|f| matches!(f, SwizzleFinding4::Exchanged { .. }))
                .count(),
            20
        );
        assert_eq!(
            findings
                .iter()
                .filter(|f| matches!(f, SwizzleFinding4::Drifted { .. }))
                .count(),
            1
        );
        let objc_audits = findings.len();

        // 21 swift tasks: a root and twenty children, all
        // completing under their deadlines.
        use swift_runtime::round5::DeadlineTree5;
        let mut tree = DeadlineTree5::new();
        let root = tree.spawn_root(|_| Ok(1), Some(100.0));
        let mut children = Vec::new();
        for i in 0..20u64 {
            children.push(
                tree.spawn_child(root, move |_| Ok(i + 2), Some(50.0))
                    .unwrap(),
            );
        }
        assert_eq!(tree.node_count(), 21);
        assert!(tree.advance_clock(10.0).is_empty());
        let mut swift_tasks = 0usize;
        assert_eq!(tree.wait(root).unwrap(), 1);
        swift_tasks += 1;
        for (i, child) in children.iter().enumerate() {
            assert_eq!(tree.wait(*child).unwrap(), i as u64 + 2);
            swift_tasks += 1;
        }
        assert_eq!(swift_tasks, 21);

        // 21 dyld resolutions through reexport ordinals.
        use dyld_compat::round4::{ImageExports4, OrdinalResolver4, ReexportTrieBuilder4};
        let mut lib = ReexportTrieBuilder4::new();
        let mut main = ReexportTrieBuilder4::new();
        for i in 0..21u64 {
            lib.add(&format!("_s{i}"), 0, 100 + i);
            main.add_reexport(&format!("_s{i}"), 1, "");
        }
        let resolver = OrdinalResolver4::new(vec![
            ImageExports4 {
                name: "main".into(),
                trie: main.build(),
            },
            ImageExports4 {
                name: "lib".into(),
                trie: lib.build(),
            },
        ]);
        let mut dyld_resolutions = 0usize;
        for i in 0..21u64 {
            let resolved = resolver.resolve(0, &format!("_s{i}")).unwrap();
            assert_eq!(resolved.image, 1);
            assert_eq!(resolved.address, 100 + i);
            assert_eq!(resolved.hops.len(), 1);
            dyld_resolutions += 1;
        }
        assert_eq!(dyld_resolutions, 21);

        assert_eq!(
            (syscalls + objc_audits + swift_tasks + dyld_resolutions) / 2,
            42
        );
    }

    #[test]
    fn binds_gates_diffs_views_return_42() {
        // 21 chained-fixup binds resolved two-level through
        // the export graph.
        use macho_loader::round3::{ExportGraph, ImageExports};
        use macho_loader::round4::{plan_chain4, ChainedImport4};
        use macho_parser::round2::{ChainFixup, ChainFixupKind};
        use macho_parser::{Architecture, FileType, MachOImage, Region};

        fn uleb_len(mut v: u64) -> usize {
            let mut len = 1;
            while v >= 0x80 {
                v >>= 7;
                len += 1;
            }
            len
        }
        fn push_uleb(buf: &mut Vec<u8>, mut v: u64) {
            loop {
                let mut b = (v & 0x7f) as u8;
                v >>= 7;
                if v != 0 {
                    b |= 0x80;
                }
                buf.push(b);
                if v == 0 {
                    return;
                }
            }
        }
        // One leaf per (name, flags, address); root offsets
        // are recomputed until their uleb widths settle.
        fn simple_trie(entries: &[(&str, u64, u64)]) -> Vec<u8> {
            let mut nodes: Vec<Vec<u8>> = Vec::new();
            for (_, flags, address) in entries {
                let mut term = Vec::new();
                push_uleb(&mut term, *flags);
                push_uleb(&mut term, *address);
                let mut node = Vec::new();
                push_uleb(&mut node, term.len() as u64);
                node.extend_from_slice(&term);
                node.push(0);
                nodes.push(node);
            }
            let mut root_len = 2 + entries.iter().map(|(n, _, _)| n.len() + 2).sum::<usize>();
            let offsets = loop {
                let mut cursor = root_len;
                let mut offsets = Vec::new();
                for node in &nodes {
                    offsets.push(cursor);
                    cursor += node.len();
                }
                let settled = 2
                    + entries
                        .iter()
                        .zip(&offsets)
                        .map(|((n, _, _), o)| n.len() + 1 + uleb_len(*o as u64))
                        .sum::<usize>();
                if settled == root_len {
                    break offsets;
                }
                root_len = settled;
            };
            let mut root = Vec::new();
            root.push(0);
            root.push(entries.len() as u8);
            for ((name, _, _), offset) in entries.iter().zip(&offsets) {
                root.extend_from_slice(name.as_bytes());
                root.push(0);
                push_uleb(&mut root, *offset as u64);
            }
            let mut trie = root;
            for node in nodes {
                trie.extend_from_slice(&node);
            }
            trie
        }

        let names: Vec<String> = (0..21).map(|i| format!("_s{i}")).collect();
        let entries: Vec<(&str, u64, u64)> = names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), 0, 0x100 + i as u64 * 0x10))
            .collect();
        let trie = simple_trie(&entries);
        let image = MachOImage {
            architecture: Architecture::Arm64e,
            file_type: FileType::Dylib,
            flags: 0,
            segments: Vec::new(),
            dependencies: Vec::new(),
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: Some(Region {
                offset: 0,
                size: trie.len() as u32,
            }),
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        };
        let mut graph = ExportGraph::new();
        graph.add_image(
            "libM79.dylib",
            ImageExports::from_image(&trie, &image, 0x1000_0000).unwrap(),
        );
        let imports: Vec<ChainedImport4> = (0..21)
            .map(|i| ChainedImport4 {
                lib_ordinal: 1,
                weak: false,
                name: format!("_s{i}"),
                addend: 0,
            })
            .collect();
        let fixups: Vec<ChainFixup> = (0..21)
            .map(|i| ChainFixup {
                offset: i * 8,
                kind: ChainFixupKind::Bind {
                    ordinal: i as u16,
                    addend: 0,
                },
            })
            .collect();
        let plan = plan_chain4(
            &fixups,
            &imports,
            &graph,
            "app",
            &["/usr/lib/libM79.dylib".to_string()],
            None,
            0x1_0000_0000,
        )
        .unwrap();
        assert_eq!(plan.bind_count, 21);
        for (i, fixup) in plan.fixups.iter().enumerate() {
            assert_eq!(fixup.value, 0x1000_0000 + 0x100 + i as u64 * 0x10);
        }
        let binds = plan.bind_count;

        // 21 privacy gates: every declared service prompts
        // once, grants, and passes its gate.
        use app_environment::round4::{PrivacyCenter4, PrivacyService4, PrivacyState4};
        let mut center = PrivacyCenter4::new();
        for service in PrivacyService4::all() {
            center.declare(service, "purpose");
        }
        let mut gates = 0usize;
        for service in PrivacyService4::all() {
            assert_eq!(
                center.request(service, true).unwrap(),
                PrivacyState4::Authorized
            );
            center.require(service).unwrap();
            gates += 1;
        }
        assert_eq!(gates, 21);
        assert_eq!(center.prompt_count(), 21);
        assert_eq!(center.authorized_services().len(), 21);

        // 21 photo diffs: 7 removed, 7 changed, 7 inserted.
        use photos::requests::PHAssetChangeRequest;
        use photos::round4::{diff_snapshots4, snapshot4};
        use photos::{PHPhotoLibrary, UIImage};
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let mut ids = Vec::new();
        for i in 0..21u8 {
            ids.push(
                library
                    .save_image(UIImage {
                        width: 1,
                        height: 1,
                        pixels: vec![i; 4],
                    })
                    .unwrap(),
            );
        }
        let before = snapshot4(&library).unwrap();
        for id in &ids[0..7] {
            library.delete_asset(*id).unwrap();
        }
        for id in &ids[7..14] {
            library
                .apply_asset_change(&PHAssetChangeRequest::new(*id).set_favorite(true))
                .unwrap();
        }
        for i in 0..7u8 {
            library
                .save_image(UIImage {
                    width: 1,
                    height: 1,
                    pixels: vec![100 + i; 4],
                })
                .unwrap();
        }
        let after = snapshot4(&library).unwrap();
        let diff = diff_snapshots4(&before, &after);
        assert_eq!(diff.removed.len(), 7);
        assert_eq!(diff.changed.len(), 7);
        assert_eq!(diff.inserted.len(), 7);
        let photo_diffs = diff.touched();
        assert_eq!(photo_diffs, 21);

        // Health cross-check in the same area: 21 steps
        // bucketed and totaled.
        use health_ml::round4::cumulative_total4;
        use health_ml::types::HKUnit;
        use health_ml::{HKHealthStore, HKQuantitySample, HKQuantityType};
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        store
            .save_sample(
                HKQuantitySample::new(HKQuantityType::StepCount, 21.0, "count", 0, 10).unwrap(),
            )
            .unwrap();
        assert_eq!(
            cumulative_total4(&store, HKQuantityType::StepCount, 0, 100, HKUnit::Count).unwrap(),
            21.0
        );

        // 21 view diffs: 7 removed, 7 updated, 7 inserted.
        use swiftui::round4::{diff_views5, ViewSpec5};
        let mut old = ViewSpec5::new("VStack");
        for i in 0..21 {
            old = old.child(ViewSpec5::new("Text").id(&format!("v{i}")).prop("text", "old"));
        }
        let mut new = ViewSpec5::new("VStack");
        for i in 7..14 {
            new = new.child(ViewSpec5::new("Text").id(&format!("v{i}")).prop("text", "new"));
        }
        for i in 14..21 {
            new = new.child(ViewSpec5::new("Text").id(&format!("v{i}")).prop("text", "old"));
        }
        for i in 0..7 {
            new = new.child(ViewSpec5::new("Text").id(&format!("n{i}")).prop("text", "fresh"));
        }
        let view_diff = diff_views5(&old, &new).unwrap();
        assert_eq!(view_diff.removed.len(), 7);
        assert_eq!(view_diff.updated.len(), 7);
        assert_eq!(view_diff.inserted.len(), 7);
        assert!(view_diff.moved.is_empty());
        let view_diffs = view_diff.touched();
        assert_eq!(view_diffs, 21);

        assert_eq!((binds + gates + photo_diffs + view_diffs) / 2, 42);
    }

    #[test]
    fn flows_navigations_events_findings_return_42() {
        // 21 network flows: 21 cookies stored through
        // the RFC 6265 jar, each matched back into the
        // Cookie header for its URL.
        use networking::round5::{CookieJar5, SetOutcome5, SiteContext5};
        use networking::Url;
        let mut jar = CookieJar5::new();
        let page = Url::parse("https://shop.example.com/cart/items").unwrap();
        let mut flows = 0usize;
        for i in 0..21 {
            let header = format!("c{i}=v{i}; Path=/cart; Max-Age=3600");
            assert_eq!(jar.set_cookie(&header, &page, 1000), SetOutcome5::Stored);
            let sent = jar
                .cookie_header(&page, SiteContext5::SameSite, 1001)
                .unwrap();
            assert!(sent.contains(&format!("c{i}=v{i}")), "flow {i} missing");
            flows += 1;
        }
        assert_eq!(flows, 21);

        // 21 web navigations decided through the policy
        // layer: 7 allowed loads, 7 downloads, 7
        // external opens.
        use webkit::round5::{
            decide_action5, decide_response5, NavAction5, NavKind5, NavOutcome5, NavPolicy5,
            NavResponse5, PolicyLog5,
        };
        let policy = NavPolicy5::default();
        let mut log = PolicyLog5::default();
        for i in 0..7 {
            let action = NavAction5 {
                kind: NavKind5::LinkActivated,
                url: format!("https://example.com/page{i}"),
                method: "GET".into(),
                main_frame: true,
                target_frame: Some("_self".into()),
                user_gesture: true,
            };
            let decision = log.record(decide_action5(&policy, &action));
            assert_eq!(decision.outcome, NavOutcome5::Allow);
            let response = NavResponse5 {
                url: format!("https://example.com/file{i}.zip"),
                status: 200,
                mime_type: "application/zip".into(),
                content_disposition: None,
                main_frame: true,
            };
            let decision = log.record(decide_response5(&response));
            assert_eq!(decision.outcome, NavOutcome5::Download);
            let action = NavAction5 {
                kind: NavKind5::LinkActivated,
                url: format!("tel:+1555000{i}"),
                method: "GET".into(),
                main_frame: true,
                target_frame: Some("_self".into()),
                user_gesture: true,
            };
            let decision = log.record(decide_action5(&policy, &action));
            assert_eq!(decision.outcome, NavOutcome5::OpenExternal);
        }
        let navigations = log.total();
        assert_eq!(navigations, 21);
        assert_eq!(log.allowed, 7);
        assert_eq!(log.downloads, 7);
        assert_eq!(log.external, 7);

        // 21 combine/persistence events: 11 values
        // delivered through the demand-aware subject,
        // 10 objects materialized by two batch faults.
        use combine::round4::Demand4;
        use combine::round5::Subject5;
        let mut subject = Subject5::<i32>::new(0);
        let sub = subject.subscribe(Demand4::max(5));
        for value in 0..11 {
            subject.send(value);
        }
        assert_eq!(subject.delivered(sub).len(), 5);
        assert_eq!(subject.request(sub, Demand4::max(6)), 6);
        let combine_events = subject.delivered(sub).len();
        assert_eq!(combine_events, 11);

        use persistence::round5::FaultWindow5;
        use persistence::ManagedObject;
        let rows: Vec<ManagedObject> = (1..=21)
            .map(|id| ManagedObject {
                id,
                entity: "Item".into(),
                values: std::collections::HashMap::new(),
                links: std::collections::HashMap::new(),
            })
            .collect();
        let mut faults = FaultWindow5::new(rows, 5);
        assert_eq!(faults.fire(3).unwrap(), 5);
        assert_eq!(faults.fire(15).unwrap(), 5);
        let persistence_events = faults.materialized_count();
        assert_eq!(persistence_events, 10);
        let events = combine_events + persistence_events;
        assert_eq!(events, 21);

        // 21 diagnostics findings: 21 addresses
        // symbolicated to 21 symbols through the image
        // list, with a guest-memory cross-check (a
        // forked COW page copies once on write).
        use diagnostics::round4::{resolved_count4, symbolicate4, Image4};
        use diagnostics::symbolication::Symbol;
        let symbols: Vec<Symbol> = (0..21)
            .map(|i| Symbol::new(0x1_0000_0000 + i * 0x100, &format!("fn{i}"), "app.rs", i as u32))
            .collect();
        let images = vec![Image4 {
            name: "App".into(),
            base: 0x1_0000_4000,
            slide: 0x4000,
            size: 0x1_0000,
            symbols,
        }];
        let frames: Vec<_> = (0..21)
            .map(|i| symbolicate4(&images, 0x1_0000_4000 + i * 0x100 + 0x10))
            .collect();
        let findings = resolved_count4(&frames);
        assert_eq!(findings, 21);
        assert_eq!(frames[7].symbol.as_deref(), Some("fn7"));
        assert_eq!(frames[7].offset, 0x10);

        use guest_memory::round4::{CowSpace4, CowStore4};
        let mut store = CowStore4::new();
        let mut parent = CowSpace4::new();
        parent.map_zero(&mut store, 0);
        let mut child = parent.fork(&mut store);
        assert!(child.write(&mut store, 0, 0, b"copy").unwrap());
        assert_eq!(store.copies(), 1);
        assert_eq!(parent.read(&store, 0, 0, 4).unwrap(), vec![0u8; 4]);

        assert_eq!((flows + navigations + events + findings) / 2, 42);
    }

    #[test]
    fn shadings_keyframes_mips_samples_return_42() {
        // 21 shading samples: an exponential function shading
        // evaluated at 21 axis positions; each sample's red
        // channel must equal t^2 exactly (within float noise).
        use coregraphics::round6::{FunctionShading6, ShadingFunction6};
        use coregraphics::{CGPoint, CGRect};
        let shading = FunctionShading6::new(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(20.0, 0.0),
            (0.0, 1.0),
            ShadingFunction6::Exponential {
                c0: [0.0, 0.0, 0.0, 1.0],
                c1: [1.0, 1.0, 1.0, 1.0],
                exponent: 2.0,
            },
        )
        .unwrap();
        let mut shadings = 0usize;
        for i in 0..21 {
            let t = i as f32 / 20.0;
            let color = shading.color_at(CGPoint::new(i as f32, 0.0)).unwrap();
            assert!((color.r - t * t).abs() < 1e-5, "shading sample {i}");
            shadings += 1;
        }
        assert_eq!(shadings, 21);

        // 21 keyframe samples: a paced keyframe animation over
        // values 0, 20, 21 moves at constant rate, so sample i
        // of 21 equals i * 21/20.
        use coreanimation::round5::{CalcMode5, KeyframeAnim5};
        let anim = KeyframeAnim5::new(vec![0.0, 20.0, 21.0])
            .unwrap()
            .with_mode(CalcMode5::Paced);
        let mut keyframes = 0usize;
        for i in 0..21 {
            let p = i as f64 / 20.0;
            let value = anim.value_at5(p);
            assert!((value - p * 21.0).abs() < 1e-9, "keyframe sample {i}");
            keyframes += 1;
        }
        assert_eq!(keyframes, 21);

        // 21 mip samples: a 64x64 texture whose red channel is
        // the x coordinate; trilinear samples at LOD 0 along
        // the middle row must read back the texel values.
        use metal_compat::round4::Texture2D;
        use metal_compat::round6::MipSampler6;
        let mut pixels = Vec::new();
        for _y in 0..64 {
            for x in 0..64u32 {
                pixels.extend_from_slice(&[(x * 4) as u8, 0, 0, 255]);
            }
        }
        let texture = Texture2D::new(64, 64, pixels).unwrap();
        let sampler = MipSampler6::new(&texture).unwrap();
        let mut mips = 0usize;
        for i in 0..21u32 {
            let x = i * 3;
            let u = (x as f32 + 0.5) / 64.0;
            let sample = sampler.sample_trilinear6(u, 0.5, 0.0);
            assert_eq!(sample[0], (x * 4) as u8, "mip sample {i}");
            mips += 1;
        }
        assert_eq!(mips, 21);

        // 21 audio samples: two mix inputs summed; input A is
        // constant 0.25 at gain 1, input B ramps 0 to 0.5
        // across the buffer, so sample i equals 0.25 +
        // 0.5 * (0.5 * i / 20).
        use avfoundation::round4::RampCurve4;
        use avfoundation::round5::{mix_inputs5, MixInput5};
        let a = MixInput5 {
            samples: vec![0.25; 21],
            ramp_start: 0,
            ramp_end: 0,
            from_gain: 1.0,
            to_gain: 1.0,
            curve: RampCurve4::Linear,
        };
        let b = MixInput5 {
            samples: vec![0.5; 21],
            ramp_start: 0,
            ramp_end: 20,
            from_gain: 0.0,
            to_gain: 1.0,
            curve: RampCurve4::Linear,
        };
        let mixed = mix_inputs5(&[a, b]).unwrap();
        assert_eq!(mixed.clipped, 0);
        let mut samples = 0usize;
        for i in 0..21 {
            let want = 0.25 + 0.5 * (i as f32 / 20.0);
            assert!((mixed.samples[i] - want).abs() < 1e-6, "audio sample {i}");
            samples += 1;
        }
        assert_eq!(samples, 21);

        // Cross-check: a layer frame survives the round trip
        // through the presentation sampler untouched.
        use coreanimation::round5::presentation_position_x5;
        use coreanimation::{CALayer, LayerId};
        let layer = CALayer::new(LayerId(81), "m81", CGRect::new(7.0, 0.0, 10.0, 10.0));
        assert!((presentation_position_x5(&layer, &[], 0.0) - 7.0).abs() < 1e-9);

        assert_eq!((shadings + keyframes + mips + samples) / 2, 42);
    }

    #[test]
    fn syscalls_resolutions_dispatches_binds_return_42() {
        // Milestone 82 integration proof: 21 psynch/ulock/
        // workq/ledger/fd syscalls + 21 ObjC resolutions
        // (category merges and chain stages) + 21 Swift
        // dispatches (existential witnesses and witness
        // cache lookups) + 21 dyld binds (plan entries and
        // lazy stubs) = 84, halved to 42.

        // 21 syscalls through the round-6 dispatch.
        use darwin_kernel::round6::{ThreadArgs6, ThreadBatch6, UL_COMPARE_AND_WAIT6};
        use darwin_kernel::files::GuestFdTable;
        let mut fds = GuestFdTable::new();
        fds.add_dir("/tmp", &["a.txt"]);
        fds.add_file("/tmp/a.txt", b"hello");
        let mut batch = ThreadBatch6::new();
        let mut syscalls = 0usize;
        let mut run = |batch: &mut ThreadBatch6, number: u32, args: ThreadArgs6| {
            let value = batch
                .dispatch(number, &args, &mut fds)
                .unwrap_or_else(|e| panic!("syscall {number} failed: {e:?}"));
            syscalls += 1;
            value
        };
        let args = |addr: u64, tid: u64| ThreadArgs6 {
            addr,
            tid,
            ..ThreadArgs6::default()
        };
        assert_eq!(run(&mut batch, 301, args(0x1000, 1)), 0); // mutexwait acquires
        assert_eq!(run(&mut batch, 302, args(0x1000, 1)), 0); // mutexdrop
        // The drop advanced the generation; re-acquire with
        // the current one, the way libpthread retries.
        let mgen = batch.psync.mutex_generation(0x1000);
        assert_eq!(
            run(
                &mut batch,
                301,
                ThreadArgs6 {
                    gen: mgen,
                    ..args(0x1000, 1)
                }
            ),
            0
        ); // mutexwait again
        assert_eq!(run(&mut batch, 303, args(0x2000, 1)), 0); // cvbroadcast
        assert_eq!(run(&mut batch, 312, args(0x2000, 1)), 0); // cvclrprepost
        let rgen = batch.psync.rwlocks_gen(0x3000);
        assert_eq!(
            run(
                &mut batch,
                306,
                ThreadArgs6 {
                    gen: rgen,
                    ..args(0x3000, 1)
                }
            ),
            0
        ); // rw_rdlock
        let rgen = batch.psync.rwlocks_gen(0x3000);
        assert_eq!(
            run(
                &mut batch,
                306,
                ThreadArgs6 {
                    gen: rgen,
                    ..args(0x3000, 2)
                }
            ),
            0
        ); // second reader
        assert_eq!(run(&mut batch, 308, args(0x3000, 1)), 0); // rw_unlock
        assert_eq!(run(&mut batch, 308, args(0x3000, 2)), 0); // rw_unlock
        let rgen = batch.psync.rwlocks_gen(0x3000);
        assert_eq!(
            run(
                &mut batch,
                307,
                ThreadArgs6 {
                    gen: rgen,
                    ..args(0x3000, 1)
                }
            ),
            0
        ); // rw_wrlock
        assert_eq!(run(&mut batch, 299, args(0x3000, 1)), 0); // rw_downgrade
        assert_eq!(run(&mut batch, 308, args(0x3000, 1)), 0); // rw_unlock
        assert_eq!(
            run(
                &mut batch,
                516,
                ThreadArgs6 {
                    flags: UL_COMPARE_AND_WAIT6,
                    ..args(0x4000, 1)
                }
            ),
            0
        ); // ulock_wake, nobody waiting
        assert_eq!(run(&mut batch, 367, args(0, 1)), 0); // workq_open
        run(
            &mut batch,
            368,
            ThreadArgs6 {
                cmd: 1, // WORKQOPS_QUEUE_REQTHREADS
                value: 2,
                ..args(0, 1)
            },
        );
        assert_eq!(
            run(
                &mut batch,
                373,
                ThreadArgs6 {
                    cmd: 1, // ledger credit
                    value: 7,
                    value2: 100,
                    ..args(0, 1)
                }
            ),
            100
        );
        assert_eq!(
            run(
                &mut batch,
                373,
                ThreadArgs6 {
                    cmd: 2, // ledger debit
                    value: 7,
                    value2: 40,
                    ..args(0, 1)
                }
            ),
            60
        );
        assert_eq!(
            run(
                &mut batch,
                470,
                ThreadArgs6 {
                    fd: -100, // AT_FDCWD
                    path: "/tmp/a.txt".to_string(),
                    ..args(0, 1)
                }
            ),
            5
        ); // fstatat64 size
        assert!(
            run(
                &mut batch,
                476,
                ThreadArgs6 {
                    fd: -100,
                    path: "/tmp/a.txt".to_string(),
                    ..args(0, 1)
                }
            ) > 0
        ); // getattrlistat bytes
        assert_eq!(
            run(
                &mut batch,
                500,
                ThreadArgs6 {
                    value: 16,
                    ..args(0, 1)
                }
            ),
            16
        ); // getentropy
        assert_eq!(
            run(
                &mut batch,
                482,
                ThreadArgs6 {
                    now_us: 1000,
                    ..args(0, 1)
                }
            ),
            1000
        ); // thread_selfusage
        assert_eq!(syscalls, 21);
        assert_eq!(batch.call_log.len(), 21);
        assert_eq!(batch.workq.ledger_entries(7), 2);

        // 21 ObjC resolutions: 10 category-merge winners
        // verified in the runtime + 11 chain dispatches.
        use objc_runtime::forwarding::InvocationValue;
        use objc_runtime::round5::{
            apply_merge5, merge_categories5, Category5, ResolutionChain5, ResolutionOutcome5,
            Stage5,
        };
        use objc_runtime::{ObjCMethod, ObjCRuntime};
        fn method(name: &str, imp: u64) -> ObjCMethod {
            ObjCMethod {
                name: name.to_string(),
                types: "v@:".to_string(),
                imp,
                sel_ptr: 0,
            }
        }
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("M82Thing", None);
        for i in 0..10u64 {
            runtime
                .add_method("M82Thing", method(&format!("m{i}"), 0x1000 + i))
                .unwrap();
        }
        runtime.register_class("M82Helper", None);
        runtime.add_method("M82Helper", method("helper", 0x9000)).unwrap();
        let cat_a = Category5 {
            name: "A".to_string(),
            methods: (0..5u64).map(|i| method(&format!("m{i}"), 0x2000 + i)).collect(),
        };
        let cat_b = Category5 {
            name: "B".to_string(),
            methods: (3..8u64).map(|i| method(&format!("m{i}"), 0x3000 + i)).collect(),
        };
        let thing_id = runtime.class_id("M82Thing").unwrap();
        let base = runtime.class(thing_id).unwrap().methods.clone();
        let report = merge_categories5(&base, &[cat_a.clone(), cat_b.clone()]);
        assert_eq!(report.merged.len(), 10);
        // A shadows 5 base methods; B shadows 2 of A's and
        // 3 of the base's.
        assert_eq!(report.shadowed.len(), 10);
        let mut resolutions = apply_merge5(&mut runtime, "M82Thing", &[cat_a, cat_b]).unwrap();
        assert_eq!(resolutions, 10);

        let mut chain = ResolutionChain5::new();
        chain.register_forwarding_target("M82Thing", "M82Helper");
        chain.register_resolver(
            "M82Thing",
            Box::new(|rt: &mut ObjCRuntime, sel: &str| {
                if sel == "dynamic" {
                    rt.add_method("M82Thing", method(sel, 0xa000)).is_ok()
                } else {
                    false
                }
            }),
        );
        chain.register_signature("M82Thing", "forwarded", "v@:");
        chain.register_forward_handler(
            "M82Thing",
            Box::new(|invocation| {
                invocation.return_value = Some(InvocationValue::Int(42));
                InvocationValue::Int(42)
            }),
        );
        let mut stage_records = 0usize;
        for i in 0..8u64 {
            let (stages, outcome) =
                chain.dispatch5(&mut runtime, "M82Thing", 1, &format!("m{i}"), Vec::new());
            assert_eq!(stages, vec![Stage5::DirectLookup { found: true }]);
            match outcome {
                ResolutionOutcome5::Method(found) => {
                    let want = if i < 3 { 0x2000 + i } else { 0x3000 + i };
                    assert_eq!(found.imp, want, "m{i} winner");
                }
                other => panic!("m{i} resolved as {other:?}"),
            }
            stage_records += stages.len();
            resolutions += 1;
        }
        let (stages, outcome) = chain.dispatch5(&mut runtime, "M82Thing", 1, "helper", Vec::new());
        assert!(matches!(
            outcome,
            ResolutionOutcome5::ForwardedToTarget { .. }
        ));
        stage_records += stages.len();
        resolutions += 1;
        let (stages, outcome) =
            chain.dispatch5(&mut runtime, "M82Thing", 1, "dynamic", Vec::new());
        assert!(stages.contains(&Stage5::DynamicResolution {
            ran: true,
            added: true
        }));
        assert!(matches!(outcome, ResolutionOutcome5::Method(_)));
        stage_records += stages.len();
        resolutions += 1;
        let (stages, outcome) =
            chain.dispatch5(&mut runtime, "M82Thing", 1, "forwarded", Vec::new());
        assert!(stages.contains(&Stage5::SignatureGate { ok: true }));
        assert!(stages.contains(&Stage5::ForwardInvocation));
        assert_eq!(outcome, ResolutionOutcome5::Forwarded(InvocationValue::Int(42)));
        stage_records += stages.len();
        resolutions += 1;
        assert_eq!(resolutions, 21);
        assert_eq!(stage_records, 18);

        // 21 Swift dispatches: 8 existential witness
        // dispatches + 13 witness-cache lookups.
        use std::cell::RefCell;
        use std::rc::Rc;
        use swift_runtime::round6::{BoxLedger6, Existential6, WitnessCache6};
        use swift_runtime::{ValueWitnessTable, WitnessTable};
        let ledger = Rc::new(RefCell::new(BoxLedger6::default()));
        let existential = Existential6::new(
            "M82Value",
            ValueWitnessTable {
                size: 8,
                stride: 8,
                alignment: 8,
                flags: 0,
                extra_inhabitant_count: 0,
            },
            vec![
                WitnessTable {
                    entries: vec![0x10, 0x11, 0x12, 0x13],
                },
                WitnessTable {
                    entries: vec![0x20, 0x21, 0x22, 0x23],
                },
            ],
            &82u64.to_le_bytes(),
            Rc::clone(&ledger),
        )
        .unwrap();
        assert!(existential.is_inline());
        let mut dispatches = 0usize;
        for protocol in 0..2usize {
            for method_index in 0..4usize {
                let imp = existential.dispatch(protocol, method_index).unwrap();
                assert_eq!(imp, (protocol as u64 + 1) * 0x10 + method_index as u64);
                dispatches += 1;
            }
        }
        let mut cache = WitnessCache6::new(16);
        for i in 0..13u64 {
            let table = cache
                .lookup(&format!("Type{i}"), "Equatable", || {
                    Ok(WitnessTable {
                        entries: vec![0x100 + i],
                    })
                })
                .unwrap();
            assert_eq!(table.entries, vec![0x100 + i]);
            dispatches += 1;
        }
        assert_eq!(dispatches, 21);
        assert_eq!(cache.misses, 13);

        // 21 dyld binds: 14 planned binds applied + 7 lazy
        // stubs resolved.
        use dyld_compat::round5::{decode_bind_plan5, decode_lazy_stubs5, SegmentSpan5};
        let segments = vec![SegmentSpan5 {
            vmaddr: 0x1_0000_0000,
            vmsize: 0x4000,
            fileoff: 0,
        }];
        let uleb = |mut v: u64| {
            let mut out = Vec::new();
            loop {
                let mut byte = (v & 0x7f) as u8;
                v >>= 7;
                if v != 0 {
                    byte |= 0x80;
                }
                out.push(byte);
                if v == 0 {
                    return out;
                }
            }
        };
        let mut stream = vec![0x11]; // SET_DYLIB_ORDINAL_IMM 1
        stream.push(0x40); // SET_SYMBOL_TRAILING_FLAGS_IMM
        stream.extend_from_slice(b"_m82_fn\0");
        stream.push(0x70); // SET_SEGMENT_AND_OFFSET_ULEB seg 0
        stream.extend(uleb(0x100));
        stream.push(0xc0); // DO_BIND_ULEB_TIMES_SKIPPING_ULEB
        stream.extend(uleb(14));
        stream.extend(uleb(0));
        stream.push(0x00); // DONE
        let plan = decode_bind_plan5(&stream, &segments, false, false).unwrap();
        assert_eq!(plan.entries.len(), 14);
        let mut bytes = vec![0u8; 0x4000];
        let applied = plan
            .apply(&mut bytes, &|symbol, ordinal| {
                (symbol == "_m82_fn" && ordinal == 1).then_some(0x7000)
            })
            .unwrap();
        let mut binds = applied.written;
        assert_eq!(binds, 14);
        assert_eq!(
            u64::from_le_bytes(bytes[0x100..0x108].try_into().unwrap()),
            0x7000
        );
        let mut lazy_stream = Vec::new();
        for i in 0..7u64 {
            lazy_stream.push(0x11);
            lazy_stream.push(0x40);
            lazy_stream.extend_from_slice(format!("_lazy{i}\0").as_bytes());
            lazy_stream.push(0x70);
            lazy_stream.extend(uleb(0x400 + i * 8));
            lazy_stream.push(0x90); // DO_BIND
            lazy_stream.push(0x00); // DONE ends the entry
        }
        let mut stubs = decode_lazy_stubs5(&lazy_stream, &segments).unwrap();
        assert_eq!(stubs.pending_count(), 7);
        for i in 0..7u64 {
            let value = stubs
                .resolve(0x1_0000_0400 + i * 8, &|_, _| Some(0x8000))
                .unwrap();
            assert_eq!(value, Some(0x8000));
            binds += 1;
        }
        assert_eq!(binds, 21);
        assert_eq!(stubs.pending_count(), 0);

        assert_eq!((syscalls + resolutions + dispatches + binds) / 2, 42);
    }

    #[test]
    fn signatures_scenes_anchors_preferences_return_42() {
        use app_environment::round5::SceneLifecycle5;
        use app_environment::scenes::SceneRole;
        use health_ml::round5::{AnchoredQuery5, AnchoredStore5};
        use health_ml::{HKQuantitySample, HKQuantityType};
        use macho_loader::round5::{
            parse_code_directory5, parse_superblob5, sha256_5, verify_code_page5,
            CSMAGIC_CODEDIRECTORY, CSMAGIC_EMBEDDED_SIGNATURE, CS_HASHTYPE_SHA256,
            CSSLOT_CODEDIRECTORY,
        };
        use macho_parser::round2::CodeSignature;
        use swiftui::round4::ViewSpec5;
        use swiftui::round5::{reduce_preference6, PreferenceReduce6};

        // 21 signature checks: 21 code pages verified
        // against a CodeDirectory built over the image.
        let page_size = 4096usize;
        let image: Vec<u8> = (0..21 * page_size)
            .map(|i| ((i / page_size) * 7 + i % 251) as u8)
            .collect();
        let n_code = 21u32;
        let hash_off = 200usize;
        let cd_len = hash_off + n_code as usize * 32;
        let mut cd_blob = vec![0u8; cd_len];
        let put = |blob: &mut Vec<u8>, off: usize, v: u32| {
            blob[off..off + 4].copy_from_slice(&v.to_be_bytes());
        };
        put(&mut cd_blob, 0, CSMAGIC_CODEDIRECTORY);
        put(&mut cd_blob, 4, cd_len as u32);
        put(&mut cd_blob, 8, 0x20400);
        put(&mut cd_blob, 16, hash_off as u32);
        put(&mut cd_blob, 20, 88);
        put(&mut cd_blob, 24, 0);
        put(&mut cd_blob, 28, n_code);
        put(&mut cd_blob, 32, image.len() as u32);
        cd_blob[36] = 32;
        cd_blob[37] = CS_HASHTYPE_SHA256;
        cd_blob[39] = 12;
        cd_blob[88..88 + 15].copy_from_slice(b"com.example.app");
        for slot in 0..n_code {
            let page = &image[slot as usize * page_size..(slot as usize + 1) * page_size];
            let hash = sha256_5(page);
            let off = hash_off + slot as usize * 32;
            cd_blob[off..off + 32].copy_from_slice(&hash);
        }
        let mut sig = vec![0u8; 20 + cd_blob.len()];
        let sig_len = sig.len() as u32;
        put(&mut sig, 0, CSMAGIC_EMBEDDED_SIGNATURE);
        put(&mut sig, 4, sig_len);
        put(&mut sig, 8, 1);
        put(&mut sig, 12, CSSLOT_CODEDIRECTORY);
        put(&mut sig, 16, 20);
        sig[20..].copy_from_slice(&cd_blob);
        let superblob = parse_superblob5(
            &sig,
            CodeSignature {
                dataoff: 0,
                datasize: sig.len() as u32,
            },
        )
        .unwrap();
        let cd = parse_code_directory5(superblob.blob(&sig, CSSLOT_CODEDIRECTORY).unwrap()).unwrap();
        let mut signature_checks = 0u64;
        for slot in 0..n_code {
            assert!(verify_code_page5(&cd, &cd_blob, &image, slot).unwrap());
            signature_checks += 1;
        }
        assert_eq!(signature_checks, 21);

        // 21 scene transitions: callbacks across three
        // scenes' lifecycles.
        let mut lifecycle = SceneLifecycle5::new();
        let a = lifecycle.connect(SceneRole::WindowApplication, "Default").unwrap();
        lifecycle.background(&a).unwrap();
        lifecycle.foreground(&a).unwrap();
        lifecycle.disconnect(&a).unwrap();
        let b = lifecycle.connect(SceneRole::WindowApplication, "Default").unwrap();
        lifecycle.interrupt(&b).unwrap();
        lifecycle.resume(&b).unwrap();
        lifecycle.background(&b).unwrap();
        lifecycle.disconnect(&b).unwrap();
        let c = lifecycle.connect(SceneRole::WindowApplication, "Default").unwrap();
        lifecycle.disconnect(&c).unwrap();
        let scene_transitions = lifecycle.callbacks().len() as u64;
        assert_eq!(scene_transitions, 21);
        lifecycle.validate_stream5(&a).unwrap();
        lifecycle.validate_stream5(&b).unwrap();
        lifecycle.validate_stream5(&c).unwrap();

        // 21 health anchors: 21 samples folded through
        // anchored queries.
        let mut store = AnchoredStore5::new();
        store
            .store_mut()
            .request_authorization(&[HKQuantityType::StepCount]);
        let mut anchor = 0u64;
        let mut health_anchors = 0u64;
        for i in 0..21i64 {
            store
                .save(
                    "watch",
                    HKQuantitySample::new(
                        HKQuantityType::StepCount,
                        10.0,
                        "count",
                        1000 + i * 60,
                        1030 + i * 60,
                    )
                    .unwrap(),
                )
                .unwrap();
            let result = store
                .query(&AnchoredQuery5::new(HKQuantityType::StepCount).from_anchor(anchor))
                .unwrap();
            health_anchors += result.added.len() as u64;
            anchor = result.new_anchor;
        }
        assert_eq!(health_anchors, 21);

        // 21 preference reductions: 21 emitted values
        // reduced at the root.
        let mut tree = ViewSpec5::new("VStack");
        for i in 0..21 {
            tree = tree.child(
                ViewSpec5::new("Text").prop("preference:width", &format!("{}", i + 1)),
            );
        }
        let reduced = reduce_preference6(&tree, "width", PreferenceReduce6::Count);
        let preference_reductions = reduced.root_value("width").unwrap() as u64;
        assert_eq!(preference_reductions, 21);
        let summed = reduce_preference6(&tree, "width", PreferenceReduce6::Sum);
        assert_eq!(summed.root_value("width"), Some(231.0));

        assert_eq!(
            (signature_checks + scene_transitions + health_anchors + preference_reductions) / 2,
            42
        );
    }

    #[test]
    fn milestone_84_hpack_blocker_multicast_metrics_proof() {
        use combine::round4::Demand4;
        use combine::round6::RefcountedMulticast6;
        use diagnostics::round5::{PayloadAggregator5, Sample5};
        use networking::round6::{HeaderField6, HpackDecoder6, HpackEncoder6, HuffmanMode6};
        use webkit::round4::LoadType4;
        use webkit::round6::{BlockerAction6, BlockerProgram6, BlockerRule6};

        // 21 header blocks: 21 header lists HPACK-encoded
        // and decoded back to themselves.
        let mut encoder = HpackEncoder6::new(4096).with_huffman(HuffmanMode6::Always);
        let mut decoder = HpackDecoder6::new(4096);
        let mut header_blocks = 0u64;
        for i in 0..21 {
            let fields = vec![
                HeaderField6::new(":method", "GET"),
                HeaderField6::new(":scheme", "https"),
                HeaderField6::new(":path", &format!("/items/{i}")),
                HeaderField6::new(":authority", "www.example.com"),
                HeaderField6::new("x-request-id", &format!("req-{i}")),
            ];
            let block = encoder.encode(&fields);
            assert_eq!(decoder.decode(&block).unwrap(), fields);
            header_blocks += 1;
        }
        assert_eq!(header_blocks, 21);

        // 21 blocker matches: 21 loads the compiled
        // program decides on.
        let program = BlockerProgram6::compile(vec![
            BlockerRule6::new(r"ads\.example\.com", BlockerAction6::Block),
            BlockerRule6::new(
                r"ads\.example\.com",
                BlockerAction6::CssDisplayNone(".ad".to_string()),
            ),
            BlockerRule6::new(r"^http://", BlockerAction6::MakeHttps),
        ])
        .unwrap();
        let mut blocker_matches = 0u64;
        for i in 0..21 {
            let url = format!("http://cdn{i}.ads.example.com/banner.js");
            let decision =
                program.evaluate(&url, "script", LoadType4::ThirdParty, "https://news.example/");
            assert!(decision.blocked);
            assert!(decision.make_https);
            assert_eq!(decision.selectors, vec![".ad".to_string()]);
            if !decision.matched.is_empty() {
                blocker_matches += 1;
            }
        }
        assert_eq!(blocker_matches, 21);

        // 21 multicast events: 21 upstream values
        // delivered through the refcounted multicast.
        let mut multicast = RefcountedMulticast6::<u32>::new();
        let subscriber = multicast.subscribe(Demand4::Unlimited);
        for value in 0..21u32 {
            multicast.push(value);
        }
        let multicast_events = multicast.delivered(subscriber).len() as u64;
        assert_eq!(multicast_events, 21);
        assert!(multicast.stats().reconciles());

        // 21 metric samples: 21 launches aggregated
        // into payload windows.
        let mut aggregator = PayloadAggregator5::new(0, 3600);
        for i in 0..21u64 {
            aggregator.add(Sample5::launch(i * 100, 200 + i));
        }
        let metric_samples = aggregator.merged().samples;
        assert_eq!(metric_samples, 21);

        assert_eq!(
            (header_blocks + blocker_matches + multicast_events + metric_samples) / 2,
            42
        );
    }

    #[test]
    fn pdfs_particles_stencils_playlists_return_42() {
        use avfoundation::round6::{HlsMedia6, HlsPlaylistType6, HlsSegment6};
        use coreanimation::round6::{EmitterCell6, EmitterShape6, EmitterSim6};
        use coregraphics::round7::{validate_pdf7, PdfPaint7, PdfWriter7};
        use coregraphics::{CGColor, CGImage, CGPath, CGPoint, CGRect};
        use metal_compat::round7::{
            Compare7, DepthStencilBuffer7, DepthStencilState7, Fragment7, StencilFace7,
            StencilOp7,
        };

        // 21 PDF objects: catalog, page tree, font, Info,
        // 7 pages with content streams, and 3 image
        // XObjects make 4 + 14 + 3 = 21.
        let mut writer = PdfWriter7::new();
        writer.set_info("Milestone 85", "ios-runtime", "bridge proof");
        for shade in [255u8, 128, 0] {
            writer.add_image(
                CGImage::new(1, 1, vec![shade, shade, shade, 255]).unwrap(),
            );
        }
        for page in 0..7 {
            writer
                .begin_page(CGRect::new(0.0, 0.0, 612.0, 792.0))
                .unwrap();
            writer.set_fill_color(CGColor::red()).unwrap();
            let mut path = CGPath::new();
            path.move_to(CGPoint::new(10.0, 10.0));
            path.add_line_to(CGPoint::new(100.0, 10.0));
            path.add_quad_curve_to(CGPoint::new(100.0, 100.0), CGPoint::new(10.0, 100.0));
            path.close();
            writer.paint_path(&path, PdfPaint7::Fill).unwrap();
            writer
                .draw_image(page % 3, CGRect::new(200.0, 200.0, 40.0, 40.0))
                .unwrap();
            writer.end_page().unwrap();
        }
        let pdf = writer.finish().unwrap();
        let report = validate_pdf7(&pdf).unwrap();
        assert_eq!(report.objects, 21);
        assert_eq!(report.pages, 7);
        let pdf_objects = report.objects as u64;

        // 21 particles: a 21-per-second emitter with a 10 s
        // lifetime holds exactly 21 after one second.
        let mut sim = EmitterSim6::new(
            85,
            (0.0, 0.0),
            EmitterShape6::Point,
            vec![EmitterCell6::new("proof", 21.0, 10.0, 0.0)],
            100,
        )
        .unwrap();
        sim.step(1.0).unwrap();
        let particles = sim.stats().alive as u64;
        assert_eq!(particles, 21);

        // 21 stencil ops: 21 fragments through an enabled
        // stencil test with a Replace pass op.
        let mut buffer = DepthStencilBuffer7::new(8, 1, 1.0, 0).unwrap();
        let mut state = DepthStencilState7::new(Compare7::Less);
        state.stencil_enabled = true;
        state.front_face = StencilFace7::new(Compare7::Always, StencilOp7::Replace);
        let fragments: Vec<Fragment7> = (0..21)
            .map(|i| Fragment7 {
                x: i % 8,
                y: 0,
                depth: 0.5,
                stencil_reference: 7,
                front_facing: true,
                depth_derivative: 0.0,
            })
            .collect();
        let stats = buffer.apply_batch(&state, &fragments).unwrap();
        assert_eq!(stats.stencil_ops_applied, 21);
        let stencil_ops = stats.stencil_ops_applied;

        // 21 playlist segments: a VOD media playlist rendered
        // and parsed back.
        let media = HlsMedia6 {
            version: 6,
            media_sequence: 0,
            playlist_type: Some(HlsPlaylistType6::Vod),
            segments: (0..21)
                .map(|i| HlsSegment6 {
                    duration: 6.0,
                    uri: format!("seg{i}.ts"),
                    discontinuity: false,
                    program_date_time: None,
                })
                .collect(),
            endlist: true,
        };
        let parsed = HlsMedia6::parse(&media.render()).unwrap();
        let segments = parsed.segments.len() as u64;
        assert_eq!(segments, 21);

        assert_eq!((pdf_objects + particles + stencil_ops + segments) / 2, 42);
    }

    #[test]
    fn kevents_methods_witnesses_fixups_return_42() {
        use darwin_kernel::events::{Kevent, EV_ADD, EVFILT_TIMER};
        use darwin_kernel::round7::FilterBatch7;
        use dyld_compat::arm64e::PtrauthPolicy;
        use dyld_compat::round6::{apply_chains6, validate_starts6};
        use objc_runtime::round6::ImpCache6;
        use objc_runtime::{ObjCMethod, ObjCRuntime};
        use swift_runtime::round7::{
            enum_copy7, enum_destroy7, enum_init7, BoxLedger7, EnumCase7, EnumLayout7,
        };
        use swift_runtime::ValueWitnessTable;

        // 21 kevent deliveries: 21 timers with periods
        // 1..=21 ms, all delivered at 21 ms.
        let mut batch = FilterBatch7::new();
        let changes: Vec<Kevent> = (1..=21u64)
            .map(|id| Kevent {
                ident: id,
                filter: EVFILT_TIMER,
                flags: EV_ADD,
                fflags: 0,
                data: id as i64,
                udata: 0,
            })
            .collect();
        let applied = batch.apply_changelist7(&changes, 0);
        assert!(applied.iter().all(|e| e.flags & darwin_kernel::events::EV_ERROR == 0));
        let deliveries = batch.poll7(21_000_000, &|_| false, &|_| false).len() as u64;
        assert_eq!(deliveries, 21);

        // 21 method resolutions: 7 selectors resolved on
        // each of 3 classes in a chain through the
        // generation-keyed IMP cache.
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Root86", None);
        runtime.register_class("Mid86", Some("Root86"));
        runtime.register_class("Leaf86", Some("Mid86"));
        for i in 0..7u64 {
            runtime
                .add_method(
                    "Root86",
                    ObjCMethod {
                        name: format!("m{i}"),
                        types: "v@:".to_string(),
                        imp: 0x1000 + i,
                        sel_ptr: 0,
                    },
                )
                .unwrap();
        }
        let mut cache = ImpCache6::new();
        let mut resolutions = 0u64;
        for class in ["Root86", "Mid86", "Leaf86"] {
            for i in 0..7u64 {
                let imp = cache
                    .resolve6(&runtime, class, &format!("m{i}"))
                    .expect("selector resolves");
                assert_eq!(imp, 0x1000 + i);
                resolutions += 1;
            }
        }
        assert_eq!(resolutions, 21);

        // 21 witness operations: 7 rounds of init + copy +
        // destroy on an indirect enum case.
        let layout = EnumLayout7 {
            cases: vec![
                EnumCase7 {
                    name: "none".to_string(),
                    payload: vec![],
                    indirect: false,
                },
                EnumCase7 {
                    name: "small".to_string(),
                    payload: vec![1, 2, 3, 4],
                    indirect: false,
                },
                EnumCase7 {
                    name: "boxed".to_string(),
                    payload: vec![7; 16],
                    indirect: true,
                },
            ],
            payload_vwt: ValueWitnessTable {
                size: 16,
                stride: 16,
                alignment: 8,
                flags: 0,
                extra_inhabitant_count: 0,
            },
        };
        let mut ledger = BoxLedger7::new();
        let mut witness_ops = 0u64;
        for _ in 0..7 {
            let mut original = enum_init7(&layout, &mut ledger, 2).unwrap();
            witness_ops += 1;
            let mut copy = enum_copy7(&mut ledger, &original).unwrap();
            witness_ops += 1;
            enum_destroy7(&mut ledger, &mut copy);
            witness_ops += 1;
            enum_destroy7(&mut ledger, &mut original);
        }
        assert_eq!(witness_ops, 21);
        assert_eq!(ledger.allocated, 7);
        assert_eq!(ledger.deallocated, 7);

        // 21 fixup applications: one 4K page carrying a
        // chain of 21 rebases.
        let report = validate_starts6(0x1000, 1, &[0]).unwrap();
        let mut page = vec![0u8; 0x1000];
        for i in 0..21usize {
            let next = if i < 20 { 1u64 } else { 0 };
            let word = (0x1000 + (i as u64) * 8) | (next << 51);
            page[i * 8..i * 8 + 8].copy_from_slice(&word.to_le_bytes());
        }
        let applied = apply_chains6(
            &report,
            &mut page,
            0x4000,
            &[],
            &|_, _| None,
            &PtrauthPolicy::permissive(),
        )
        .unwrap();
        let fixups = applied.rebased as u64;
        assert_eq!(fixups, 21);

        assert_eq!((deliveries + resolutions + witness_ops + fixups) / 2, 42);
    }

    #[test]
    fn entitlements_tasks_buckets_identities_return_42() {
        use app_environment::round6::{BgConditions6, BgScheduler6, BgTaskRequest6};
        use health_ml::round6::collect_statistics6;
        use health_ml::types::HKUnit;
        use health_ml::{HKHealthStore, HKQuantitySample, HKQuantityType};
        use ipa_loader::extensions::Entitlements;
        use ipa_loader::round6::merge_entitlements6;
        use macho_loader::round6::{encode_der_entitlements6, parse_der_entitlements6, DerValue6};
        use swiftui::round6::diff_for_each6;

        // 21 entitlement entries: a profile granting 21
        // keys, a binary claiming all 21 in DER form, every
        // claim covered by the merge.
        let mut profile_plist = String::from("<plist><dict>");
        let mut binary_entries: Vec<(String, DerValue6)> = Vec::new();
        for i in 0..21 {
            profile_plist.push_str(&format!(
                "<key>com.example.entitlement-{i}</key><string>value-{i}</string>"
            ));
            binary_entries.push((
                format!("com.example.entitlement-{i}"),
                DerValue6::Text(format!("value-{i}")),
            ));
        }
        profile_plist.push_str("</dict></plist>");
        let profile = Entitlements::parse(&profile_plist).unwrap();
        let binary =
            parse_der_entitlements6(&encode_der_entitlements6(&binary_entries)).unwrap();
        let merged = merge_entitlements6(&profile, &binary);
        let entitlements = merged.granted.len() as u64;
        assert_eq!(entitlements, 21);
        assert!(merged.excess.is_empty());

        // 21 scheduled tasks: 21 registered identifiers,
        // 21 submissions, all due and launched.
        let mut scheduler = BgScheduler6::new();
        for i in 0..21 {
            let id = format!("com.example.task-{i}");
            assert!(scheduler.register6(&id));
            scheduler
                .submit6(BgTaskRequest6::app_refresh(&id, 1_000 + i as i64))
                .unwrap();
        }
        let report = scheduler.run_due6(2_000, &BgConditions6::all());
        let tasks = report.launched.len() as u64;
        assert_eq!(tasks, 21);
        assert_eq!(scheduler.launched_count6(), 21);

        // 21 statistics buckets: one step sample in each
        // of 21 hourly anchored buckets.
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        for i in 0..21i64 {
            store
                .save_sample(
                    HKQuantitySample::new(
                        HKQuantityType::StepCount,
                        100.0 + i as f64,
                        "count",
                        i * 3600 + 60,
                        i * 3600 + 120,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        let collection = collect_statistics6(
            &store,
            HKQuantityType::StepCount,
            HKUnit::Count,
            0,
            3600,
            0,
            21 * 3600,
        )
        .unwrap();
        let buckets = collection
            .buckets
            .iter()
            .filter(|b| b.count == 1)
            .count() as u64;
        assert_eq!(buckets, 21);
        assert_eq!(collection.total_count6(), 21);

        // 21 view identities: a ForEach update that keeps
        // all 21 ids, reversing their order, so every
        // identity survives as kept or moved.
        let old_ids: Vec<String> = (0..21).map(|i| format!("row-{i}")).collect();
        let new_ids: Vec<String> = old_ids.iter().rev().cloned().collect();
        let diff = diff_for_each6(&old_ids, &new_ids).unwrap();
        let identities = diff.surviving_count6() as u64;
        assert_eq!(identities, 21);
        assert!(diff.inserted.is_empty());
        assert!(diff.deleted.is_empty());

        assert_eq!((entitlements + tasks + buckets + identities) / 2, 42);
    }

    #[test]
    fn qpack_messages_inserts_pressure_return_42() {
        use diagnostics::round4::PressureLevel4;
        use diagnostics::round6::{PressureAction6, PressureEscalator6};
        use networking::round6::HeaderField6;
        use networking::round7::{QpackDecoder7, QpackDecode7, QpackEncoder7};
        use persistence::round7::{import_graph7, ImportRow7, LinkTarget7};
        use persistence::{
            Attribute, AttributeType, DeleteRule, Entity, ManagedObjectContext,
            ManagedObjectModel, Relationship, Value,
        };
        use std::collections::HashMap;
        use webkit::round7::{
            clone_graphs_equal7, deserialize_clone7, serialize_clone7, CloneBuilder7, CloneNode7,
        };

        // 21 QPACK entries: 21 fields inserted into the
        // encoder's dynamic table, replayed into the
        // decoder, then referenced by one field section
        // that decodes back to all 21.
        let mut encoder = QpackEncoder7::new(4096, 100);
        let mut decoder = QpackDecoder7::new(4096, 100);
        let mut encoder_stream = encoder.set_capacity(4096).unwrap();
        let mut fields: Vec<HeaderField6> = Vec::new();
        for i in 0..21 {
            let field = HeaderField6::new(&format!("x-field-{i}"), &format!("value-{i}"));
            encoder_stream.extend(encoder.insert(field.clone()).unwrap());
            fields.push(field);
        }
        let increments = decoder.process_encoder_stream(&encoder_stream).unwrap();
        encoder.process_decoder_stream(&increments).unwrap();
        let qpack_entries = decoder.table().insert_count();
        assert_eq!(qpack_entries, 21);
        let section = encoder.encode_section(0, &fields);
        match decoder.decode_section(0, &section.section).unwrap() {
            QpackDecode7::Decoded(decoded) => assert_eq!(decoded, fields),
            other => panic!("expected decoded section, got {other:?}"),
        }

        // 21 bridge messages: 21 structured-clone
        // message graphs serialized and deserialized,
        // each comparing equal to what was sent.
        let mut messages = 0u64;
        for i in 0..21u32 {
            let mut builder = CloneBuilder7::new();
            let seq = builder.add(CloneNode7::Number(i as f64));
            let text = builder.add(CloneNode7::Str(format!("message-{i}")));
            let payload = builder.add(CloneNode7::Bytes(vec![i as u8, 0xff, 0x00]));
            let root = builder.add(CloneNode7::Object(vec![
                ("seq".to_string(), seq),
                ("text".to_string(), text),
                ("payload".to_string(), payload),
            ]));
            let graph = builder.build(root);
            let wire = serialize_clone7(&graph).unwrap();
            let received = deserialize_clone7(&wire).unwrap();
            assert!(clone_graphs_equal7(&graph, &received));
            messages += 1;
        }
        assert_eq!(messages, 21);

        // 21 batch inserts: one graph import of 7
        // authors and 14 books linked to them by
        // temporary keys.
        let model = ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Author".to_string(),
                    attributes: vec![Attribute {
                        name: "name".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    }],
                    relationships: vec![Relationship {
                        name: "books".to_string(),
                        target_entity: "Book".to_string(),
                        to_many: true,
                        inverse: Some("author".to_string()),
                        delete_rule: DeleteRule::Nullify,
                    }],
                },
                Entity {
                    name: "Book".to_string(),
                    attributes: vec![Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    }],
                    relationships: vec![Relationship {
                        name: "author".to_string(),
                        target_entity: "Author".to_string(),
                        to_many: false,
                        inverse: Some("books".to_string()),
                        delete_rule: DeleteRule::Nullify,
                    }],
                },
            ],
        };
        let mut ctx = ManagedObjectContext::new(model);
        let mut rows: Vec<ImportRow7> = Vec::new();
        for i in 0..7 {
            rows.push(ImportRow7::new(
                &format!("author-{i}"),
                "Author",
                HashMap::from([(
                    "name".to_string(),
                    Value::String(format!("Author {i}")),
                )]),
            ));
        }
        for i in 0..14 {
            rows.push(
                ImportRow7::new(
                    &format!("book-{i}"),
                    "Book",
                    HashMap::from([(
                        "title".to_string(),
                        Value::String(format!("Book {i}")),
                    )]),
                )
                .link(
                    "author",
                    vec![LinkTarget7::Temp(format!("author-{}", i % 7))],
                ),
            );
        }
        let report = import_graph7(&mut ctx, rows).unwrap();
        let inserts = report.inserted as u64;
        assert_eq!(inserts, 21);
        assert_eq!(report.links_made, 14);
        assert_eq!(report.id_map.len(), 21);

        // 21 pressure events: 21 warning posts spaced
        // past the coalesce window, each delivered as
        // its own event driving a purge.
        let mut escalator = PressureEscalator6::new(50, 3, 1_000, 500);
        escalator.resident_mut().add_resident("images", 1_000);
        escalator.resident_mut().add_purgeable("images", 100, true);
        let mut purges = 0u64;
        for i in 0..21u64 {
            escalator.post(PressureLevel4::Warning, i * 100);
            for action in escalator.poll(i * 100 + 50) {
                if matches!(action, PressureAction6::Purge { .. }) {
                    purges += 1;
                }
            }
        }
        let pressure_events = escalator.delivered_events();
        assert_eq!(pressure_events, 21);
        assert_eq!(purges, 21);

        assert_eq!((qpack_entries + messages + inserts + pressure_events) / 2, 42);
    }

    #[test]
    fn pdf_replicator_arguments_metadata_returns_42() {
        // 21 PDF operators: a content stream with graphics
        // state, path painting, text, an XObject, and a
        // shading, validated operator by operator.
        let stream = b"q 1 0 0 1 10 20 cm /GS0 gs 1 0 0 rg 0 0 100 50 re W n \
            10 10 m 90 10 l 90 40 l h f BT /F1 12 Tf 10 20 Td (Hi) Tj \
            [(A) -10 (B)] TJ ET /Im1 Do /Sh1 sh Q";
        let parsed = coregraphics::round8::parse_pdf_content_stream8(stream).unwrap();
        let pdf_operators = parsed.operations.len() as u64;
        assert_eq!(pdf_operators, 21);
        assert_eq!(parsed.stats.painting_ops, 2);
        assert_eq!(parsed.stats.text_show_ops, 2);
        assert_eq!(parsed.stats.xobject_ops, 1);

        // 21 replicated instances: a replicator plan with 21
        // delayed, translated instances.
        let layer = coreanimation::CALayer::new(
            coreanimation::LayerId(1),
            "src",
            coregraphics::CGRect::new(0.0, 0.0, 10.0, 10.0),
        );
        let mut replicator = coreanimation::CAReplicatorLayer::new(layer);
        replicator.set_instance_count(21).unwrap();
        replicator.instance_delay = 0.05;
        replicator.instance_transform = coreanimation::translation_transform(4.0, 0.0);
        let plan = coreanimation::round7::plan_replicator7(&replicator, 1.0).unwrap();
        let replicated = plan.instances.len() as u64;
        assert_eq!(replicated, 21);
        assert_eq!(plan.instances[20].frame.x(), 80.0);
        assert_eq!(plan.active_at7(0.55).len(), 12);

        // 21 argument entries: 10 buffers, 8 textures, and 3
        // samplers bound in a tier-2 argument buffer.
        let mut fields = Vec::new();
        for i in 0..10 {
            fields.push((
                format!("buf{i}"),
                metal_compat::round8::FieldKind8::Buffer { length: 256 },
            ));
        }
        for i in 0..8 {
            fields.push((format!("tex{i}"), metal_compat::round8::FieldKind8::Texture));
        }
        for i in 0..3 {
            fields.push((format!("sam{i}"), metal_compat::round8::FieldKind8::Sampler));
        }
        let schema = metal_compat::round8::Schema8::new(fields).unwrap();
        let mut arguments = metal_compat::round8::ArgumentBuffer8::new(
            metal_compat::round6::ArgumentTier6::Tier2,
            schema,
        )
        .unwrap();
        for i in 0..10 {
            arguments
                .set_field8(
                    &format!("buf{i}"),
                    metal_compat::round8::Value8::Buffer { id: 100 + i, offset: 16 * i, length: 64 },
                )
                .unwrap();
        }
        for i in 0..8 {
            arguments
                .set_field8(&format!("tex{i}"), metal_compat::round8::Value8::Texture { id: 200 + i })
                .unwrap();
        }
        for i in 0..3 {
            arguments
                .set_field8(&format!("sam{i}"), metal_compat::round8::Value8::Sampler { id: 300 + i })
                .unwrap();
        }
        let argument_entries = arguments.entry_count8() as u64;
        assert_eq!(argument_entries, 21);
        assert_eq!(arguments.collect_resources8().len(), 21);

        // 21 metadata groups: 21 separated timed samples,
        // each its own group.
        let samples: Vec<avfoundation::round7::MetadataSample7> = (0..21)
            .map(|i| avfoundation::round7::MetadataSample7 {
                pts: i as f64 * 2.0,
                duration: 1.0,
                payload: avfoundation::round7::encode_metadata_entry7(
                    "idx",
                    "eng",
                    &avfoundation::round7::MetadataValue7::Integer(i),
                ),
            })
            .collect();
        let groups = avfoundation::round7::extract_metadata_groups7(&samples).unwrap();
        let metadata_groups = groups.len() as u64;
        assert_eq!(metadata_groups, 21);
        assert_eq!(groups[20].entries[0].value, avfoundation::round7::MetadataValue7::Integer(20));

        assert_eq!((pdf_operators + replicated + argument_entries + metadata_groups) / 2, 42);
    }

    #[test]
    fn kevent64_forwarding_witnesses_tries_return_42() {
        use darwin_kernel::events::{EV_ADD, EVFILT_TIMER};
        use darwin_kernel::round8::Kevent64Batch8;
        use darwin_kernel::round8::Kevent64;
        use dyld_compat::round4::ReexportTrieBuilder4;
        use dyld_compat::round7::{Resolution7, ResolverImage7, TrieResolver7};
        use objc_runtime::round7::{ChainOutcome7, ForwardChain7};
        use objc_runtime::{ObjCMethod, ObjCRuntime};
        use swift_runtime::round8::{
            build_pwt8, pwt_layout8, ProtocolDesc8, PwtProvided8, Requirement8,
        };

        // 21 kevent64 events: 21 timers with periods
        // 1..=21 ms, all delivered at 21 ms through the
        // kevent64 layer.
        let mut batch = Kevent64Batch8::new();
        let changes: Vec<Kevent64> = (1..=21u64)
            .map(|id| Kevent64 {
                ident: id,
                filter: EVFILT_TIMER,
                flags: EV_ADD,
                fflags: 0,
                data: id as i64,
                udata: 0,
                ext: [id, 0],
            })
            .collect();
        let out = batch
            .kevent64_8(&changes, 64, 0, 0, &|_| false, &|_| false)
            .unwrap();
        assert!(out.is_empty());
        let out = batch
            .kevent64_8(&[], 64, 0, 21_000_000, &|_| false, &|_| false)
            .unwrap();
        let kevent64_events = out.len() as u64;
        assert_eq!(kevent64_events, 21);
        assert!(out.iter().all(|e| e.ext[0] == e.ident));

        // 21 forwarded messages: 7 selectors forwarded
        // through a target provider on each of 3 proxy
        // classes.
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Real90", None);
        for i in 0..7u64 {
            runtime
                .add_method(
                    "Real90",
                    ObjCMethod {
                        name: format!("f{i}"),
                        types: "v@:".to_string(),
                        imp: 0x2000 + i,
                        sel_ptr: 0,
                    },
                )
                .unwrap();
        }
        let mut chain = ForwardChain7::new();
        let mut forwarded = 0u64;
        for proxy in ["ProxyA90", "ProxyB90", "ProxyC90"] {
            runtime.register_class(proxy, None);
            chain.register_target_provider7(
                proxy,
                Box::new(|_| Some(("Real90".to_string(), 90))),
            );
            for i in 0..7u64 {
                let (outcome, trace) = chain
                    .dispatch7(&mut runtime, proxy, 1, &format!("f{i}"), vec![])
                    .unwrap();
                assert_eq!(trace.outcome, "target");
                match outcome {
                    ChainOutcome7::Method { method, .. } => {
                        assert_eq!(method.imp, 0x2000 + i);
                    }
                    other => panic!("expected method, got {other:?}"),
                }
                forwarded += 1;
            }
        }
        assert_eq!(forwarded, 21);
        assert_eq!(chain.stats().target_redirects, 21);

        // 21 witness entries: a protocol with 7 associated
        // types, 7 associated conformances, and 7 methods
        // builds a table whose 21 requirement witnesses
        // all read back.
        let mut requirements = Vec::new();
        let mut provided = PwtProvided8::default();
        for i in 0..7 {
            requirements.push(Requirement8::AssociatedType {
                name: format!("T{i}"),
            });
            provided.assoc_types.insert(format!("T{i}"), 0x100 + i);
        }
        for i in 0..7 {
            requirements.push(Requirement8::AssociatedConformance {
                assoc_type: format!("T{i}"),
                protocol: "Equatable".to_string(),
            });
            provided
                .assoc_confs
                .insert((format!("T{i}"), "Equatable".to_string()), 0x200 + i);
        }
        for i in 0..7 {
            requirements.push(Requirement8::Method {
                name: format!("m{i}()"),
            });
            provided.methods.insert(format!("m{i}()"), 0x300 + i);
        }
        let desc = ProtocolDesc8 {
            name: "Wide90".to_string(),
            requirements,
        };
        assert_eq!(pwt_layout8(&desc).word_count, 22);
        let pwt = build_pwt8(&desc, 0xD0, &provided).unwrap();
        let mut witness_entries = 0u64;
        for index in 0..21 {
            let (_, word) = pwt.witness8(index).unwrap();
            assert_ne!(word, 0);
            witness_entries += 1;
        }
        assert_eq!(witness_entries, 21);

        // 21 trie resolutions: 21 symbols defined in C,
        // reexported by B, resolved from A through two
        // ordinal hops each.
        let mut c_builder = ReexportTrieBuilder4::new();
        let mut b_builder = ReexportTrieBuilder4::new();
        let mut a_builder = ReexportTrieBuilder4::new();
        for i in 0..21u64 {
            c_builder.add(&format!("_s{i}"), 0, 0x9000 + i);
            b_builder.add_reexport(&format!("_s{i}"), 1, "");
            a_builder.add_reexport(&format!("_s{i}"), 1, "");
        }
        let resolver = TrieResolver7::new(vec![
            ResolverImage7 {
                name: "A90".to_string(),
                trie: a_builder.build(),
                deps: vec![1],
            },
            ResolverImage7 {
                name: "B90".to_string(),
                trie: b_builder.build(),
                deps: vec![2],
            },
            ResolverImage7 {
                name: "C90".to_string(),
                trie: c_builder.build(),
                deps: vec![],
            },
        ]);
        let mut trie_resolutions = 0u64;
        for i in 0..21u64 {
            let resolved = resolver.resolve7(0, &format!("_s{i}"), false).unwrap();
            assert_eq!(
                resolved.resolution,
                Resolution7::Definition {
                    image: 2,
                    address: 0x9000 + i,
                    weak: false
                }
            );
            assert_eq!(resolved.hops.len(), 3);
            trie_resolutions += 1;
        }
        assert_eq!(trie_resolutions, 21);

        assert_eq!(
            (kevent64_events + forwarded + witness_entries + trie_resolutions) / 2,
            42
        );
    }

    /// Milestone 91 integration proof: 21 parsed symbols
    /// + 21 authorization transitions + 21 fetch change
    /// entries + 21 gesture events = 84, halved to 42.
    #[test]
    fn symbols_authorizations_changes_gestures_return_42() {
        use app_environment::round7::{
            NotificationAuthorization7, NotificationOptions7, NotificationStatus7,
            PromptOutcome7,
        };
        use macho_loader::round7::{parse_symbol_table7, SymbolKind7};
        use macho_parser::{MachOParser, Parser};
        use photos::round4::AssetFingerprint4;
        use photos::round7::{apply_change_details7, change_details7};
        use photos::{MediaSubtype, MediaType};
        use swiftui::round7::{
            GestureArena7, GestureState7, Recognizer7, RecognizerKind7, TouchEvent7,
            TouchPhase7,
        };

        // 21 symbols: 7 defined, 7 undefined, 7 stab debug
        // entries in one LC_SYMTAB.
        let mut entries: Vec<(String, u8, u8, u16, u64)> = Vec::new();
        for i in 0..7u64 {
            entries.push((format!("_defined{i}"), 0x0e | 0x01, 1, 0, 0x1000 + i * 16));
        }
        for i in 0..7u64 {
            entries.push((format!("_undef{i}"), 0x00 | 0x01, 0, 0, 0));
        }
        for (i, stab) in [0x20u8, 0x24, 0x26, 0x28, 0x2e, 0x4e, 0x44].iter().enumerate() {
            entries.push((format!("_stab{i}"), *stab, 1, 0, 0x2000 + i as u64));
        }
        let mut strings: Vec<u8> = vec![0];
        let mut offsets: Vec<u32> = Vec::new();
        for (name, ..) in &entries {
            offsets.push(strings.len() as u32);
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
        }
        // Header + LC_SYMTAB + LC_SEGMENT_64 with 1 section.
        let symtab_cmdsize = 24u32;
        let segment_cmdsize = 72 + 80u32;
        let sizeofcmds = symtab_cmdsize + segment_cmdsize;
        let symoff = 32 + sizeofcmds as usize;
        let stroff = symoff + entries.len() * 16;
        let mut bytes: Vec<u8> = Vec::new();
        let push32 = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        push32(&mut bytes, 0xfeed_facf);
        push32(&mut bytes, 0x0100_000c);
        push32(&mut bytes, 0);
        push32(&mut bytes, 2);
        push32(&mut bytes, 2);
        push32(&mut bytes, sizeofcmds);
        push32(&mut bytes, 0);
        push32(&mut bytes, 0);
        push32(&mut bytes, 0x2);
        push32(&mut bytes, symtab_cmdsize);
        push32(&mut bytes, symoff as u32);
        push32(&mut bytes, entries.len() as u32);
        push32(&mut bytes, stroff as u32);
        push32(&mut bytes, strings.len() as u32);
        push32(&mut bytes, 0x19);
        push32(&mut bytes, segment_cmdsize);
        let mut segname = [0u8; 16];
        segname[..6].copy_from_slice(b"__TEXT");
        bytes.extend_from_slice(&segname);
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&0x4000u64.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        push32(&mut bytes, 5);
        push32(&mut bytes, 5);
        push32(&mut bytes, 1);
        push32(&mut bytes, 0);
        let mut sectname = [0u8; 16];
        sectname[..6].copy_from_slice(b"__text");
        bytes.extend_from_slice(&sectname);
        bytes.extend_from_slice(&segname);
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        push32(&mut bytes, 0);
        push32(&mut bytes, 0);
        push32(&mut bytes, 0);
        push32(&mut bytes, 0);
        push32(&mut bytes, 0);
        push32(&mut bytes, 0);
        push32(&mut bytes, 0);
        push32(&mut bytes, 0);
        for (index, (_, n_type, n_sect, n_desc, n_value)) in entries.iter().enumerate() {
            push32(&mut bytes, offsets[index]);
            bytes.push(*n_type);
            bytes.push(*n_sect);
            bytes.extend_from_slice(&n_desc.to_le_bytes());
            bytes.extend_from_slice(&n_value.to_le_bytes());
        }
        bytes.extend_from_slice(&strings);
        let image = Parser::parse(&bytes).unwrap();
        let table = parse_symbol_table7(&bytes, &image).unwrap();
        assert_eq!(table.entries.len(), 21);
        assert_eq!(table.defined_count7(), 7);
        assert_eq!(table.stab_count7(), 7);
        assert_eq!(
            table.lookup7("_defined3").unwrap().kind,
            SymbolKind7::Section
        );
        let symbols = table.entries.len() as u64;
        assert_eq!(symbols, 21);

        // 21 authorization transitions: 7 centers each
        // grant provisionally, upgrade, and revoke.
        let mut transitions = 0u64;
        for _ in 0..7 {
            let mut center = NotificationAuthorization7::new(false);
            assert_eq!(
                center.request7(
                    NotificationOptions7::provisional_only(),
                    PromptOutcome7::Deny,
                    100
                ),
                NotificationStatus7::Provisional
            );
            assert!(center.upgrade_from_provisional7(PromptOutcome7::GrantFull, 200));
            assert_eq!(center.status(), NotificationStatus7::Authorized);
            center.revoke7(300);
            assert_eq!(center.status(), NotificationStatus7::Denied);
            transitions += center.transitions().len() as u64;
        }
        assert_eq!(transitions, 21);

        // 21 change entries: 5 removed, 5 inserted,
        // 5 changed, 6 moved, reconstructing the after
        // order exactly.
        let fingerprint = |id: u64, favorite: bool| AssetFingerprint4 {
            id,
            media_type: MediaType::Image,
            media_subtype: MediaSubtype::None,
            width: 100,
            height: 100,
            creation_date_bits: (id as f64).to_bits(),
            is_favorite: favorite,
            is_hidden: false,
            image_checksum: id * 7,
        };
        let before: Vec<AssetFingerprint4> =
            (1..=30u64).map(|id| fingerprint(id, false)).collect();
        let mut after: Vec<AssetFingerprint4> = Vec::new();
        for id in 1..=5u64 {
            after.push(fingerprint(id, true));
        }
        for id in 12..=25u64 {
            after.push(fingerprint(id, false));
        }
        for id in 101..=105u64 {
            after.push(fingerprint(id, false));
        }
        for id in 6..=11u64 {
            after.push(fingerprint(id, false));
        }
        let details = change_details7(&before, &after, true);
        assert!(details.has_incremental_changes);
        assert_eq!(details.removed_indexes.len(), 5);
        assert_eq!(details.inserted_indexes.len(), 5);
        assert_eq!(details.changed_indexes.len(), 5);
        assert_eq!(details.moves.len(), 6);
        let before_ids: Vec<u64> = before.iter().map(|f| f.id).collect();
        let after_ids: Vec<u64> = after.iter().map(|f| f.id).collect();
        assert_eq!(
            apply_change_details7(&before_ids, &after_ids, &details),
            after_ids
        );
        let changes = details.total_entries7() as u64;
        assert_eq!(changes, 21);

        // 21 gesture events: 7 drag sequences, each
        // Began + Changed + Ended.
        let mut gesture_events = 0u64;
        for _ in 0..7 {
            let mut arena = GestureArena7::new(vec![Recognizer7::new(
                "drag",
                RecognizerKind7::Drag { min_distance: 10.0 },
            )]);
            let mut states = Vec::new();
            for touch in [
                TouchEvent7::new(0, TouchPhase7::Began, 0.0, 0.0),
                TouchEvent7::new(16, TouchPhase7::Moved, 20.0, 0.0),
                TouchEvent7::new(32, TouchPhase7::Moved, 30.0, 0.0),
                TouchEvent7::new(48, TouchPhase7::Ended, 30.0, 0.0),
            ] {
                states.extend(arena.process7(touch).into_iter().map(|e| e.state));
            }
            assert_eq!(
                states,
                vec![
                    GestureState7::Began,
                    GestureState7::Changed,
                    GestureState7::Ended
                ]
            );
            gesture_events += states.len() as u64;
        }
        assert_eq!(gesture_events, 21);

        assert_eq!((symbols + transitions + changes + gesture_events) / 2, 42);
    }

    #[test]
    fn priorities_scopes_retries_frames_return_42() {
        use combine::round4::{Demand4, Event4};
        use combine::round8::{BackoffPolicy8, RetryAction8, RetryBackoff8};
        use diagnostics::round7::{
            format_frame7, BinaryImage7, CrashSymbolicator7, Dsym7, SymbolEntry7,
        };
        use diagnostics::{CrashReport, StackFrame};
        use networking::round8::{
            decode_priority_frame8, encode_priority_frame8, PriorityManager8, PriorityUpdate8,
        };
        use webkit::round8::ServiceWorkerRegistry8;

        // 21 priority updates: seven streams open under
        // the root, seven move under stream 3, seven move
        // back to the root with a new weight.
        let mut manager = PriorityManager8::new();
        let streams = [3u32, 5, 7, 9, 11, 13, 15];
        for id in streams {
            manager
                .apply_update8(&PriorityUpdate8 {
                    stream_id: id,
                    dependency: 0,
                    weight: 16,
                    exclusive: false,
                })
                .unwrap();
        }
        for id in [5u32, 7, 9, 11, 13, 15, 17] {
            manager
                .apply_update8(&PriorityUpdate8 {
                    stream_id: id,
                    dependency: 3,
                    weight: 32,
                    exclusive: false,
                })
                .unwrap();
        }
        assert_eq!(manager.parent8(17), Some(3));
        for id in streams {
            manager
                .apply_update8(&PriorityUpdate8 {
                    stream_id: id,
                    dependency: 0,
                    weight: 64,
                    exclusive: false,
                })
                .unwrap();
        }
        let priority_updates = manager.applied_updates8();
        assert_eq!(priority_updates, 21);
        assert_eq!(manager.generation8(), 21);
        assert_eq!(manager.weight8(3), Some(64));
        let frame = encode_priority_frame8(&PriorityUpdate8 {
            stream_id: 3,
            dependency: 0,
            weight: 64,
            exclusive: false,
        })
        .unwrap();
        assert_eq!(decode_priority_frame8(&frame).unwrap().stream_id, 3);
        manager.activate_stream8(3).unwrap();
        manager.set_pending8(3, 100).unwrap();
        assert_eq!(manager.allocation8(40), vec![(3, 40)]);

        // 21 scope matches: seven admin pages, seven app
        // pages, seven other pages, each matched to the
        // longest active scope.
        let mut registry = ServiceWorkerRegistry8::new();
        registry
            .register8("https://example.com/sw.js", None, None, 1)
            .unwrap();
        registry
            .register8("https://example.com/app/sw.js", None, None, 2)
            .unwrap();
        registry
            .register8("https://example.com/app/admin/sw.js", None, None, 3)
            .unwrap();
        let mut scope_matches = 0u64;
        for i in 0..7 {
            let admin = registry
                .match_scope8(&format!("https://example.com/app/admin/page{i}"))
                .unwrap();
            assert_eq!(admin.scope, "https://example.com/app/admin/");
            let app = registry
                .match_scope8(&format!("https://example.com/app/page{i}"))
                .unwrap();
            assert_eq!(app.scope, "https://example.com/app/");
            let root = registry
                .match_scope8(&format!("https://example.com/other{i}"))
                .unwrap();
            assert_eq!(root.scope, "https://example.com/");
            scope_matches += 3;
        }
        assert_eq!(scope_matches, 21);
        assert_eq!(registry.scope_matches8(), 21);

        // 21 retry attempts: twenty retryable failures
        // each schedule the next attempt 10 ms later, and
        // the twenty-first attempt succeeds.
        let policy = BackoffPolicy8::new8(10, 1000, 10, 20, 0, 7, None);
        let mut retry: RetryBackoff8<u32, String> =
            RetryBackoff8::new8(policy, |_| true);
        retry.request8(Demand4::Unlimited);
        assert_eq!(retry.start8(0), RetryAction8::StartAttempt { attempt: 1 });
        let mut now = 0u64;
        for attempt in 1..=20u32 {
            let (events, action) =
                retry.push8(Event4::Failure("boom".to_string()), now);
            assert!(events.is_empty());
            assert_eq!(action, RetryAction8::None);
            assert_eq!(retry.next_retry_at8(), Some(now + 10));
            let (events, action) = retry.advance8(now + 10);
            assert!(events.is_empty());
            assert_eq!(
                action,
                RetryAction8::StartAttempt {
                    attempt: attempt + 1
                }
            );
            now += 10;
        }
        let retry_attempts = retry.attempts_started8() as u64;
        assert_eq!(retry_attempts, 21);
        assert_eq!(retry.retries_scheduled8(), 20);
        assert_eq!(retry.failures_seen8(), 20);
        let (events, _) = retry.push8(Event4::Value(42), now);
        assert_eq!(events, vec![Event4::Value(42)]);
        let (events, _) = retry.push8(Event4::Finished, now);
        assert_eq!(events, vec![Event4::Finished]);
        assert!(retry.is_done8());

        // 21 symbolicated frames: one image slid by
        // 0x4000, twenty-one symbols, every frame sixteen
        // bytes into its function.
        let uuid = [7u8; 16];
        let preferred = 0x1_0000_0000u64;
        let load = preferred + 0x4000;
        let mut symbolicator = CrashSymbolicator7::new7();
        symbolicator.add_image7(BinaryImage7::new7(
            "MyApp",
            uuid,
            preferred,
            load,
            0x1_0000,
            "arm64",
        ));
        let symbols: Vec<SymbolEntry7> = (0..21u64)
            .map(|i| {
                SymbolEntry7::new7(
                    preferred + i * 0x100,
                    0x80,
                    &format!("fn{i}"),
                    Some("main.m".to_string()),
                    Some(i as u32 + 1),
                )
            })
            .collect();
        symbolicator.add_dsym7(Dsym7::new7(uuid, "arm64", symbols));
        let frames: Vec<StackFrame> = (0..21u64)
            .map(|i| StackFrame::new(load + i * 0x100 + 0x10))
            .collect();
        let report = CrashReport::new("EXC_BAD_ACCESS", 1, frames);
        let symbolicated = symbolicator.symbolicate_report7(&report);
        assert_eq!(symbolicated.resolved, 21);
        assert_eq!(symbolicated.unresolved, 0);
        assert_eq!(symbolicated.top_symbol.as_deref(), Some("fn0"));
        assert!(format_frame7(&symbolicated.frames[3]).contains("fn3 + 16"));
        let symbolicated_frames = symbolicated.resolved as u64;
        assert_eq!(symbolicated_frames, 21);

        assert_eq!(
            (priority_updates + scope_matches + retry_attempts + symbolicated_frames) / 2,
            42
        );
    }

    #[test]
    fn xrefs_dashes_commands_variants_return_42() {
        use avfoundation::round6::{HlsMaster6, HlsVariant6};
        use avfoundation::round8::{AbrSelector8, BandwidthEstimator8, PickReason8};
        use coreanimation::round8::{dash_pattern8, DashAnimation8};
        use coregraphics::round9::{
            assemble_pdf9, validate_pdf9, AssemblyObject9, XrefEntry9,
        };
        use metal_compat::round7::{IndirectBindings7, IndirectCommand7, IndirectCommandBuffer7};
        use metal_compat::round9::{compact_icb9, execute_compacted9};

        // 21 xref entries: a catalog plus eighteen
        // compressed objects, object 0, and the object
        // stream itself.
        let mut objects = vec![AssemblyObject9 {
            number: 1,
            body: b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            compress: false,
        }];
        for number in 2..=19u32 {
            objects.push(AssemblyObject9 {
                number,
                body: format!("<< /Type /Page /Index {number} >>").into_bytes(),
                compress: true,
            });
        }
        let assembled = assemble_pdf9(&objects, 1, None, Some([9u8; 16])).unwrap();
        assert_eq!(assembled.compressed_objects, 18);
        let parsed = validate_pdf9(&assembled.bytes).unwrap();
        assert_eq!(parsed.root, 1);
        assert!(matches!(
            parsed.entries[&19],
            XrefEntry9::Compressed { index: 17, .. }
        ));
        let xref_entries = parsed.entries.len() as u64;
        assert_eq!(xref_entries, 21);
        assert_eq!(assembled.xref_entries as u64, 21);

        // 21 dash phases: a 0-to-10 phase animation sampled
        // every tenth of a second over two seconds.
        let pattern = dash_pattern8(&[6.0, 4.0]).unwrap();
        let animation = DashAnimation8 {
            from: 0.0,
            to: 10.0,
            duration: 2.0,
            autoreverses: false,
            repeat_count: 1.0,
            speed: 1.0,
        };
        let mut phases: Vec<f32> = Vec::new();
        for i in 0..21 {
            phases.push(animation.phase_at8(i as f64 * 0.1).unwrap());
        }
        assert_eq!(phases.len(), 21);
        assert_eq!(phases[0], 0.0);
        assert_eq!(phases[20], 10.0);
        let distinct = {
            let mut sorted = phases.clone();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
            sorted.dedup();
            sorted.len()
        };
        assert_eq!(distinct, 21);
        let sampled = animation.sample8(&pattern, 20.0, 1.0).unwrap();
        assert_eq!(sampled[0].start, 0.0);
        assert_eq!(sampled[0].end, 1.0);
        let dash_phases = phases.len() as u64;

        // 21 indirect commands encoded sparsely, compacted,
        // and executed with unchanged statistics.
        let mut buffer = IndirectCommandBuffer7::new(32).unwrap();
        for i in 0..21usize {
            buffer
                .encode(
                    i * 3 % 32,
                    IndirectCommand7::Draw {
                        vertex_start: 0,
                        vertex_count: 3,
                        instance_count: 1,
                        base_instance: 0,
                    },
                )
                .unwrap();
        }
        let compacted = compact_icb9(&buffer).unwrap();
        assert_eq!(compacted.kept, 21);
        assert_eq!(compacted.removed, 11);
        let bindings = IndirectBindings7 {
            vertex_buffer_bytes: 8192,
            vertex_stride: 16,
            index_buffer_bytes: 0,
            index_size: 2,
            max_threads_per_threadgroup: 256,
        };
        let stats = execute_compacted9(&buffer, &compacted, &bindings).unwrap();
        assert_eq!(stats.draws, 21);
        assert_eq!(stats.vertices, 63);
        let indirect_commands = compacted.kept as u64;

        // 21 variant picks: startup plus twenty decisions
        // under a rich estimate, climbing to the top
        // variant through the up-switch hysteresis.
        let variant = |bandwidth: u64, w: u32, h: u32| HlsVariant6 {
            bandwidth,
            average_bandwidth: None,
            resolution: Some((w, h)),
            codecs: "avc1.640028,mp4a.40.2".to_string(),
            uri: format!("v{bandwidth}.m3u8"),
            audio_group: None,
            frame_rate: None,
        };
        let master = HlsMaster6 {
            version: 6,
            variants: vec![
                variant(400_000, 640, 360),
                variant(1_000_000, 854, 480),
                variant(2_500_000, 1280, 720),
                variant(5_000_000, 1920, 1080),
            ],
            audio: Vec::new(),
        };
        let mut estimator = BandwidthEstimator8::new8(0.5).unwrap();
        estimator.record_segment8(2_500_000, 1.0).unwrap();
        let mut selector = AbrSelector8::new8(&master).unwrap();
        let first = selector.select8(estimator.estimate_bps8());
        assert_eq!(first.reason, PickReason8::Startup);
        let mut last = first;
        for _ in 0..20 {
            estimator.record_segment8(2_500_000, 1.0).unwrap();
            last = selector.select8(estimator.estimate_bps8());
        }
        assert_eq!(selector.picks, 21);
        assert_eq!(last.index, 3);
        let variant_picks = selector.picks;
        assert_eq!(variant_picks, 21);

        assert_eq!(
            (xref_entries + dash_phases + indirect_commands + variant_picks) / 2,
            42
        );
    }

    #[test]
    fn coalesced_promotions_specializations_walks_return_42() {
        use darwin_kernel::events::{Kevent, EV_ADD, EV_CLEAR, EVFILT_READ};
        use darwin_kernel::round9::coalesce_kevents9;
        use dyld_compat::round4::ReexportTrieBuilder4;
        use dyld_compat::round7::ResolverImage7;
        use dyld_compat::round8::audit_reexports8;
        use objc_runtime::round8::{MethodCache8, HOT_THRESHOLD8};
        use objc_runtime::{ObjCMethod, ObjCRuntime};
        use swift_runtime::round9::{SpecCache9, TypeArg9};

        // 21 coalesced events: 21 duplicate pairs merge
        // to 21 changelist entries.
        let mut changes = Vec::new();
        for i in 0..21u64 {
            changes.push(Kevent::new(100 + i, EVFILT_READ, EV_ADD));
            changes.push(Kevent::new(100 + i, EVFILT_READ, EV_ADD | EV_CLEAR));
        }
        let coalesced = coalesce_kevents9(&changes);
        assert_eq!(coalesced.events.len(), 21);
        assert_eq!(coalesced.stats.merged, 21);
        let coalesced_events = coalesced.events.len() as u64;

        // 21 cache promotions: 21 selectors each hit past
        // the hot threshold.
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Promo", None);
        for i in 0..21u64 {
            runtime
                .add_method(
                    "Promo",
                    ObjCMethod {
                        name: format!("p{i}"),
                        types: "v@:".to_string(),
                        imp: 0x1000 + i,
                        sel_ptr: 0x2000 + i,
                    },
                )
                .unwrap();
        }
        let mut cache = MethodCache8::new8();
        for i in 0..21 {
            for _ in 0..=HOT_THRESHOLD8 {
                let found = cache.lookup8(&runtime, "Promo", &format!("p{i}")).unwrap();
                assert_eq!(found.imp, 0x1000 + i as u64);
            }
        }
        assert_eq!(cache.stats8().promotions, 21);
        let cache_promotions = cache.stats8().promotions;

        // 21 specializations: 21 distinct witness-keyed
        // entries.
        let mut specs = SpecCache9::new9(64);
        for i in 0..21u64 {
            let (_, hit) = specs.specialize9(
                "generic",
                &[TypeArg9 {
                    nominal: "T".to_string(),
                    metadata: i,
                }],
                &[1000 + i],
            );
            assert!(!hit);
        }
        assert_eq!(specs.stats9().entries, 21);
        let specializations = specs.stats9().entries as u64;

        // 21 trie walks: 21 one-hop reexports resolve.
        let mut lib_builder = ReexportTrieBuilder4::new();
        let mut main_builder = ReexportTrieBuilder4::new();
        for i in 0..21 {
            lib_builder.add(&format!("_s{i}"), 0, 0x1000 + i as u64);
            main_builder.add_reexport(&format!("_s{i}"), 1, "");
        }
        let images = vec![
            ResolverImage7 {
                name: "main".to_string(),
                trie: main_builder.build(),
                deps: vec![1],
            },
            ResolverImage7 {
                name: "lib".to_string(),
                trie: lib_builder.build(),
                deps: vec![],
            },
        ];
        let audit = audit_reexports8(&images).unwrap();
        assert_eq!(audit.resolved, 21);
        assert_eq!(audit.total_hops, 21);
        assert!(audit.cycles.is_empty());
        assert!(audit.dangling.is_empty());
        let trie_walks = audit.resolved as u64;

        assert_eq!(
            (coalesced_events + cache_promotions + specializations + trie_walks) / 2,
            42
        );
    }

    #[test]
    fn starts_transfers_versions_detents_return_42() {
        use app_environment::round8::{
            BgDecision8, BgTransferScheduler8, Conditions8, TransferSpec8,
        };
        use macho_loader::round7::SymbolTable7;
        use macho_loader::round8::FunctionIndex8;
        use photos::round8::{select_resource_version8, versions_for_asset8, ResourceRequest8};
        use photos::{MediaSubtype, MediaType, PHAsset};
        use swiftui::round8::{Detent8, DetentSelector8, DragOutcome8};

        // 21 function starts: 21 starts each resolve to
        // themselves and contain a mid-function address.
        let base = 0x1_0000_0000u64;
        let starts: Vec<u64> = (0..21u64).map(|i| base + i * 0x100).collect();
        let symbols = SymbolTable7::default();
        let index = FunctionIndex8::from_parts8(base, starts.clone(), Vec::new(), &symbols, None);
        assert_eq!(index.resolved_start_count8(), 21);
        let mid: Vec<u64> = starts.iter().map(|s| s + 0x10).collect();
        assert_eq!(index.count_resolved8(&mid), 21);
        let function_starts = index.resolved_start_count8() as u64;

        // 21 transfers: 21 submitted downloads all start
        // across ticks under a concurrency cap of 4.
        let mut scheduler = BgTransferScheduler8::new(4);
        for i in 0..21 {
            scheduler
                .submit8(TransferSpec8::download(&format!("t{i}"), 1000), 0)
                .unwrap();
        }
        let mut now = 0i64;
        for _ in 0..20 {
            if scheduler.transfers_ever_started8() == 21 {
                break;
            }
            now += 1;
            let decisions = scheduler.tick8(Conditions8::good(now));
            for decision in decisions {
                if let BgDecision8::Started(id) = decision {
                    assert!(scheduler.progress8(&id, 1000, now).unwrap());
                }
            }
        }
        assert_eq!(scheduler.transfers_ever_started8(), 21);
        let transfers = scheduler.transfers_ever_started8() as u64;

        // 21 resource versions: 7 assets under display,
        // edit, and offline-export requests each select a
        // version.
        let mut selections = 0u64;
        for i in 0..7u64 {
            let asset = PHAsset {
                id: 100 + i,
                media_type: MediaType::Image,
                media_subtype: MediaSubtype::None,
                width: 4032,
                height: 3024,
                creation_date: 1_700_000_000.0 + i as f64,
                image: None,
                is_favorite: false,
                is_hidden: false,
            };
            let versions = versions_for_asset8(&asset, true, Some("editor"), true);
            for request in [
                ResourceRequest8::display8(),
                ResourceRequest8::edit8(Some("editor")),
                ResourceRequest8::export8().without_network8(),
            ] {
                let selection = select_resource_version8(&versions, &request).unwrap();
                assert!(selection.chosen.byte_size > 0);
                selections += 1;
            }
        }
        assert_eq!(selections, 21);
        let resource_versions = selections;

        // 21 detents: 21 selections land on a detent,
        // alternating programmatic selects and drags.
        let mut selector = DetentSelector8::new8(
            vec![Detent8::Fraction(0.25), Detent8::Medium, Detent8::Large],
            800.0,
            40.0,
        );
        let cycle = [Detent8::Medium, Detent8::Large, Detent8::Fraction(0.25)];
        for i in 0..21 {
            if i % 2 == 0 {
                assert!(selector.select8(cycle[i % 3]));
            } else {
                let height = cycle[i % 3].resolved_height8(800.0, 40.0);
                assert!(matches!(
                    selector.drag_to8(height, 0.0),
                    DragOutcome8::Selected(_)
                ));
            }
        }
        assert_eq!(selector.successful_selections8(), 21);
        assert!(!selector.is_dismissed8());
        let detents = selector.successful_selections8() as u64;

        assert_eq!(
            (function_starts + transfers + resource_versions + detents) / 2,
            42
        );
    }

    #[test]
    fn evictions_decisions_replays_samples_return_42() {
        use combine::round4::{Demand4, Event4};
        use combine::round9::ShareReplay9;
        use diagnostics::round8::{HangDetector8, MainSample8, ThreadState8};
        use networking::round6::HeaderField6;
        use networking::round7::QpackTable7;
        use networking::round9::{insert_guarded9, ReferenceTracker9};
        use webkit::round9::{NavAction9, NavPolicy9, NavType9};

        // 21 evictions: a 200-byte table holds five
        // 35-byte entries; each further guarded insert
        // evicts exactly the oldest entry.
        let mut table = QpackTable7::new(200);
        let tracker = ReferenceTracker9::new();
        let mut evictions = 0u64;
        for i in 0..26 {
            let plan = insert_guarded9(
                &mut table,
                &tracker,
                HeaderField6::new(&format!("n{i}"), "v"),
            )
            .unwrap();
            evictions += plan.steps.len() as u64;
        }
        assert_eq!(evictions, 21);
        assert_eq!(table.len(), 5);

        // 21 policy decisions: seven navigations through
        // each of three shapes.
        let mut policy = NavPolicy9::new();
        policy.cancel_hosts = vec!["blocked.example".to_string()];
        for i in 0..7 {
            let plain = NavAction9::new(
                &format!("https://site{i}.example/page"),
                NavType9::LinkActivated,
            );
            policy.decide9(&plain, false);
            let blocked = NavAction9::new("https://blocked.example/x", NavType9::LinkActivated);
            policy.decide9(&blocked, false);
            let external = NavAction9::new("mailto:a@b.example", NavType9::LinkActivated);
            policy.decide9(&external, false);
        }
        assert_eq!(policy.decisions9(), 21);
        let decisions = policy.decisions9() as u64;

        // 21 replays: 21 values flow to the first
        // subscriber, then a late subscriber replays
        // all 21 from the buffer.
        let mut share: ShareReplay9<i32, String> = ShareReplay9::new(21);
        let (first, _) = share.subscribe9();
        share.request9(first, Demand4::unlimited());
        for value in 0..21 {
            share.upstream9(Event4::Value(value));
        }
        let (late, _) = share.subscribe9();
        let replayed = share.request9(late, Demand4::unlimited());
        assert_eq!(replayed.len(), 21);
        assert_eq!(share.replayed_values9(), 21);
        let replays = share.replayed_values9();

        // 21 hang samples: 21 busy samples spanning
        // 300 ms close into one hang report.
        let mut detector = HangDetector8::new(250);
        for i in 0..21u64 {
            detector
                .sample8(MainSample8 {
                    at_ms: i * 15,
                    state: ThreadState8::Running,
                    top_frame: "spin".to_string(),
                })
                .unwrap();
        }
        let report = detector.finish8(400).unwrap();
        assert_eq!(report.samples, 21);
        let samples = report.samples as u64;

        assert_eq!((evictions + decisions + replays + samples) / 2, 42);
    }

    #[test]
    fn hints_samples_blocks_segments_return_42() {
        use avfoundation::round9::parse_ll_media9;
        use coreanimation::round9::{
            sample_tree9, AnimLayer9, LayerValues9,
        };
        use coregraphics::round10::{
            build_linearized10, decode_hint_stream10, parse_linearization10, LinearPage10,
        };
        use metal_compat::round10::{decode_bc_image10, BcFormat10};

        // 21 hint entries: a 21-page linearized PDF
        // decodes 21 page hint entries from its hint
        // stream.
        let pages: Vec<LinearPage10> = (0..21)
            .map(|i| LinearPage10 {
                content: format!("BT (page {i}) Tj ET").into_bytes(),
                shared_refs: vec![],
            })
            .collect();
        let pdf = build_linearized10(&pages, &[]).unwrap();
        let dict = parse_linearization10(&pdf).unwrap();
        let hint_bytes =
            &pdf[dict.hint_offset as usize..(dict.hint_offset + dict.hint_length) as usize];
        let physical = vec![2u32; 21];
        let (page_hints, _) = decode_hint_stream10(hint_bytes, &physical).unwrap();
        assert_eq!(page_hints.pages.len(), 21);
        let hint_entries = page_hints.pages.len() as u64;

        // 21 samples: sampling a 21-layer presentation
        // tree at one time yields 21 samples.
        let mut root = AnimLayer9::new(
            "root",
            (400.0, 400.0),
            LayerValues9::new(1.0, (0.0, 0.0), 1.0),
        );
        for i in 0..20 {
            root.children.push(AnimLayer9::new(
                &format!("child{i}"),
                (50.0, 50.0),
                LayerValues9::new(0.5, (10.0, 10.0), 1.0),
            ));
        }
        let samples = sample_tree9(&root, 0.0);
        assert_eq!(samples.len(), 21);
        let samples = samples.len() as u64;

        // 21 blocks: an 84x4 BC1 image decodes 21
        // blocks (84*4 pixels / 16 texels per block).
        let mut block = [0u8; 8];
        block[0..2].copy_from_slice(&0xF800u16.to_le_bytes());
        block[2..4].copy_from_slice(&0x001Fu16.to_le_bytes());
        let mut data = Vec::new();
        for _ in 0..21 {
            data.extend_from_slice(&block);
        }
        let pixels = decode_bc_image10(BcFormat10::Bc1, &data, 84, 4).unwrap();
        assert_eq!(pixels.len() / 16, 21);
        let blocks = (pixels.len() / 16) as u64;

        // 21 segments: a low-latency playlist with 21
        // segments parses to 21 segment entries.
        let mut playlist = String::from(
            "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PART-INF:PART-TARGET=1.0\n",
        );
        for i in 0..21 {
            playlist.push_str(&format!("#EXTINF:4.0,\nseg{i}.m4s\n"));
        }
        let media = parse_ll_media9(&playlist).unwrap();
        assert_eq!(media.segments.len(), 21);
        let segments = media.segments.len() as u64;

        assert_eq!((hint_entries + samples + blocks + segments) / 2, 42);
    }

    #[test]
    fn timeouts_tagged_conformances_binds_return_42() {
        use darwin_kernel::events::{Kevent, EV_ADD, EVFILT_READ};
        use darwin_kernel::round10::{WaitOutcome10, WaitQueue10};
        use dyld_compat::round9::{plan_binds9, Image9, Import9};
        use objc_runtime::round9::{decode_small_int9, encode_small_int9};
        use swift_runtime::round10::ConformanceCache10;

        // 21 timeouts: 21 zero-timeout waits on an empty
        // queue each expire.
        let mut queue = WaitQueue10::new();
        queue.apply_change10(&Kevent::new(1, EVFILT_READ, EV_ADD));
        let mut timeouts = 0u64;
        for _ in 0..21 {
            if queue.wait10(0, Some(0), 4) == WaitOutcome10::Timeout {
                timeouts += 1;
            }
        }
        assert_eq!(timeouts, 21);

        // 21 tagged pointers: 21 small integers encode and
        // decode back to themselves.
        let mut tagged = 0u64;
        for value in -10i64..=10 {
            let pointer = encode_small_int9(value).unwrap();
            assert_eq!(decode_small_int9(pointer), Some(value));
            tagged += 1;
        }
        assert_eq!(tagged, 21);

        // 21 conformances: 21 registered conformances each
        // look up to their witness table.
        let mut cache = ConformanceCache10::new();
        for i in 0..21u64 {
            cache.register10(i, 7, 1000 + i);
        }
        let mut conformances = 0u64;
        for i in 0..21u64 {
            assert_eq!(cache.lookup10(i, 7), Some(1000 + i));
            conformances += 1;
        }
        assert_eq!(conformances, 21);

        // 21 ordinal binds: 21 imports against one library
        // all bind.
        let exports: Vec<(String, u64)> = (0..21)
            .map(|i| (format!("sym{i}"), 0x2000 + i as u64 * 4))
            .collect();
        let images = vec![
            Image9::new("main", &[]),
            Image9 {
                name: "libA".into(),
                exports: exports.into_iter().collect(),
            },
        ];
        let imports: Vec<Import9> = (0..21)
            .map(|i| Import9 {
                name: format!("sym{i}"),
                ordinal: 1,
                weak: false,
                addend: 0,
            })
            .collect();
        let plan = plan_binds9(&images, 0, &imports);
        assert_eq!(plan.binds.len(), 21);
        assert!(plan.unresolved.is_empty());
        let binds = plan.binds.len() as u64;

        assert_eq!((timeouts + tagged + conformances + binds) / 2, 42);
    }

    #[test]
    fn notes_transitions_changes_preferences_return_42() {
        use app_environment::round9::{SceneCoordinator9, SceneEvent9, SceneFocusPolicy9};
        use app_environment::scenes::SceneRole;
        use macho_loader::round9::parse_notes9;
        use photos::round9::{CoalesceConfig9, Move9, ObserverHub9, RawChangeEvent9};
        use swiftui::round9::{
            evaluate_propagation9, Node9, Observer9, PreferenceReducer9, PropagationConfig9,
        };

        // 21 LC_NOTE commands, each with a one-byte payload.
        let note_count = 21usize;
        let payload_base = 32 + note_count * 40;
        let mut image = Vec::new();
        let push32 = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&value.to_le_bytes());
        let push64 = |out: &mut Vec<u8>, value: u64| out.extend_from_slice(&value.to_le_bytes());
        push32(&mut image, 0xfeed_facf);
        push32(&mut image, 0x0100_000c);
        push32(&mut image, 0);
        push32(&mut image, 6);
        push32(&mut image, note_count as u32);
        push32(&mut image, (note_count * 40) as u32);
        push32(&mut image, 0);
        push32(&mut image, 0);
        for index in 0..note_count {
            push32(&mut image, 0x31);
            push32(&mut image, 40);
            let owner = format!("note{index}");
            let mut owner_field = [0u8; 16];
            owner_field[..owner.len()].copy_from_slice(owner.as_bytes());
            image.extend_from_slice(&owner_field);
            push64(&mut image, (payload_base + index) as u64);
            push64(&mut image, 1);
        }
        image.extend((0..note_count).map(|index| index as u8));
        let note_report = parse_notes9(&image).expect("notes parse");
        assert!(note_report.is_clean9(), "{:?}", note_report.issues);
        let notes = note_report.notes.len() as u64;
        assert_eq!(notes, 21);
        assert_eq!(note_report.total_payload_bytes, 21);

        // Three scenes, seven accepted steps each.
        let mut coordinator = SceneCoordinator9::with_policy9(SceneFocusPolicy9::MultiWindow9);
        let steps = [
            SceneEvent9::Connect9,
            SceneEvent9::DidBecomeActive9,
            SceneEvent9::WillResignActive9,
            SceneEvent9::DidEnterBackground9,
            SceneEvent9::WillEnterForeground9,
            SceneEvent9::DidBecomeActive9,
            SceneEvent9::WillResignActive9,
        ];
        for _ in 0..3 {
            let scene = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
            for step in steps {
                coordinator.transition9(&scene, step).unwrap();
            }
        }
        let transitions = coordinator.accepted_transition_count9();
        assert_eq!(transitions, 21);
        assert_eq!(coordinator.refused_transition_count9(), 0);

        // A photo burst that coalesces to 21 net entries.
        let mut events = Vec::new();
        for id in 1..=12u64 {
            events.push(RawChangeEvent9::Inserted(id));
        }
        for id in 20..=24u64 {
            events.push(RawChangeEvent9::Removed(id));
        }
        for id in 30..=32u64 {
            events.push(RawChangeEvent9::Changed(id));
        }
        events.push(RawChangeEvent9::Moved(Move9 {
            id: 40,
            from_index: 0,
            to_index: 9,
        }));
        events.push(RawChangeEvent9::Inserted(99));
        events.push(RawChangeEvent9::Removed(99));
        events.push(RawChangeEvent9::Changed(1));
        let mut hub = ObserverHub9::new9(CoalesceConfig9::new9(250, 2_000));
        let observer = hub.register9();
        for (step, event) in events.iter().enumerate() {
            hub.ingest_event9(event, step as i64);
        }
        let delivery = hub.flush9(observer, 1_000).unwrap().unwrap();
        let changes = delivery.entry_count9() as u64;
        assert_eq!(changes, 21);
        assert_eq!(hub.total_delivered_entries9(), 21);

        // Three sections of seven preference emissions.
        let mut root = Node9::new9("root", "VStack");
        for section in 0..3 {
            let mut node = Node9::new9(&format!("Section{section}"), "VStack");
            for leaf in 0..7 {
                node = node.child9(
                    Node9::new9(&format!("Leaf{leaf}"), "Text")
                        .pref9("score", (section + 1) as f64),
                );
            }
            root = root.child9(node);
        }
        let config = PropagationConfig9::new9()
            .reducer9("score", PreferenceReducer9::Sum)
            .observer9(Observer9::new9("root").pref9("score"));
        let report = evaluate_propagation9(&root, &config);
        let preferences = report.preference_count9() as u64;
        assert_eq!(preferences, 21);
        assert_eq!(report.root_preference9("score"), Some(42.0));

        assert_eq!((notes + transitions + changes + preferences) / 2, 42);
    }

    #[test]
    fn updates_messages_throttles_intervals_return_42() {
        use combine::round10::Throttle10;
        use diagnostics::round9::SignpostAggregator9;
        use networking::round10::FlowControl10;
        use webkit::round10::{MessageBody10, ScriptMessageRouter10};

        // 21 window updates on one stream.
        let mut flow = FlowControl10::new();
        flow.open_stream10(1, 0, 16, false).unwrap();
        flow.send_data10(1, 65_535).unwrap();
        for _ in 0..21 {
            flow.window_update10(1, 100).unwrap();
            flow.window_update10(0, 100).unwrap();
            flow.send_data10(1, 100).unwrap();
        }
        let updates = flow.update_count10() / 2;
        assert_eq!(updates, 21);

        // 21 script messages delivered to one handler.
        let mut router = ScriptMessageRouter10::new();
        router.register10("bridge", "page", false, false).unwrap();
        for i in 0..21 {
            router
                .post_message10(
                    "bridge",
                    "page",
                    true,
                    &MessageBody10::Number(i as f64),
                    i,
                    100,
                )
                .unwrap();
        }
        let messages = router.delivered10("bridge");
        assert_eq!(messages, 21);

        // 21 throttled emissions across 21 windows.
        let mut throttle = Throttle10::new(100, false);
        throttle.request10(100);
        let mut throttles = 0u64;
        for window in 0..21i64 {
            let at = window * 100;
            if throttle.send10(window, at).is_some() {
                throttles += 1;
            }
            if throttle.tick10(at + 100).is_some() {
                throttles += 1;
            }
        }
        assert_eq!(throttles, 21);
        assert_eq!(throttle.emitted_count10(), 21);

        // 21 signpost intervals under one name.
        let mut signposts = SignpostAggregator9::new();
        for id in 0..21u64 {
            signposts.begin9("frame", "ui", id, 1000).unwrap();
            signposts.end9("frame", "ui", id, 1010).unwrap();
        }
        let intervals = signposts.stats9("frame", "ui").unwrap().count as u64;
        assert_eq!(intervals, 21);

        assert_eq!((updates + messages + throttles + intervals) / 2, 42);
    }

    #[test]
    fn structures_keyframes_blits_tracks_return_42() {
        use avfoundation::round10::{
            select_tracks10, MediaTrack10, SubtitleMode10, TrackKind10, TrackPrefs10,
        };
        use coreanimation::round10::{sample_keyframes10, KeyframePacing10};
        use coregraphics::round11::{validate_struct_tree11, StructElem11};
        use metal_compat::round11::plan_buffer_copy11;
        use std::collections::HashMap;

        // 21 structure entries: a Document with 20 paragraph
        // children validates to 21 elements.
        let mut doc = StructElem11::new11("Document");
        for i in 0..20u32 {
            doc = doc.elem11(StructElem11::new11("P").mcid11(0, i));
        }
        let report = validate_struct_tree11(&doc, &HashMap::new()).unwrap();
        assert_eq!(report.elements, 21);
        assert_eq!(report.mcids, 20);
        let structures = report.elements as u64;

        // 21 keyframes: sampling a 21-value linear keyframe
        // animation at each key time returns each value.
        let values: Vec<f64> = (0..21).map(|i| i as f64).collect();
        let times: Vec<f64> = (0..21).map(|i| i as f64 / 20.0).collect();
        let mut keyframes = 0u64;
        for i in 0..21usize {
            let v =
                sample_keyframes10(&values, &times, KeyframePacing10::Linear, times[i]).unwrap();
            assert!((v - i as f64).abs() < 1e-9);
            keyframes += 1;
        }
        assert_eq!(keyframes, 21);

        // 21 blits: 21 aligned buffer copies of 64 bytes
        // each plan cleanly.
        let mut blits = 0u64;
        for i in 0..21usize {
            let plan = plan_buffer_copy11(4096, 4096, i * 64, i * 64, 64).unwrap();
            assert_eq!(plan.bytes, 64);
            blits += 1;
        }
        assert_eq!(blits, 21);

        // 21 tracks: a 21-track audio catalog where each
        // language preference selects its own track.
        let langs = [
            "en", "hi", "fr", "de", "es", "pt", "it", "ja", "ko", "zh", "ar", "ru", "nl",
            "sv", "pl", "tr", "vi", "th", "id", "uk", "cs",
        ];
        let catalog: Vec<MediaTrack10> = langs
            .iter()
            .enumerate()
            .map(|(i, lang)| MediaTrack10 {
                id: i as u32 + 1,
                kind: TrackKind10::Audio,
                language: Some(lang.to_string()),
                characteristics: Vec::new(),
                channels: 2,
                bitrate: 128_000,
                is_default: false,
                enabled: true,
            })
            .collect();
        let mut tracks = 0u64;
        for (i, lang) in langs.iter().enumerate() {
            let prefs = TrackPrefs10 {
                preferred_languages: vec![lang.to_string()],
                subtitle_mode: SubtitleMode10::Off,
                wants_accessibility: false,
                max_channels: 0,
            };
            let sel = select_tracks10(&catalog, &prefs).unwrap();
            assert_eq!(sel.audio, Some(i as u32 + 1));
            tracks += 1;
        }
        assert_eq!(tracks, 21);

        assert_eq!((structures + keyframes + blits + tracks) / 2, 42);
    }

    #[test]
    fn timers_enumerations_metadata_binds_return_42() {
        use darwin_kernel::round11::{Timer11, TimerCoalescer11};
        use dyld_compat::round10::{LazyBinder10, LazyStub10};
        use objc_runtime::round10::{
            count_by_enumerating10, EnumState10, FastCollection10,
        };
        use std::collections::HashMap;
        use swift_runtime::round11::MetadataCache11;

        // 21 timers: 21 one-shot timers inside one
        // leeway window all fire in a single wakeup.
        let mut coalescer = TimerCoalescer11::new();
        for ident in 0..21u64 {
            coalescer
                .add11(Timer11 {
                    ident,
                    deadline: 100 + ident as i64,
                    period: 0,
                    leeway: 100,
                })
                .unwrap();
        }
        let batches = coalescer.advance11(200);
        assert_eq!(batches.len(), 1);
        let timers = batches[0].len() as u64;
        assert_eq!(timers, 21);

        // 21 enumerations: a 21-item collection drains
        // in three batches of 7 with no mutation.
        let collection = FastCollection10::new((0..21).collect::<Vec<i32>>());
        let mut state = EnumState10::new();
        let mut enumerations = 0u64;
        loop {
            let batch = count_by_enumerating10(&collection, &mut state, 7).unwrap();
            if batch.is_empty() {
                break;
            }
            enumerations += batch.len() as u64;
        }
        assert_eq!(enumerations, 21);

        // 21 metadata: 21 generic instantiations each
        // realize once, then serve from cache.
        let mut cache = MetadataCache11::new();
        for i in 0..21 {
            let arg = format!("T{i}");
            cache.register11("Box", &[&arg], 8, 8);
        }
        let mut metadata = 0u64;
        for i in 0..21 {
            let arg = format!("T{i}");
            cache.access11("Box", &[&arg]).unwrap();
            cache.access11("Box", &[&arg]).unwrap();
            metadata += 1;
        }
        assert_eq!(metadata, 21);
        assert_eq!(cache.stats().realizations, 21);
        assert_eq!(cache.stats().cache_hits, 21);

        // 21 lazy binds: 21 stubs resolve on first call
        // in call order.
        let mut binder = LazyBinder10::new();
        let mut symbols: HashMap<(i64, String), u64> = HashMap::new();
        for i in 0..21u64 {
            let name = format!("sym{i}");
            binder.add_stub10(
                &format!("stub{i}"),
                LazyStub10 {
                    name: name.clone(),
                    ordinal: 1,
                    addend: 0,
                    weak: false,
                    owner: "app".into(),
                },
            );
            symbols.insert((1, name), 0x1000 + i * 0x10);
        }
        let mut binds = 0u64;
        for i in 0..21u64 {
            let address = binder.call10(&format!("stub{i}"), &symbols).unwrap();
            assert_eq!(address, 0x1000 + i * 0x10);
            binds += 1;
        }
        assert_eq!(binds, 21);
        assert_eq!(binder.stats().resolutions, 21);

        assert_eq!((timers + enumerations + metadata + binds) / 2, 42);
    }

    #[test]
    fn atoms_coordinations_edits_anchors_return_42() {
        use app_environment::round10::{AccessOutcome10, FileCoordinator10};
        use macho_loader::round10::{validate_atoms10, AtomEntry10};
        use photos::editing::EditTransform;
        use photos::round10::UndoEditSession10;
        use photos::UIImage;
        use swiftui::round10::{ScrollItem10, ScrollTracker10};

        // 21 atom entries: a sorted, non-overlapping atom
        // table validates clean.
        let atoms: Vec<AtomEntry10> = (0..21u64)
            .map(|i| AtomEntry10::new10(i as usize, 0x1000 + i * 0x40, 0x40, 0))
            .collect();
        let issues = validate_atoms10(&atoms, None, Some(0x1000 + 21 * 0x40));
        assert!(issues.is_empty(), "{issues:?}");
        let atom_entries = atoms.len() as u64;
        assert_eq!(atom_entries, 21);

        // 21 coordinations: 21 coordinated reads of one
        // document each run to completion.
        let mut coordinator = FileCoordinator10::new();
        coordinator
            .add_document10("file:///notes.txt", b"hello")
            .unwrap();
        let mut coordinations = 0u64;
        for _ in 0..21 {
            let outcome = coordinator
                .coordinated_read10("file:///notes.txt", "reader", false)
                .unwrap();
            assert!(matches!(outcome, AccessOutcome10::Completed10(_)));
            coordinations += 1;
        }
        assert_eq!(coordinations, 21);

        // 21 edits: 21 flips stack as 21 undoable layers,
        // and 21 undos return to the original pixels.
        let mut pixels = Vec::new();
        for i in 0..8u8 {
            pixels.extend_from_slice(&[i * 30, 255 - i * 30, i * 10, 255]);
        }
        let original = UIImage::new(4, 2, pixels).unwrap();
        let mut session = UndoEditSession10::new10(original.clone());
        let mut edits = 0u64;
        for _ in 0..21 {
            session
                .push10("com.example.editor", &[EditTransform::FlipHorizontal])
                .unwrap();
            edits += 1;
        }
        assert_eq!(edits, 21);
        for _ in 0..21 {
            session.undo10("com.example.editor").unwrap();
        }
        assert_eq!(session.current10().pixels, original.pixels);

        // 21 anchors: scrolling to each of 21 items in
        // turn anchors on that item.
        let items: Vec<ScrollItem10> = (0..21)
            .map(|i| ScrollItem10::new10(&format!("item{i}"), 100.0))
            .collect();
        let mut tracker = ScrollTracker10::new10(100.0, items);
        let mut anchors = 0u64;
        for i in 0..21 {
            tracker
                .scroll_to_item10(&format!("item{i}"), 0.0, 0.0)
                .unwrap();
            let anchor = tracker.anchor10().unwrap();
            assert_eq!(anchor.item_index, i);
            anchors += 1;
        }
        assert_eq!(anchors, 21);

        assert_eq!((atom_entries + coordinations + edits + anchors) / 2, 42);
    }

    #[test]
    fn evictions_decisions_debounces_conflicts_return_42() {
        use combine::round11::Debounce11;
        use networking::round11::{QpackInsert11, QpackTable11};
        use persistence::round11::{BatchRecord11, BatchStore11, ConflictPolicy11};
        use webkit::round11::{NavDecision11, NavFrame11, NavPolicy11, NavRule11};

        // 21 evictions: a QPACK table holding one
        // 40-byte entry evicts the previous entry on
        // each of the next 21 inserts.
        let mut table = QpackTable11::new11(40);
        let mut evictions = 0u64;
        for i in 0..22 {
            let name = format!("h{i:02}");
            match table.insert11(&name, "12345") {
                QpackInsert11::Inserted { evicted } => {
                    evictions += evicted.len() as u64;
                }
                other => panic!("insert {i} refused: {other:?}"),
            }
        }
        assert_eq!(evictions, 21);
        assert_eq!(table.evicted_total11(), 21);

        // 21 decisions: every navigation is decided by
        // the external-host rule.
        let mut policy = NavPolicy11::new11(NavDecision11::Allow);
        let mut external = NavRule11::new11("external", NavDecision11::OpenExternal);
        external.host_suffix = Some("example.com".into());
        policy.add_rule11(external);
        let mut decisions = 0u64;
        for i in 0..21 {
            let outcome =
                policy.decide11(&format!("https://www.example.com/{i}"), NavFrame11::Main);
            assert_eq!(outcome.decision, NavDecision11::OpenExternal);
            assert_eq!(outcome.rule.as_deref(), Some("external"));
            decisions += 1;
        }
        assert_eq!(decisions, 21);

        // 21 debounces: 21 values, each followed by a
        // quiet period, emit 21 times.
        let mut debounce = Debounce11::new11(100, false, 0);
        debounce.request11(21);
        let mut debounces = 0u64;
        for i in 0..21i64 {
            assert_eq!(debounce.send11(i, i * 200), None);
            assert_eq!(debounce.poll11(i * 200 + 100), Some(i));
            debounces += 1;
        }
        assert_eq!(debounces, 21);

        // 21 conflicts: re-inserting 21 existing keys
        // under Skip reports 21 conflicts.
        let mut store = BatchStore11::new11();
        let preload: Vec<BatchRecord11> = (0..21)
            .map(|i| BatchRecord11::new11(&format!("k{i}"), &[("v", Some("1"))]))
            .collect();
        let outcome = store.insert_batch11(&preload, ConflictPolicy11::Skip);
        assert_eq!(outcome.inserted.len(), 21);
        let again: Vec<BatchRecord11> = (0..21)
            .map(|i| BatchRecord11::new11(&format!("k{i}"), &[("v", Some("2"))]))
            .collect();
        let outcome = store.insert_batch11(&again, ConflictPolicy11::Skip);
        let conflicts = outcome.conflicts.len() as u64;
        assert_eq!(conflicts, 21);
        assert_eq!(outcome.skipped.len(), 21);

        assert_eq!((evictions + decisions + debounces + conflicts) / 2, 42);
    }

    #[test]
    fn groups_springs_threadgroups_switches_return_42() {
        use avfoundation::round11::{Variant11, VariantSwitcher11};
        use coreanimation::round11::Spring11;
        use coregraphics::round12::{
            visible_groups12, OcBaseState12, OcConfig12, OcGroup12,
        };
        use metal_compat::round12::{
            negotiate_threadgroup12, Size3_12, ThreadgroupLimits12,
        };

        // 21 content groups: all 21 declared groups are
        // visible under the default configuration.
        let config = OcConfig12 {
            groups: (0..21)
                .map(|i| OcGroup12::new12(&format!("Group{i}"), true))
                .collect(),
            base_state: OcBaseState12::Unchanged,
            on_list: Vec::new(),
            off_list: Vec::new(),
        };
        let groups = visible_groups12(&config).unwrap().len() as u64;
        assert_eq!(groups, 21);

        // 21 springs: 21 springs of rising stiffness each
        // settle within tolerance of the target.
        let mut springs = 0u64;
        for i in 0..21 {
            let spring = Spring11 {
                mass: 1.0,
                stiffness: 50.0 + i as f64 * 10.0,
                damping: 10.0,
                initial_velocity: 0.0,
                from: 0.0,
                to: 1.0,
            };
            let settled = spring.settling_time11(0.001, 30.0).unwrap();
            let t = settled.expect("spring settles");
            assert!((spring.sample11(t + 1.0).unwrap() - 1.0).abs() < 0.002);
            springs += 1;
        }
        assert_eq!(springs, 21);

        // 21 threadgroups: 21 threadgroup requests negotiate
        // to valid configurations.
        let limits = ThreadgroupLimits12 {
            max_total_threads: 1024,
            thread_execution_width: 32,
            max_threadgroup_memory: 32768,
            max_threads_per_core: 2048,
            max_memory_per_core: 65536,
        };
        let mut threadgroups = 0u64;
        for i in 0..21u32 {
            let negotiated = negotiate_threadgroup12(
                Size3_12::new12(32 + i * 16, 4, 1),
                &limits,
                true,
                1024,
                0,
            )
            .unwrap();
            assert!(negotiated.total_threads <= 1024);
            assert!(negotiated.threadgroups_per_core >= 1);
            threadgroups += 1;
        }
        assert_eq!(threadgroups, 21);

        // 21 switches: a 22-rung ladder under strong throughput
        // switches up one rung per sample pair, 21 times.
        let ladder: Vec<Variant11> = (0..22u64)
            .map(|i| Variant11 {
                bandwidth: 100_000 * (i + 1),
                width: 640,
                height: 100 + i as u32,
            })
            .collect();
        let mut switcher = VariantSwitcher11::new11(ladder).unwrap();
        for _ in 0..42 {
            switcher.sample11(10_000_000.0).unwrap();
        }
        let switches = switcher.switches;
        assert_eq!(switches, 21);
        assert_eq!(switcher.current11().bandwidth, 2_200_000);

        assert_eq!((groups + springs + threadgroups + switches) / 2, 42);
    }

    #[test]
    fn notifications_swizzles_thunks_fixups_return_42() {
        use darwin_kernel::round12::{MachNotify12, NOTIFY_DEAD_NAME12};
        use dyld_compat::arm64e::{
            encode_auth_rebase, encode_bind, encode_rebase, PtrauthKey, PtrauthPolicy,
        };
        use dyld_compat::round11::{apply_auth_chains11, PageStart11};
        use objc_runtime::round11::{ClassMethods11, Method11, SwizzleGuard11};
        use swift_runtime::round12::{
            Conformance12, Protocol12, Requirement12, ThunkCache12, ThunkSource12,
        };

        // 21 notifications: 21 ports arm a dead-name
        // request, then lose their receive rights.
        let mut mach = MachNotify12::new12();
        for port in 1..=21u32 {
            mach.allocate12(port, 8).unwrap();
            mach.add_send12(port, 1).unwrap();
            mach.request12(port, NOTIFY_DEAD_NAME12, 900, 0).unwrap();
        }
        for port in 1..=21u32 {
            mach.destroy_receive12(port).unwrap();
        }
        let notifications = mach.deliveries12().len() as u64;
        assert_eq!(notifications, 21);

        // 21 swizzles: 21 classes exchange their two
        // methods.
        let mut swizzles = 0u64;
        for i in 0..21u64 {
            let mut guard = SwizzleGuard11::new11();
            guard
                .add_class11(ClassMethods11 {
                    name: "C".to_string(),
                    superclass: None,
                    methods: vec![
                        Method11 {
                            selector: "a".to_string(),
                            imp: 100 + i,
                        },
                        Method11 {
                            selector: "b".to_string(),
                            imp: 200 + i,
                        },
                    ],
                    class_methods: Vec::new(),
                })
                .unwrap();
            let plan = guard.exchange11("C", "a", "C", "b", false, false).unwrap();
            assert_eq!(guard.imp11("C", "a", false), Some(200 + i));
            assert_eq!(guard.imp11("C", "b", false), Some(100 + i));
            assert_eq!(plan.invalidated.len(), 2);
            swizzles += 1;
        }
        assert_eq!(swizzles, 21);

        // 21 thunks: one conformance witnesses 21
        // requirements; each dispatch resolves.
        let mut cache = ThunkCache12::new12();
        let requirements: Vec<String> = (0..21).map(|i| format!("req{i}")).collect();
        cache.register_protocol12(Protocol12 {
            name: "P".to_string(),
            requirements: requirements
                .iter()
                .map(|name| Requirement12 {
                    name: name.clone(),
                    has_default: false,
                })
                .collect(),
        });
        cache
            .register_conformance12(Conformance12 {
                id: 1,
                type_name: "T".to_string(),
                protocol: "P".to_string(),
                witnesses: requirements
                    .iter()
                    .enumerate()
                    .map(|(i, requirement)| (requirement.clone(), 1000 + i as u64))
                    .collect(),
            })
            .unwrap();
        let mut thunks = 0u64;
        for (i, requirement) in requirements.iter().enumerate() {
            let thunk = cache.dispatch12(1, requirement).unwrap();
            assert_eq!(thunk.id, 1000 + i as u64);
            assert_eq!(thunk.source, ThunkSource12::Witness);
            thunks += 1;
        }
        assert_eq!(thunks, 21);

        // 21 fixups: one page chain of 21 entries
        // (rebases, binds, authenticated rebases)
        // plans, applies, and verifies.
        let mut page = vec![0u8; 4096];
        for i in 0..21usize {
            let next = if i == 20 { 0 } else { 1 };
            let raw = match i % 3 {
                0 => encode_rebase(0x1000 + i as u64 * 8, next),
                1 => encode_bind(0, i as i64, next),
                _ => encode_auth_rebase(
                    0x200 + i as u32 * 8,
                    PtrauthKey::Ia,
                    i as u16,
                    true,
                    next,
                ),
            };
            page[i * 8..i * 8 + 8].copy_from_slice(&raw.to_le_bytes());
        }
        let mut pages = vec![page];
        let report = apply_auth_chains11(
            &mut pages,
            &[PageStart11::Offset(0)],
            &[],
            &[0x1_0000_0000],
            0x100,
            0x1_0000_0000,
            &[(0x5000, 0)],
            &PtrauthPolicy::permissive(),
        )
        .unwrap();
        assert_eq!(report.total, 21);
        assert_eq!(report.verified, 7);
        let fixups = report.total as u64;

        assert_eq!((notifications + swizzles + thunks + fixups) / 2, 42);
    }

    #[test]
    fn trie_edges_donations_bursts_preferences_return_42() {
        use app_environment::round11::{Donation11, DonationPolicy11, DonationRanker11};
        use macho_loader::round11::{
            build_exports_trie11, lookup_trie11, trie_stats11, TrieExport11,
        };
        use photos::round11::{select_burst11, BurstFrame11, BurstPolicy11};
        use swiftui::round11::{
            reduce_preferences11, PrefNode11, PrefValue11, PreferenceKeyDef11,
            ReduceKind11,
        };

        // 21 trie edges: 21 exports with distinct first
        // bytes compress to 21 single-byte edges, and
        // the trie resolves them back.
        let exports: Vec<TrieExport11> = (0..21u8)
            .map(|i| {
                let name = ((b'a' + i) as char).to_string();
                TrieExport11::new11(&name, 0x1000 + i as u64)
            })
            .collect();
        let trie = build_exports_trie11(&exports).unwrap();
        let stats = trie_stats11(&trie).unwrap();
        assert_eq!(stats.terminals, 21);
        let edges = stats.edges as u64;
        let hit = lookup_trie11(&trie, "u").unwrap().unwrap();
        assert_eq!(hit.lookup_name11("u"), "u");
        assert_eq!(
            hit.target,
            macho_loader::round11::TrieExportTarget11::Address(0x1000 + 20)
        );

        // 21 donations: 21 shortcuts rank under a
        // policy whose cap and limit admit all of them.
        let mut ranker = DonationRanker11::new11();
        for i in 0..21 {
            ranker.donate11(Donation11::new11(
                &format!("shortcut{i}"),
                "OrderIntent",
                0.5,
                1_000_000,
            ));
        }
        let policy = DonationPolicy11 {
            half_life_secs: 7.0 * 86_400.0,
            max_age_secs: 90 * 86_400,
            per_intent_cap: 21,
            limit: 21,
        };
        let donations = ranker.rank11(1_000_000, &policy).len() as u64;

        // 21 bursts: 21 frames spaced past the duplicate
        // window all survive selection.
        let frames: Vec<BurstFrame11> = (0..21u64)
            .map(|i| {
                let mut frame = BurstFrame11::new11(i + 1, i as f64 * 3.0, i * 0x9e37);
                frame.sharpness = 0.9;
                frame.exposure = 0.9;
                frame.face_score = 0.9;
                frame
            })
            .collect();
        let selection = select_burst11(&frames, &BurstPolicy11::standard11());
        assert!(selection.delete_suggested.is_empty());
        let bursts = selection.keep.len() as u64;

        // 21 preferences: 21 children contribute one
        // tag each to a concat key.
        let mut root = PrefNode11::new11("root");
        for i in 0..21 {
            root = root.child11(
                PrefNode11::new11(&format!("child{i}"))
                    .contribute11("tags", PrefValue11::Text(format!("tag{i}"))),
            );
        }
        let keys = [PreferenceKeyDef11::new11("tags", ReduceKind11::Concat)];
        let report = reduce_preferences11(&root, &keys);
        let preferences = match report.value11("tags") {
            Some(PrefValue11::List(tags)) => tags.len() as u64,
            other => panic!("expected tag list, got {other:?}"),
        };

        assert_eq!((edges + donations + bursts + preferences) / 2, 42);
    }

    #[test]
    fn updates_evictions_zips_groups_return_42() {
        use combine::round12::{Zip12, ZipEvent12};
        use networking::round12::HpackSizeGate12;
        use persistence::round12::UndoGroups12;
        use webkit::round12::BackForwardList12;

        // 21 table updates: 21 header blocks each
        // signal one dynamic table size update.
        let mut gate = HpackSizeGate12::new12(4096);
        for i in 0..21usize {
            gate.begin_block12();
            gate.apply_size_update12(4096 - i * 16).unwrap();
            gate.mark_field12();
        }
        let updates = gate.updates_applied12();

        // 21 evictions: 42 navigations into a list
        // capped at 21 items evict the oldest 21.
        let mut list = BackForwardList12::new12(21);
        for i in 0..42 {
            list.navigate12(&format!("page{i}"));
        }
        assert_eq!(list.len12(), 21);
        let evictions = list.evicted12();

        // 21 zips: 21 values per side pair into 21
        // pairs under matching demand.
        let mut zip = Zip12::<u64, u64>::new12();
        zip.add_demand12(21);
        let mut pairs = 0u64;
        for i in 0..21u64 {
            pairs += zip
                .send_left12(i)
                .iter()
                .filter(|e| matches!(e, ZipEvent12::Pair(..)))
                .count() as u64;
            pairs += zip
                .send_right12(i * 10)
                .iter()
                .filter(|e| matches!(e, ZipEvent12::Pair(..)))
                .count() as u64;
        }
        assert_eq!(pairs, 21);

        // 21 undo groups: 21 groups of one action
        // each, all undone.
        let mut undo = UndoGroups12::new12(0);
        for i in 0..21 {
            undo.begin_group12();
            undo.perform12(&format!("key{i}"), Some("v".to_string()));
            undo.end_group12();
        }
        let mut groups = 0u64;
        while undo.undo12().is_some() {
            groups += 1;
        }
        assert_eq!(groups, 21);

        assert_eq!((updates + evictions + pairs + groups) / 2, 42);
    }

    #[test]
    fn annotations_masks_blends_loops_return_42() {
        use avfoundation::round12::PlayerLooper12;
        use coreanimation::round12::{composite_mask12, count_opaque12, AlphaMap12};
        use coregraphics::round13::{
            generate_appearance13, Annotation13, AnnotFlags13, AnnotSubtype13,
        };
        use metal_compat::round13::{blend_pixel13, BlendState13};

        // 21 annotations: 21 square annotations each
        // generate a rectangular appearance stream.
        let mut annotations = 0u64;
        for i in 0..21 {
            let mut annot = Annotation13::new(
                AnnotSubtype13::Square,
                [i as f64, 0.0, i as f64 + 40.0, 30.0],
            );
            annot.flags = AnnotFlags13 {
                print: true,
                ..AnnotFlags13::default()
            };
            annot.border_width = 1.0;
            annot.stroke = Some([1.0, 0.0, 0.0]);
            annot.fill = Some([0.0, 0.0, 1.0]);
            let appearance = generate_appearance13(&annot).unwrap();
            if appearance.stream.contains(" re") {
                annotations += 1;
            }
        }
        assert_eq!(annotations, 21);

        // 21 masks: a 21x1 content row masked at half
        // alpha keeps all 21 pixels at the threshold.
        let content = AlphaMap12::solid12(21, 1, 1.0).unwrap();
        let mask = AlphaMap12::solid12(21, 1, 0.5).unwrap();
        let out = composite_mask12(&content, &mask, (0, 0));
        let masks = count_opaque12(&out, 0.5) as u64;
        assert_eq!(masks, 21);

        // 21 blends: 21 opaque source colors over blue
        // each come through with alpha 1.
        let state = BlendState13::source_over13();
        let mut blends = 0u64;
        for i in 0..21 {
            let src = [i as f64 / 21.0, 0.0, 0.0, 1.0];
            let out = blend_pixel13(&state, src, [0.0, 0.0, 1.0, 1.0], [0.0; 4]);
            if out[0] == src[0] && out[3] == 1.0 {
                blends += 1;
            }
        }
        assert_eq!(blends, 21);

        // 21 loops: 21.5 seconds of a 1-second item
        // crosses 21 loop boundaries.
        let mut looper = PlayerLooper12::new12(1.0, -1).unwrap();
        looper.play12();
        let loops = looper.advance12(21.5).unwrap();
        assert_eq!(loops, 21);
        assert_eq!(looper.position, 0.5);

        assert_eq!((annotations + masks + blends + loops) / 2, 42);
    }

    #[test]
    fn trailers_buckets_containers_rebases_return_42() {
        use darwin_kernel::round13::{
            encode_trailer13, trailer_offset13, TrailerExpectation13, TrailerValidator13,
            TRAILER_SEQNO_13,
        };
        use dyld_compat::round12::{
            apply_rebase_plan12, plan_rebase_opcodes12, SegmentInfo12,
        };
        use objc_runtime::round12::VersionedImpCache12;
        use objc_runtime::{ObjCMethod, ObjCRuntime};
        use swift_runtime::round13::{
            ExistentialContainer13, ProtocolConstraint13, StorageDecision13, ValueDesc13,
        };

        // 21 trailers: 21 Mach messages with strictly increasing
        // sequence numbers all validate on one port.
        let expectation = TrailerExpectation13 {
            requested_mask: TRAILER_SEQNO_13,
            required_mask: TRAILER_SEQNO_13,
            ..Default::default()
        };
        let mut validator = TrailerValidator13::new13();
        let mut trailers = 0u64;
        for seqno in 1..=21u32 {
            let message = b"ping";
            let mut buffer = vec![0u8; trailer_offset13(message.len())];
            buffer[..message.len()].copy_from_slice(message);
            buffer.extend_from_slice(
                &encode_trailer13(TRAILER_SEQNO_13, seqno, [0; 2], [0; 8], 0, 0).unwrap(),
            );
            validator
                .validate13(7, message.len(), &buffer, TRAILER_SEQNO_13, &expectation)
                .unwrap();
            trailers += 1;
        }
        assert_eq!(trailers, 21);
        assert_eq!(validator.stats.accepted, 21);

        // 21 buckets: 21 selectors each fill a versioned bucket and
        // then hit it.
        let mut runtime = ObjCRuntime::default();
        runtime.register_class("Widget", None);
        for i in 0..21 {
            runtime
                .add_method(
                    "Widget",
                    ObjCMethod {
                        name: format!("action{i}"),
                        types: "v@:".to_string(),
                        imp: 0x1000 + i,
                        sel_ptr: 0,
                    },
                )
                .unwrap();
        }
        let mut cache = VersionedImpCache12::new12();
        let mut buckets = 0u64;
        for i in 0..21 {
            let selector = format!("action{i}");
            let first = cache.resolve12(&runtime, "Widget", &selector);
            let second = cache.resolve12(&runtime, "Widget", &selector);
            assert_eq!(first, second);
            assert!(second.is_some());
            buckets += 1;
        }
        assert_eq!(buckets, 21);
        assert_eq!(cache.stats.hits, 21);

        // 21 containers: 21 small values each live inline in an opaque
        // existential with a valid projection.
        let mut containers = 0u64;
        for i in 0..21 {
            let container = ExistentialContainer13::new13(
                ProtocolConstraint13::Opaque,
                &["Drawable"],
                ValueDesc13::new13(&format!("Point{i}"), 16, 8),
                0,
            )
            .unwrap();
            assert_eq!(container.storage13(), StorageDecision13::Inline);
            assert!(container.projection_valid13(&container.open13()));
            containers += 1;
        }
        assert_eq!(containers, 21);

        // 21 rebases: one ULEB-times opcode plans 21 slots and the
        // plan slides each exactly once.
        let segments = vec![SegmentInfo12 {
            name: "__DATA".to_string(),
            vmaddr: 0x1_0000,
            vmsize: 21 * 8,
            fileoff: 0,
            filesize: 21 * 8,
        }];
        let stream: Vec<u8> = vec![0x11, 0x20, 0x00, 0x60, 21, 0x00];
        let plan = plan_rebase_opcodes12(&stream, &segments).unwrap();
        assert_eq!(plan.slots.len(), 21);
        let mut bytes = vec![0u8; 21 * 8];
        for i in 0..21 {
            bytes[i * 8..i * 8 + 8]
                .copy_from_slice(&(0x1_0000u64 + (i as u64) * 8).to_le_bytes());
        }
        let report = apply_rebase_plan12(&plan, &mut bytes, &segments, 0x4000).unwrap();
        let rebases = report.rebased as u64;
        assert_eq!(rebases, 21);
        assert_eq!(
            u64::from_le_bytes(bytes[20 * 8..21 * 8].try_into().unwrap()),
            0x1_4000 + 20 * 8
        );

        assert_eq!((trailers + buckets + containers + rebases) / 2, 42);
    }

    #[test]
    fn platforms_reloads_resources_overrides_return_42() {
        use app_environment::round12::{CoordinatedReload12, WidgetReloadCoordinator12};
        use app_environment::round8::ReloadOrigin8;
        use macho_loader::round12::{
            select_image_candidate12, Arch12, ImageCandidate12,
        };
        use macho_loader::round7::DeploymentTarget7;
        use photos::round5::ResourceType5;
        use photos::round8::{ResourceRequest8, ResourceVersion8};
        use photos::round12::{
            RequestPriority12, ResourceScheduler12, SchedulerPolicy12,
        };
        use swiftui::round12::EnvGraph12;

        // 21 platforms: 21 slice candidates are examined
        // for the iOS target; exactly one fits.
        let mut candidates = Vec::new();
        for i in 0..21u32 {
            let platform = (i % 14) + 1;
            candidates.push(
                ImageCandidate12::new12(&format!("slice{i}"), Arch12::Arm64, platform)
                    .versions12((15, 0, 0), (18, 0, 0)),
            );
        }
        let selection = select_image_candidate12(
            &candidates,
            &DeploymentTarget7::ios_runtime7(),
            false,
        );
        let platforms = selection.examined as u64;
        assert_eq!(platforms, 21);
        assert!(selection.winner.is_some());

        // 21 reloads: 21 spaced app reloads for one kind
        // all grant against its budget.
        let mut coordinator = WidgetReloadCoordinator12::new12(50, 0);
        coordinator.register_kind12("weather", 50, vec![]);
        let mut reloads = 0u64;
        for i in 0..21i64 {
            let decision = coordinator
                .request_reload12("weather", None, i * 100, 0.9, ReloadOrigin8::App)
                .unwrap();
            assert_eq!(decision, CoordinatedReload12::Granted);
            reloads += 1;
        }
        assert_eq!(reloads, 21);
        assert_eq!(coordinator.charged_total12(), 21);

        // 21 resources: 21 local asset resources enqueue
        // and all deliver in one tick.
        let mut scheduler = ResourceScheduler12::new12(SchedulerPolicy12::standard12());
        for i in 0..21u64 {
            let version = ResourceVersion8::new8(
                ResourceType5::Photo,
                "public.jpeg",
                1024,
                100,
                100,
                true,
                false,
                None,
            );
            scheduler
                .enqueue12(
                    i + 1,
                    i + 1,
                    &[version],
                    &ResourceRequest8::display8(),
                    RequestPriority12::Visible,
                    0.0,
                    None,
                )
                .unwrap();
        }
        // Local jobs complete under a concurrency cap,
        // so tick until every delivery has landed.
        let mut tick_at = 0.0;
        while scheduler.completed_count12() < 21 && tick_at < 100.0 {
            scheduler.tick12(tick_at, 1.0);
            tick_at += 1.0;
        }
        let resources = scheduler.completed_count12() as u64;
        assert_eq!(resources, 21);

        // 21 overrides: 21 environment overrides down a
        // chain, each resolving at the leaf.
        let mut graph = EnvGraph12::new12();
        graph.set_default12("colorScheme", "light");
        let root = graph.add_node12(None, "Root");
        let mut leaf = root;
        for i in 0..21 {
            leaf = graph.add_node12(Some(leaf), &format!("Node{i}"));
            graph.set_override12(leaf, "colorScheme", "dark");
        }
        let overrides = graph.override_count12() as u64;
        assert_eq!(overrides, 21);
        assert_eq!(graph.resolve12(leaf, "colorScheme").as_deref(), Some("dark"));

        assert_eq!((platforms + reloads + resources + overrides) / 2, 42);
    }

    #[test]
    fn streams_navigations_demands_merges_return_42() {
        use combine::round13::{Demand13, DemandLedger13};
        use networking::round13::PriorityTree13;
        use persistence::round13::{
            merge_object13, MergePolicy13, PropertyConflict13,
        };
        use webkit::round13::{
            NavigationAction13, NavigationPolicy13, NavigationType13, PolicyDecision13,
        };

        // 21 streams: 21 streams join the priority tree
        // under the root; every one gets a share.
        let mut tree = PriorityTree13::new();
        for i in 0..21u32 {
            tree.set_priority(3 + i * 2, 0, 16, false).unwrap();
        }
        let streams = tree.len() as u64;
        assert_eq!(streams, 21);
        assert_eq!(tree.shares().len(), 22);

        // 21 navigations: 21 https main-frame link
        // navigations are all allowed by policy.
        let policy = NavigationPolicy13::new();
        let mut navigations = 0u64;
        for i in 0..21 {
            let action = NavigationAction13 {
                url: format!("https://example.com/page{i}"),
                navigation_type: NavigationType13::LinkActivated,
                main_frame: true,
                new_window: false,
                user_gesture: true,
                mime_type: Some("text/html".into()),
            };
            assert_eq!(policy.decide(&action).0, PolicyDecision13::Allow);
            navigations += 1;
        }
        assert_eq!(navigations, 21);

        // 21 demands: 21 units of demand are requested
        // and spent by 21 emissions.
        let mut ledger = DemandLedger13::new();
        ledger.request(Demand13::Finite(21)).unwrap();
        let mut demands = 0u64;
        for _ in 0..21 {
            ledger.emit().unwrap();
            demands += 1;
        }
        assert_eq!(demands, 21);
        assert_eq!(ledger.outstanding(), Demand13::Finite(0));
        assert_eq!(ledger.emitted(), 21);

        // 21 merges: 21 conflicting properties merge
        // under the store-trump policy.
        let conflicts: Vec<PropertyConflict13> = (0..21)
            .map(|i| PropertyConflict13 {
                object_id: "obj".into(),
                property: format!("prop{i}"),
                context_value: Some("mine".into()),
                store_value: Some("theirs".into()),
                base_value: Some("old".into()),
            })
            .collect();
        let merged =
            merge_object13(MergePolicy13::MergeByPropertyStoreTrump, &conflicts).unwrap();
        let merges = merged.len() as u64;
        assert_eq!(merges, 21);
        assert!(merged.values().all(|v| v.as_deref() == Some("theirs")));

        assert_eq!((streams + navigations + demands + merges) / 2, 42);
    }

    #[test]
    fn elements_keyframes_commands_interstitials_return_42() {
        use avfoundation::round13::{
            schedule_interstitials13, Cue13, Interstitial13, Located13,
        };
        use coreanimation::round13::{KeyframePath13, PathMode13, Pt13};
        use coregraphics::round14::{build_structure_tree14, StructElem14};
        use metal_compat::round14::{IcbCommand14, IndirectCommandBuffer14};

        // 21 elements: a Document with 20 content children in
        // reading order.
        let mut elems = vec![StructElem14::new(1, "Document", None, 0)];
        for i in 0..20u32 {
            elems.push(
                StructElem14::new(2 + i, "P", Some(1), i).content(i / 10, i % 10),
            );
        }
        let tree = build_structure_tree14(&elems).unwrap();
        let elements = tree.reading_order14().len() as u64;
        assert_eq!(elements, 21);
        assert_eq!(tree.content_order14().len(), 20);

        // 21 keyframes: 21 paced samples around a closed square.
        let path = KeyframePath13::new(
            vec![
                Pt13::new(0.0, 0.0),
                Pt13::new(10.0, 0.0),
                Pt13::new(10.0, 10.0),
                Pt13::new(0.0, 10.0),
            ],
            vec![0.0, 0.25, 0.5, 1.0],
            PathMode13::Paced,
            true,
        )
        .unwrap();
        let samples = path.samples13(21).unwrap();
        let keyframes = samples.len() as u64;
        assert_eq!(keyframes, 21);
        assert_eq!(samples[0].position, Pt13::new(0.0, 0.0));

        // 21 commands: 21 draws encoded and executed from an
        // indirect command buffer.
        let mut icb = IndirectCommandBuffer14::new(32).unwrap();
        for i in 0..21 {
            icb.encode14(
                i,
                IcbCommand14::Draw {
                    vertex_count: 3,
                    instance_count: 1,
                    pipeline: 1,
                },
            )
            .unwrap();
        }
        let exec = icb.execute14(0, 32).unwrap();
        let commands = exec.executed as u64;
        assert_eq!(commands, 21);
        assert_eq!(exec.vertices, 63);

        // 21 interstitials: a pre-roll plus 20 mid-rolls over a
        // 210-second item.
        let mut ads = vec![Interstitial13 {
            id: "pre".into(),
            start: 0.0,
            duration: 5.0,
            resume_offset: None,
            cue: Cue13::Pre,
            skippable: false,
        }];
        for i in 0..20u32 {
            ads.push(Interstitial13 {
                id: format!("mid{i}"),
                start: 10.0 * (i as f64 + 1.0),
                duration: 5.0,
                resume_offset: None,
                cue: Cue13::Mid,
                skippable: true,
            });
        }
        let schedule = schedule_interstitials13(210.0, &ads).unwrap();
        let interstitials = schedule.events.len() as u64;
        assert_eq!(interstitials, 21);
        assert_eq!(schedule.presentation_duration13(), 315.0);
        assert_eq!(
            schedule.locate13(2.0).unwrap(),
            Located13::Interstitial {
                id: "pre".into(),
                offset: 2.0
            }
        );

        assert_eq!((elements + keyframes + commands + interstitials) / 2, 42);
    }

    #[test]
    fn rights_swizzles_witnesses_fixups_return_42() {
        use darwin_kernel::round14::{Disposition14, PortSpace14};
        use dyld_compat::round13::{sign13, verify_chain13, PacKey13};
        use objc_runtime::round13::MethodTable13;
        use swift_runtime::round14::{PwtRegistry14, ReqKind14, Requirement14};

        // 21 rights: 21 send rights made from one receive right
        // and transferred to a second task.
        let mut ports = PortSpace14::new14();
        let recv = ports.allocate_receive14(1);
        for _ in 0..21 {
            ports
                .transfer14(1, recv, Disposition14::MakeSend, 2)
                .unwrap();
        }
        let rights = ports.stats.transfers;
        assert_eq!(rights, 21);
        let port = ports.port_of14(1, recv).unwrap();
        assert_eq!(ports.send_refs14(port), 21);

        // 21 swizzles: 21 classes each exchange two methods.
        let mut table = MethodTable13::new13();
        for i in 0..21u64 {
            let class = format!("C{i}");
            table.add_class13(&class, None);
            table.add_method13(&class, "a", 100 + i);
            table.add_method13(&class, "b", 200 + i);
            table.exchange13(&class, "a", "b").unwrap();
        }
        let swizzles = table.stats.committed;
        assert_eq!(swizzles, 21);
        assert_eq!(table.dispatch13("C7", "a"), Some(207));
        assert_eq!(table.dispatch13("C7", "b"), Some(107));

        // 21 witnesses: a protocol with 21 requirements, each
        // dispatched once through its witness table.
        let mut registry = PwtRegistry14::new14();
        let requirements: Vec<Requirement14> = (0..21)
            .map(|i| Requirement14 {
                name: format!("r{i}"),
                kind: ReqKind14::Method,
            })
            .collect();
        registry.register_protocol14("P", &[], requirements);
        let witnesses: Vec<(String, u64)> = (0..21)
            .map(|i| (format!("r{i}"), 1000 + i as u64))
            .collect();
        let witness_refs: Vec<(&str, u64)> =
            witnesses.iter().map(|(n, w)| (n.as_str(), *w)).collect();
        registry.register_conformance14("T", "P", &witness_refs, &[]);
        let table = registry.build_pwt14("T", "P").unwrap();
        let mut witnesses_count = 0u64;
        for i in 0..21 {
            assert_eq!(
                registry.dispatch14(&table, &format!("r{i}")),
                Some(1000 + i as u64)
            );
            witnesses_count += 1;
        }
        assert_eq!(witnesses_count, 21);
        assert_eq!(registry.stats.dispatches, 21);

        // 21 fixups: 21 authenticated chained pointers verify
        // at their slots after signing.
        let mut slots: Vec<(u64, u64)> = Vec::new();
        for i in 0..21u64 {
            let slot = 0x8000 + i * 8;
            let word = sign13(0x2000 + i * 0x100, PacKey13::Ia, i as u16, true, 1, false, slot);
            slots.push((slot, word));
        }
        let report = verify_chain13(&slots, &[true; 21], 0);
        let fixups = report.authenticated as u64;
        assert_eq!(fixups, 21);
        assert!(report.faults.is_empty());

        assert_eq!((rights + swizzles + witnesses_count + fixups) / 2, 42);
    }

    #[test]
    fn starts_expirations_changes_preferences_return_42() {
        use app_environment::round13::{BackgroundTasks13, BgEvent13};
        use macho_loader::round13::decode_function_starts13;
        use photos::round13::{coalesce_changes13, LibraryChange13};
        use swiftui::round13::{reduce_preference13, PrefNode13};
        use std::collections::BTreeMap;

        // 21 starts: a function-starts stream with 21
        // deltas decodes to 21 function offsets.
        let mut stream = Vec::new();
        for _ in 0..21 {
            stream.push(0x20u8);
        }
        stream.push(0);
        let starts = decode_function_starts13(&stream, 0x1000).unwrap();
        assert_eq!(starts.len(), 21);
        assert_eq!(starts[20], 21 * 0x20);

        // 21 expirations: 21 assertions each fire their
        // expiration warning at the lead point.
        let mut bg = BackgroundTasks13::new(5);
        for i in 0..21 {
            bg.begin13(&format!("task{i}"), 0, 100);
        }
        let events = bg.tick13(95);
        let expirations = events
            .iter()
            .filter(|e| matches!(e, BgEvent13::ExpirationWarning { .. }))
            .count() as u64;
        assert_eq!(expirations, 21);
        assert_eq!(bg.live_count13(), 21);

        // 21 changes: 21 inserted assets survive
        // coalescing against an empty snapshot.
        let burst: Vec<LibraryChange13> =
            (0..21u64).map(|id| LibraryChange13::Inserted { id }).collect();
        let changes = coalesce_changes13(&[], &burst);
        assert_eq!(changes.inserted.len(), 21);
        assert!(changes.removed.is_empty() && changes.changed.is_empty());

        // 21 preferences: 21 leaf contributions of 1 each
        // reduce to 21 at the root.
        let leaves: Vec<PrefNode13> = (0..21u64)
            .map(|i| PrefNode13 {
                id: 100 + i,
                values: BTreeMap::from([("count".to_string(), 1i64)]),
                children: vec![],
            })
            .collect();
        let root = PrefNode13 { id: 1, values: BTreeMap::new(), children: leaves };
        let preferences = reduce_preference13(&root, "count", 0, &|a, b| a + b) as u64;
        assert_eq!(preferences, 21);

        assert_eq!(
            (starts.len() as u64 + expirations + changes.inserted.len() as u64 + preferences) / 2,
            42
        );
    }

    #[test]
    fn streams_cookies_retries_checkpoints_return_42() {
        use combine::round14::{Retryable14, RetryPolicy14};
        use networking::round14::{H3Direction14, H3Mux14};
        use persistence::round14::{CheckpointMode14, WalCheckpoint14};
        use webkit::round14::{Cookie14, CookieJar14, CookieRequest14, SameSite14};

        // 21 streams: 21 bidirectional streams open
        // under the peer's limit.
        let mut mux = H3Mux14::new(32, 0);
        for _ in 0..21 {
            mux.open(H3Direction14::Bidirectional).unwrap();
        }
        let streams = mux.open_count() as u64;
        assert_eq!(streams, 21);
        assert_eq!(mux.bidi_credit_left(), 11);

        // 21 cookies: 21 first-party cookies are
        // all sent for a matching request.
        let mut jar = CookieJar14::new();
        for i in 0..21 {
            jar.set(
                Cookie14 {
                    name: format!("c{i}"),
                    value: "v".to_string(),
                    domain: "example.com".to_string(),
                    host_only: false,
                    path: "/".to_string(),
                    secure: true,
                    http_only: false,
                    same_site: SameSite14::Lax,
                    partition: None,
                    expires_at_ms: None,
                },
                "example.com",
                true,
            )
            .unwrap();
        }
        let request = CookieRequest14 {
            host: "example.com".to_string(),
            path: "/".to_string(),
            secure_transport: true,
            top_level_site: "example.com".to_string(),
            top_level_navigation: false,
            safe_method: true,
        };
        let cookies = jar.cookies_for(&request, 0).len() as u64;
        assert_eq!(cookies, 21);

        // 21 retries: a 21-attempt budget grants
        // 21 delays before refusing.
        let policy = RetryPolicy14::new(10, 1_000, 21, 7);
        let mut retries = 0u64;
        let mut elapsed = 0u64;
        loop {
            match policy.next_delay(retries as u32, elapsed, Retryable14::Transient) {
                Ok(delay) => {
                    elapsed += delay;
                    retries += 1;
                }
                Err(_) => break,
            }
        }
        assert_eq!(retries, 21);

        // 21 checkpoints: 21 committed frames all
        // checkpoint into the database.
        let mut wal = WalCheckpoint14::new();
        for i in 0..21 {
            wal.append_frame(100, i == 20);
        }
        let report = wal.checkpoint(CheckpointMode14::Full);
        let checkpoints = report.checkpointed_frames;
        assert_eq!(checkpoints, 21);
        assert_eq!(report.wal_frames, 21);

        assert_eq!((streams + cookies + retries + checkpoints) / 2, 42);
    }

    #[test]
    fn oc_groups_spring_retargets_compute_groups_abr_switches_return_42() {
        use avfoundation::round14::{AbrController14, Variant14};
        use coreanimation::round14::Spring14;
        use coregraphics::round15::{OcGroup15, OcState15, OcUse15};
        use metal_compat::round15::{plan_compute15, ComputeKernel15};

        // 21 groups: 21 default-on optional content groups are
        // visible for viewing.
        let groups: Vec<OcGroup15> = (0..21)
            .map(|i| OcGroup15::new(&format!("group{i}"), true))
            .collect();
        let oc = OcState15::new(groups).unwrap();
        let groups_count = oc.visible_count15(OcUse15::View, 1.0).unwrap() as u64;
        assert_eq!(groups_count, 21);

        // 21 springs: 21 springs retarget while preserving
        // their velocities.
        let mut springs_count = 0u64;
        for i in 0..21 {
            let mut spring = Spring14::new(1.0, 80.0, 6.0, 0.0, i as f64, 10.0).unwrap();
            spring.advance14(0.01).unwrap();
            let velocity = spring.velocity;
            assert_eq!(spring.retarget14(-10.0).unwrap(), velocity);
            assert_eq!(spring.velocity, velocity);
            springs_count += 1;
        }
        assert_eq!(springs_count, 21);

        // 21 threadgroups: a 1344-thread grid in 64-thread
        // groups launches 21 threadgroups.
        let plan = plan_compute15(&ComputeKernel15::default(), [1344, 1, 1]).unwrap();
        let threadgroups = plan.total_groups;
        assert_eq!(threadgroups, 21);
        assert_eq!(plan.wasted_threads, 0);

        // 21 switches: alternating buffer starvation and
        // healthy throughput drives 21 ABR switches.
        let variants = vec![
            Variant14 {
                id: "low".into(),
                bitrate: 400_000,
                width: 640,
                height: 360,
                codec: "avc".into(),
            },
            Variant14 {
                id: "mid".into(),
                bitrate: 1_200_000,
                width: 1280,
                height: 720,
                codec: "avc".into(),
            },
            Variant14 {
                id: "high".into(),
                bitrate: 4_000_000,
                width: 1920,
                height: 1080,
                codec: "avc".into(),
            },
        ];
        let mut abr = AbrController14::new(variants, 4.0, None, None).unwrap();
        abr.observe_download14(1_000_000, 1.0).unwrap();
        let mut segments = 0;
        while abr.stats14().1 < 21 && segments < 500 {
            let buffer = if segments % 8 < 4 { 20.0 } else { 1.0 };
            abr.decide14(buffer).unwrap();
            segments += 1;
        }
        let switches = abr.stats14().1;
        assert_eq!(switches, 21);
        assert!(abr.stats14().2 > 0 && abr.stats14().3 > 0);

        assert_eq!((groups_count + springs_count + threadgroups + switches) / 2, 42);
    }

    #[test]
    fn queues_categories_opaques_interposes_return_42() {
        use darwin_kernel::round15::{MachQueues15, Message15, SendOutcome15};
        use dyld_compat::round14::{BindSite14, Interpose14, InterposeTable14};
        use objc_runtime::round14::CategoryOrder14;
        use std::collections::HashMap;
        use swift_runtime::round15::{OpaqueRegistry15, UnderlyingType15};

        // 21 queues: a port with a 21-message limit accepts
        // 21 sends.
        let mut queues = MachQueues15::new15();
        queues.create_port15(1, 21, 1_000_000, 1_000);
        let mut queued = 0u64;
        for id in 1..=21u64 {
            let outcome = queues.send15(
                1,
                7,
                Message15 {
                    id,
                    bytes: 100,
                    urgent: false,
                    reply_port: None,
                },
                0,
                0,
            );
            assert_eq!(outcome, SendOutcome15::Queued);
            queued += 1;
        }
        assert_eq!(queues.depth15(1), Some(21));
        assert_eq!(queued, 21);

        // 21 categories: 21 categories each define one
        // selector, and every selector resolves to its
        // category.
        let mut table = CategoryOrder14::new14();
        table.add_class14("Widget", None, vec![], vec![]);
        let mut categories = 0u64;
        for i in 0..21u64 {
            table
                .add_category14(
                    "Widget",
                    &format!("Cat{i}"),
                    vec![(format!("sel{i}"), 1000 + i)],
                    vec![],
                )
                .unwrap();
        }
        for i in 0..21u64 {
            let resolved = table
                .resolve14("Widget", &format!("sel{i}"), false)
                .unwrap()
                .unwrap();
            assert_eq!(resolved.imp, 1000 + i);
            categories += 1;
        }
        assert_eq!(categories, 21);

        // 21 opaques: 21 opaque values project through
        // their protocol witness.
        let mut registry = OpaqueRegistry15::new15();
        registry
            .register15(
                "SomeView",
                vec![UnderlyingType15 {
                    name: "Text".into(),
                    size: 16,
                    stride: 16,
                    alignment: 8,
                    extra_inhabitants: 0,
                    pod: true,
                }],
                vec![("View".into(), 7)],
            )
            .unwrap();
        let mut opaques = 0u64;
        for payload in 0..21u64 {
            let value = registry.make_value15("SomeView", 0, payload).unwrap();
            assert_eq!(registry.project15(&value, "View").unwrap(), 7);
            opaques += 1;
        }
        assert_eq!(opaques, 21);

        // 21 interposes: 21 interposed symbols rewrite 21
        // binds.
        let mut interposes = InterposeTable14::new14();
        let mut binds = Vec::new();
        for i in 0..21u64 {
            interposes.add14(Interpose14 {
                replacement: 9000 + i,
                replacee_symbol: format!("sym{i}"),
                interposer_image: "libHook".into(),
                from_inserted_library: true,
            });
            binds.push(BindSite14 {
                image: "app".into(),
                symbol: format!("sym{i}"),
                resolved: 1000 + i,
            });
        }
        let report = interposes.apply14(&binds, &HashMap::new());
        let interposed = report.interposed_count as u64;
        assert_eq!(interposed, 21);
        assert!(report
            .rewritten
            .iter()
            .enumerate()
            .all(|(i, bind)| bind.resolved == 9000 + i as u64));

        assert_eq!((queued + categories + opaques + interposed) / 2, 42);
    }

    #[test]
    fn notes_intents_adjustments_priorities_return_42() {
        use app_environment::round14::{HandleOutcome14, IntentHandler14, Resolution14};
        use macho_loader::round14::{parse_notes14, LC_NOTE14, NOTE_CMD_SIZE14};
        use photos::round14::{apply_adjustment_batch14, BatchOutcome14, EditableAsset14, FormatVersion14};
        use swiftui::round14::{distribute_space14, LayoutChild14};

        // 21 notes: 21 LC_NOTE commands parse strictly.
        let mut cmds = Vec::new();
        for i in 0..21u64 {
            cmds.extend_from_slice(&LC_NOTE14.to_le_bytes());
            cmds.extend_from_slice(&(NOTE_CMD_SIZE14 as u32).to_le_bytes());
            let mut owner = [0u8; 16];
            let name = format!("owner{i}");
            owner[..name.len()].copy_from_slice(name.as_bytes());
            cmds.extend_from_slice(&owner);
            cmds.extend_from_slice(&(i * 16).to_le_bytes());
            cmds.extend_from_slice(&16u64.to_le_bytes());
        }
        let notes = parse_notes14(&cmds, 4096).unwrap();
        let notes_count = notes.len() as u64;
        assert_eq!(notes_count, 21);

        // 21 intents: 21 resolved intents handle
        // successfully and donate.
        let mut intents = 0u64;
        for i in 0..21 {
            let mut intent = IntentHandler14::new14(
                "SendMessage",
                vec![
                    ("recipient".into(), Resolution14::Ready(format!("user{i}"))),
                    ("body".into(), Resolution14::Ready("hi".into())),
                ],
            );
            assert_eq!(
                intent.handle14(HandleOutcome14::Success),
                Ok(HandleOutcome14::Success)
            );
            intents += intent.donations as u64;
        }
        assert_eq!(intents, 21);

        // 21 adjustments: one editor's adjustment applies
        // to 21 unedited assets.
        let mut assets: Vec<EditableAsset14> = (0..21u64)
            .map(|i| EditableAsset14::new14(i, (100, 100)))
            .collect();
        let outcomes = apply_adjustment_batch14(
            &mut assets,
            "com.example.filters",
            FormatVersion14 { major: 2, minor: 1 },
            &[7, 7, 7],
        );
        let adjustments = outcomes
            .iter()
            .filter(|o| **o == BatchOutcome14::Edited)
            .count() as u64;
        assert_eq!(adjustments, 21);
        assert!(assets
            .iter()
            .all(|a| a.adjustment.as_ref().unwrap().payload == vec![7, 7, 7]));

        // 21 priorities: 21 children with distinct
        // priorities each receive their ideal size.
        let children: Vec<LayoutChild14> = (0..21)
            .map(|i| LayoutChild14 {
                min: 5.0,
                ideal: 10.0,
                max: 10.0,
                priority: i as f64,
            })
            .collect();
        let result = distribute_space14(&children, 210.0);
        let priorities = result.ideal_count as u64;
        assert_eq!(priorities, 21);
        assert!(!result.overflowed);

        assert_eq!((notes_count + intents + adjustments + priorities) / 2, 42);
    }

    #[test]
    fn windows_workers_futures_batches_return_42() {
        use combine::round15::{Future15, FutureOutcome15, FuturePoll15};
        use networking::round15::QuicCongestion15;
        use persistence::round15::{BatchFetcher15, FetchRequest15, FetchRow15};
        use webkit::round15::ServiceWorkerRegistry15;

        // 21 windows: 21 acknowledged packets each
        // grow the congestion window once.
        let mut cc = QuicCongestion15::new(1200);
        for pn in 1..=21u64 {
            cc.on_send(1200).unwrap();
            cc.on_ack(1200, pn, 50.0);
        }
        let windows = cc.window_increases;
        assert_eq!(windows, 21);
        assert!(cc.window() > 12_000);

        // 21 workers: 21 scopes each activate one
        // service worker.
        let mut registry = ServiceWorkerRegistry15::new();
        for i in 0..21 {
            let scope = format!("https://example.com/app{i}/");
            let script = format!("https://example.com/app{i}/sw.js");
            let id = registry.register(&scope, &script).unwrap();
            registry.finish_install(id, true).unwrap();
        }
        let workers = registry.active_count() as u64;
        assert_eq!(workers, 21);
        assert_eq!(registry.activations, 21);

        // 21 futures: 21 promises resolve and map
        // to ready values.
        let mut futures = 0u64;
        for i in 0..21i64 {
            let (promise, future) = Future15::pair();
            let mapped = future.map(|v| v + 1);
            assert!(promise.resolve(i));
            assert_eq!(
                mapped.poll(),
                FuturePoll15::Ready(FutureOutcome15::Value(i + 1))
            );
            futures += 1;
        }
        assert_eq!(futures, 21);

        // 21 batches: 210 rows in batches of 10
        // fire 21 faults when every batch is read.
        let rows: Vec<FetchRow15> = (0..210u64)
            .map(|i| FetchRow15 {
                id: i,
                sort_key: i as i64,
                value: i as i64,
            })
            .collect();
        let mut fetch = BatchFetcher15::new(
            rows,
            FetchRequest15 {
                fetch_offset: 0,
                fetch_limit: 0,
                batch_size: 10,
                ascending: true,
            },
        );
        for batch in 0..21usize {
            fetch.access_at(batch * 10).unwrap();
        }
        let batches = fetch.faults_fired;
        assert_eq!(batches, 21);
        assert_eq!(fetch.rows_materialized, 210);

        assert_eq!((windows + workers + futures + batches) / 2, 42);
    }

    #[test]
    fn groups_borders_structures_mixes_return_42() {
        use avfoundation::round15::{mix_tracks15, AudioTrack15, MixerConfig15};
        use coreanimation::round15::{
            render_layer_border15, Color15, CornerRadii15, LayerStyle15,
        };
        use coregraphics::round16::{
            render_transparency_group16, Blend16, GroupElement16, Pixel16, Rect16,
            TransparencyGroup16,
        };
        use metal_compat::round16::{AccelerationStructure16, Triangle16, Vec3_16};

        // 21 groups: 21 nested transparency groups each
        // contribute one visible pixel.
        let mut group = TransparencyGroup16::new("group20", 1.0)
            .unwrap()
            .element(GroupElement16 {
                rect: Rect16::new(20.0, 0.0, 1.0, 1.0).unwrap(),
                color: Pixel16::new(1.0, 0.0, 0.0, 1.0).unwrap(),
                blend: Blend16::Normal,
            });
        for i in (0..20).rev() {
            group = TransparencyGroup16::new(&format!("group{i}"), 1.0)
                .unwrap()
                .element(GroupElement16 {
                    rect: Rect16::new(i as f64, 0.0, 1.0, 1.0).unwrap(),
                    color: Pixel16::new(1.0, 0.0, 0.0, 1.0).unwrap(),
                    blend: Blend16::Normal,
                })
                .group(group);
        }
        let backdrop = vec![Pixel16::new(0.0, 0.0, 0.0, 1.0).unwrap(); 21];
        let rendered = render_transparency_group16(&group, &backdrop, 21, 1).unwrap();
        let groups = rendered.visible_groups as u64;
        assert_eq!(groups, 21);
        assert_eq!(rendered.pixels_changed, 21);

        // 21 borders: 21 layer styles each render a
        // visible inside border.
        let mut borders = 0u64;
        for i in 0..21 {
            let layer = render_layer_border15(&LayerStyle15 {
                width: 16,
                height: 16,
                background: Color15::new(0.0, 0.0, 1.0, 1.0).unwrap(),
                border_color: Color15::new(1.0, 0.0, 0.0, 1.0).unwrap(),
                border_width: 2.0,
                radii: CornerRadii15::uniform((i % 5) as f64),
                opacity: 1.0,
                corner_exponent: 2.0,
            })
            .unwrap();
            if layer.border_pixels > 0 {
                borders += 1;
            }
        }
        assert_eq!(borders, 21);

        // 21 structures: 21 BVHs each return a ray hit
        // for their own primitive.
        let mut structures = 0u64;
        for i in 0..21u32 {
            let x = i as f64 * 3.0;
            let structure = AccelerationStructure16::build16(
                vec![Triangle16 {
                    vertices: [
                        Vec3_16::new(x, 0.0, 0.0).unwrap(),
                        Vec3_16::new(x + 1.0, 0.0, 0.0).unwrap(),
                        Vec3_16::new(x, 1.0, 0.0).unwrap(),
                    ],
                    primitive_id: i + 1,
                    mask: 1,
                }],
                1,
            )
            .unwrap();
            let hit = structure
                .intersect16(
                    Vec3_16::new(x + 0.25, 0.25, -1.0).unwrap(),
                    Vec3_16::new(0.0, 0.0, 1.0).unwrap(),
                    10.0,
                    1,
                )
                .unwrap()
                .unwrap();
            assert_eq!(hit.primitive_id, i + 1);
            structures += 1;
        }
        assert_eq!(structures, 21);

        // 21 mixes: 21 voice/music mixes each duck
        // the music once.
        let config = MixerConfig15 {
            sample_rate: 48_000,
            duck_threshold: 0.2,
            duck_gain: 0.25,
            attack_seconds: 0.0,
            release_seconds: 0.0,
            limiter_ceiling: 0.9,
        };
        let mut mixes = 0u64;
        for _ in 0..21 {
            let mixed = mix_tracks15(
                &[
                    AudioTrack15 {
                        id: "voice".into(),
                        samples: vec![0.8; 64],
                        gain: 1.0,
                        pan: 0.0,
                        duckable: false,
                    },
                    AudioTrack15 {
                        id: "music".into(),
                        samples: vec![0.5; 64],
                        gain: 1.0,
                        pan: 0.0,
                        duckable: true,
                    },
                ],
                &config,
            )
            .unwrap();
            assert_eq!(mixed.duck_events, 1);
            assert!(mixed.ducked_samples > 0);
            mixes += 1;
        }
        assert_eq!(mixes, 21);

        assert_eq!((groups + borders + structures + mixes) / 2, 42);
    }

    #[test]
    fn exceptions_accessors_bridges_versions_return_42() {
        use darwin_kernel::round16::{
            ExceptionAction16, ExceptionBehavior16, ExceptionKind16, ExceptionPorts16,
            ExceptionScope16,
        };
        use dyld_compat::round15::{
            SymbolDef15, SymbolRef15, SymbolVersion15, Version15, VersionRef15,
        };
        use objc_runtime::round15::{
            PropertyDescriptor15, PropertyInstance15, PropertyKind15, PropertySynthesis15,
            StoredValue15,
        };
        use swift_runtime::round16::{
            utf16_to_utf8_16, utf8_to_utf16_16, LoneSurrogatePolicy16, StringBridge16,
        };

        // 21 exceptions: 21 raised exceptions each deliver
        // to the host port and resume.
        let mut ports = ExceptionPorts16::new16();
        ports
            .register16(
                ExceptionScope16::Host,
                None,
                None,
                ExceptionKind16::all_mask16(),
                ExceptionBehavior16::State,
                0,
                99,
            )
            .unwrap();
        let kinds = [
            ExceptionKind16::BadAccess,
            ExceptionKind16::BadInstruction,
            ExceptionKind16::Arithmetic,
            ExceptionKind16::Emulation,
            ExceptionKind16::Software,
            ExceptionKind16::Breakpoint,
            ExceptionKind16::Syscall,
            ExceptionKind16::MachSyscall,
            ExceptionKind16::RpcAlert,
            ExceptionKind16::Crash,
            ExceptionKind16::Resource,
            ExceptionKind16::Guard,
            ExceptionKind16::CorpseNotify,
        ];
        let mut exceptions = 0u64;
        for i in 0..21u64 {
            let delivery = ports
                .raise16(1, 1, kinds[(i as usize) % kinds.len()], i as i64, 0, 0)
                .unwrap();
            assert_eq!(delivery.port, 99);
            ports
                .complete16(delivery.id, ExceptionAction16::Resume)
                .unwrap();
            exceptions += 1;
        }
        assert_eq!(exceptions, 21);
        assert_eq!(ports.stats16().resumed, 21);

        // 21 accessors: 21 synthesized properties each
        // round-trip a value through setter and getter.
        let descriptors: Vec<PropertyDescriptor15> = (0..21)
            .map(|i| PropertyDescriptor15::new15(&format!("p{i}"), PropertyKind15::Int64))
            .collect();
        let layout = PropertySynthesis15::synthesize15("Proof", 8, descriptors).unwrap();
        assert_eq!(layout.properties.len(), 21);
        let mut instance = PropertyInstance15::new15(layout);
        let mut accessors = 0u64;
        for i in 0..21i64 {
            let name = format!("p{i}");
            instance
                .setter15(&name, StoredValue15::Scalar(i * 7))
                .unwrap();
            assert_eq!(
                instance.getter15(&name).unwrap(),
                Some(StoredValue15::Scalar(i * 7))
            );
            accessors += 1;
        }
        assert_eq!(accessors, 21);

        // 21 bridges: 21 strings each bridge UTF-8 to
        // UTF-16 and back unchanged.
        let mut bridge = StringBridge16::new16();
        let mut bridges = 0u64;
        for i in 0..21 {
            let text = format!("bridge-{i}-héllo-😀");
            let id = bridge.make16(text.as_bytes()).unwrap();
            let units = utf8_to_utf16_16(&bridge.bytes16(id).unwrap()).unwrap();
            let (back, replacements) =
                utf16_to_utf8_16(&units, LoneSurrogatePolicy16::Refuse).unwrap();
            assert_eq!(back, text.as_bytes());
            assert_eq!(replacements, 0);
            bridges += 1;
        }
        assert_eq!(bridges, 21);

        // 21 versions: 21 versioned symbols each resolve
        // to their default definition.
        let mut table = SymbolVersion15::new15();
        for i in 0..21 {
            table
                .add_definition15(SymbolDef15 {
                    symbol: format!("_s{i}"),
                    version: Version15::new15(1, i, 0),
                    is_default: true,
                    compatible_from: None,
                })
                .unwrap();
        }
        let mut versions = 0u64;
        for i in 0..21u32 {
            let resolution = table
                .resolve15(&SymbolRef15 {
                    symbol: format!("_s{i}"),
                    requirement: VersionRef15::Unversioned,
                })
                .unwrap();
            assert_eq!(resolution.bound_version, Version15::new15(1, i, 0));
            versions += 1;
        }
        assert_eq!(versions, 21);

        assert_eq!((exceptions + accessors + bridges + versions) / 2, 42);
    }

    #[test]
    fn uuids_activities_shares_effects_return_42() {
        use app_environment::round15::{DismissalPolicy15, LiveActivities15};
        use macho_loader::round15::{format_uuid15, parse_uuid_str15, Uuid15};
        use photos::round15::{ShareRole15, SharedAlbum15};
        use swiftui::round15::{Frame15, MatchedGeometry15, MatchedProperty15, MatchedView15};

        // 21 uuids: 21 version-4 UUIDs each round-trip
        // through canonical text unchanged.
        let mut uuids = 0u64;
        for i in 0..21u8 {
            let mut bytes = [i; 16];
            bytes[6] = 0x40 | (i & 0x0f);
            bytes[8] = 0x80 | (i & 0x3f);
            let uuid = Uuid15(bytes);
            let text = format_uuid15(uuid);
            assert_eq!(parse_uuid_str15(&text).unwrap(), uuid);
            assert_eq!(uuid.version15(), 4);
            assert_eq!(uuid.variant15(), 2);
            uuids += 1;
        }
        assert_eq!(uuids, 21);

        // 21 activities: 21 Live Activities each start,
        // update once, end, and dismiss.
        let mut activities = LiveActivities15::new15();
        let mut activity_count = 0u64;
        for i in 0..21u64 {
            let id = format!("activity{i}");
            activities
                .start15(&id, "delivery", vec![i as u8], i as u32, None, i)
                .unwrap();
            assert_eq!(activities.live_count15(), 1);
            activities
                .update15(&id, vec![i as u8, 1], i as u32 + 1, None)
                .unwrap();
            assert_eq!(activities.get15(&id).unwrap().updates, 1);
            activities
                .end15(&id, None, DismissalPolicy15::Immediate, i + 1)
                .unwrap();
            assert_eq!(activities.tick15(i + 1), 1);
            activity_count += 1;
        }
        assert_eq!(activity_count, 21);
        assert_eq!(activities.live_count15(), 0);

        // 21 shares: an accepted contributor adds 21
        // assets to one shared album.
        let mut album = SharedAlbum15::new15("album", "Trip", "owner");
        album
            .invite15("owner", "friend", ShareRole15::Contributor)
            .unwrap();
        album.accept15("friend").unwrap();
        let mut shares = 0u64;
        for i in 0..21u64 {
            album.add_asset15("friend", 100 + i).unwrap();
            shares += 1;
        }
        assert_eq!(shares, 21);
        assert_eq!(album.assets.len(), 21);
        assert!(album.assets.iter().all(|a| a.contributor == "friend"));

        // 21 effects: 21 matched-geometry destinations
        // each resolve halfway between source and own
        // frame.
        let mut effects = MatchedGeometry15::new15();
        let mut effect_count = 0u64;
        for i in 0..21 {
            let id = format!("view{i}");
            let source = MatchedView15 {
                id: id.clone(),
                namespace: "hero".into(),
                frame: Frame15 {
                    x: i as f64,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
                is_source: true,
                properties: MatchedProperty15::Frame,
            };
            let destination = MatchedView15 {
                id,
                namespace: "hero".into(),
                frame: Frame15 {
                    x: i as f64 + 20.0,
                    y: 40.0,
                    width: 30.0,
                    height: 50.0,
                },
                is_source: false,
                properties: MatchedProperty15::Frame,
            };
            effects.register15(source).unwrap();
            effects.register15(destination.clone()).unwrap();
            let resolved = effects.resolve15(&destination, 0.5);
            assert_eq!(resolved.x, i as f64 + 10.0);
            assert_eq!(resolved.y, 20.0);
            assert_eq!(resolved.width, 20.0);
            assert_eq!(resolved.height, 30.0);
            effect_count += 1;
        }
        assert_eq!(effect_count, 21);
        assert_eq!(effects.matched_count15(), 21);

        assert_eq!((uuids + activity_count + shares + effect_count) / 2, 42);
    }

    #[test]
    fn datagrams_policies_replays_controllers_return_42() {
        use combine::round16::{Event16, ReplaySubject16};
        use networking::round16::DatagramEndpoint16;
        use persistence::round16::{FetchedResultsController16, ManagedObject16, SortOrder16};
        use std::cell::RefCell;
        use std::rc::Rc;
        use webkit::round16::{autoplay_verdict16, AutoplayRequest16, AutoplayVerdict16};

        // 21 datagrams: 21 HTTP/3 datagrams on 21 flows
        // are sent and received back through the endpoint.
        let mut endpoint = DatagramEndpoint16::new();
        endpoint.negotiate16(1200);
        let mut datagrams = 0u64;
        for i in 0..21u64 {
            let stream = i * 4;
            endpoint.open_flow16(stream).unwrap();
            let frame = endpoint.send16(stream, &[i as u8; 8], true).unwrap();
            endpoint.receive16(&frame).unwrap();
            let inbox = endpoint.take_inbox16(stream);
            assert_eq!(inbox, vec![vec![i as u8; 8]]);
            datagrams += 1;
        }
        assert_eq!(datagrams, 21);
        assert_eq!(endpoint.sent_count16(), 21);
        assert_eq!(endpoint.received_count16(), 21);

        // 21 policies: 21 muted autoplay requests are
        // allowed under the autoplay policy.
        let mut policies = 0u64;
        for i in 0..21u64 {
            let request = AutoplayRequest16 {
                muted: true,
                has_audio_track: true,
                engagement: i as f64 / 100.0,
                seconds_since_activation: None,
                iframe_delegated: false,
                prior_media_interaction: false,
            };
            assert_eq!(autoplay_verdict16(&request), AutoplayVerdict16::Allowed);
            policies += 1;
        }
        assert_eq!(policies, 21);

        // 21 replays: 21 replay subjects each deliver one
        // buffered value to a late subscriber.
        let mut replays = 0u64;
        for i in 0..21i64 {
            let mut subject = ReplaySubject16::new(1);
            subject.send16(Event16::Value(i));
            let sink = Rc::new(RefCell::new(Vec::new()));
            subject.subscribe16(sink.clone());
            assert_eq!(sink.borrow().as_slice(), &[Event16::Value(i)]);
            replays += 1;
        }
        assert_eq!(replays, 21);

        // 21 controllers: 21 fetched results controllers
        // each fetch one object into one section.
        let mut controllers = 0u64;
        for i in 0..21u64 {
            let mut controller = FetchedResultsController16::new(SortOrder16::Ascending);
            controller.perform_fetch16(&[ManagedObject16 {
                id: i,
                section: "A".into(),
                sort_key: i as i64,
                title: format!("object {i}"),
                version: 1,
            }]);
            assert_eq!(controller.section_count16(), 1);
            assert_eq!(controller.object_count16(), 1);
            controllers += 1;
        }
        assert_eq!(controllers, 21);

        assert_eq!((datagrams + policies + replays + controllers) / 2, 42);
    }

    #[test]
    fn groups_emitters_buffers_sessions_return_42() {
        use avfoundation::round16::{AudioCategory16, AudioPort16, AudioSession16};
        use coreanimation::round16::{EmitterCell16, EmitterSim16, Point16, Rgba16};
        use coregraphics::round17::{
            OcConfiguration17, OcMembership17, OptionalContentGroup17, VisibilityExpr17,
        };
        use metal_compat::round17::{
            IndirectCommand17, IndirectCommandBuffer17, IndirectCommandType17,
        };

        // 21 groups: 21 optional content groups each make
        // their membership layer visible in the render list.
        let mut groups = 0u64;
        for i in 0..21 {
            let mut config = OcConfiguration17::new();
            config
                .add_group17(OptionalContentGroup17 {
                    id: format!("group{i}"),
                    name: format!("Group {i}"),
                    default_on: true,
                    usage: vec![],
                    locked: false,
                })
                .unwrap();
            let membership = OcMembership17 {
                groups: vec![],
                expression: Some(VisibilityExpr17::Group(format!("group{i}"))),
            };
            let rendered = config
                .render_layers17(&[(format!("layer{i}"), membership)])
                .unwrap();
            assert_eq!(rendered.len(), 1);
            groups += 1;
        }
        assert_eq!(groups, 21);

        // 21 emitters: 21 emitter simulations each birth
        // exactly one particle in their first step.
        let mut emitters = 0u64;
        for i in 0..21u64 {
            let cell = EmitterCell16 {
                birth_rate: 10.0,
                lifetime: 2.0,
                lifetime_range: 0.0,
                velocity: 5.0,
                velocity_range: 0.0,
                emission_longitude: 0.0,
                emission_range: 0.0,
                spin: 0.0,
                scale: 1.0,
                scale_speed: 0.0,
                alpha_speed: 0.0,
                color: Rgba16 {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
            };
            let mut sim = EmitterSim16::new(cell, Point16 { x: 0.0, y: 0.0 }, 100 + i).unwrap();
            sim.step16(0.1).unwrap();
            assert_eq!(sim.total_born16(), 1);
            assert_eq!(sim.live_count16(), 1);
            emitters += 1;
        }
        assert_eq!(emitters, 21);

        // 21 buffers: 21 indirect command buffers each
        // record and execute one draw command.
        let mut buffers = 0u64;
        for _ in 0..21 {
            let mut buffer = IndirectCommandBuffer17::new(
                vec![IndirectCommandType17::Draw],
                4,
                true,
            )
            .unwrap();
            buffer
                .set_command17(
                    0,
                    IndirectCommand17 {
                        command_type: IndirectCommandType17::Draw,
                        vertex_or_thread_count: 3,
                        instance_count: 1,
                        base_offset: 0,
                        resource_addresses: vec![0x1000],
                    },
                )
                .unwrap();
            assert_eq!(buffer.execute_range17(0, 1).unwrap(), [0]);
            buffers += 1;
        }
        assert_eq!(buffers, 21);

        // 21 sessions: 21 audio sessions each activate
        // onto the built-in speaker route.
        let mut sessions = 0u64;
        for _ in 0..21 {
            let mut session = AudioSession16::new(AudioCategory16::Playback);
            assert_eq!(session.activate16().unwrap(), AudioPort16::BuiltInSpeaker);
            assert!(session.active);
            sessions += 1;
        }
        assert_eq!(sessions, 21);

        assert_eq!((groups + emitters + buffers + sessions) / 2, 42);
    }

}
