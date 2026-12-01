//! AAudio output bridge. libaaudio.so is loaded at runtime with
//! dlopen, so the host build links without the Android library.
//! On Android the real stream is created and started through the
//! FFI below, with the exact signatures from the NDK AAudio.h.
//! On a host with no libaaudio, `AAudioBridge::open` reports
//! `LibraryNotFound` and nothing is fabricated. The simulated
//! bridge shares the same create/start/stop state machine and
//! counts frames, so the lifecycle is testable without a device.

use std::ffi::{c_void, CString};
use std::fmt;

const AAUDIO_FORMAT_PCM_I16: i32 = 1;
const AAUDIO_OK: i32 = 0;

#[derive(Debug)]
pub enum AAudioError {
    LibraryNotFound,
    SymbolMissing(String),
    StreamFailed(i32),
    WrongState { expected: &'static str, actual: AAudioState },
}

impl fmt::Display for AAudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LibraryNotFound => write!(f, "libaaudio.so is not present on this host"),
            Self::SymbolMissing(s) => write!(f, "AAudio symbol missing: {s}"),
            Self::StreamFailed(code) => write!(f, "AAudio call failed with result {code}"),
            Self::WrongState { expected, actual } => {
                write!(f, "AAudio bridge in state {actual:?}, expected {expected}")
            }
        }
    }
}

impl std::error::Error for AAudioError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AAudioState {
    Idle,
    Created,
    Started,
    Stopped,
    Unavailable,
}

type CreateBuilderFn = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type BuilderSetIntFn = unsafe extern "C" fn(*mut c_void, i32);
type BuilderOpenFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32;
type BuilderDeleteFn = unsafe extern "C" fn(*mut c_void) -> i32;
type StreamFn = unsafe extern "C" fn(*mut c_void) -> i32;
type StreamWriteFn = unsafe extern "C" fn(*mut c_void, *const c_void, i32, i64) -> i32;
type StreamFramesFn = unsafe extern "C" fn(*mut c_void) -> i64;

/// Resolved AAudio entry points, loaded from libaaudio.so.
struct AAudioFunctions {
    create_builder: CreateBuilderFn,
    set_sample_rate: BuilderSetIntFn,
    set_channel_count: BuilderSetIntFn,
    set_format: BuilderSetIntFn,
    open_stream: BuilderOpenFn,
    delete_builder: BuilderDeleteFn,
    request_start: StreamFn,
    request_stop: StreamFn,
    close: StreamFn,
    write: StreamWriteFn,
    get_frames_written: StreamFramesFn,
}

fn load_symbol<T>(lib: *mut c_void, name: &str) -> Result<T, AAudioError> {
    let cname = CString::new(name).unwrap();
    let sym = unsafe { libc::dlsym(lib, cname.as_ptr()) };
    if sym.is_null() {
        return Err(AAudioError::SymbolMissing(name.to_string()));
    }
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&sym) })
}

fn load_functions() -> Result<(*mut c_void, AAudioFunctions), AAudioError> {
    let lib_name = CString::new("libaaudio.so").unwrap();
    let lib = unsafe { libc::dlopen(lib_name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if lib.is_null() {
        return Err(AAudioError::LibraryNotFound);
    }
    let fns = AAudioFunctions {
        create_builder: load_symbol(lib, "AAudio_createStreamBuilder")?,
        set_sample_rate: load_symbol(lib, "AAudioStreamBuilder_setSampleRate")?,
        set_channel_count: load_symbol(lib, "AAudioStreamBuilder_setChannelCount")?,
        set_format: load_symbol(lib, "AAudioStreamBuilder_setFormat")?,
        open_stream: load_symbol(lib, "AAudioStreamBuilder_openStream")?,
        delete_builder: load_symbol(lib, "AAudioStreamBuilder_delete")?,
        request_start: load_symbol(lib, "AAudioStream_requestStart")?,
        request_stop: load_symbol(lib, "AAudioStream_requestStop")?,
        close: load_symbol(lib, "AAudioStream_close")?,
        write: load_symbol(lib, "AAudioStream_write")?,
        get_frames_written: load_symbol(lib, "AAudioStream_getFramesWritten")?,
    };
    Ok((lib, fns))
}

/// An AAudio output stream. `open` builds the real stream on
/// Android; `simulated` builds the same state machine with no
/// device, for tests and device-less hosts.
pub struct AAudioBridge {
    sample_rate: i32,
    channels: i32,
    state: AAudioState,
    functions: Option<AAudioFunctions>,
    lib: *mut c_void,
    stream: *mut c_void,
    simulated_frames: i64,
}

// The bridge is used from one thread at a time; the raw pointers
// are only touched through its methods.
unsafe impl Send for AAudioBridge {}

impl AAudioBridge {
    /// Open a real AAudio stream. Fails with `LibraryNotFound` on
    /// hosts without libaaudio.so.
    pub fn open(sample_rate: i32, channels: i32) -> Result<Self, AAudioError> {
        let (lib, fns) = load_functions()?;
        let mut builder: *mut c_void = std::ptr::null_mut();
        let result = unsafe { (fns.create_builder)(&mut builder) };
        if result != AAUDIO_OK || builder.is_null() {
            unsafe { libc::dlclose(lib) };
            return Err(AAudioError::StreamFailed(result));
        }
        unsafe {
            (fns.set_sample_rate)(builder, sample_rate);
            (fns.set_channel_count)(builder, channels);
            (fns.set_format)(builder, AAUDIO_FORMAT_PCM_I16);
        }
        let mut stream: *mut c_void = std::ptr::null_mut();
        let result = unsafe { (fns.open_stream)(builder, &mut stream) };
        unsafe { (fns.delete_builder)(builder) };
        if result != AAUDIO_OK || stream.is_null() {
            unsafe { libc::dlclose(lib) };
            return Err(AAudioError::StreamFailed(result));
        }
        Ok(Self {
            sample_rate,
            channels,
            state: AAudioState::Created,
            functions: Some(fns),
            lib,
            stream,
            simulated_frames: 0,
        })
    }

    /// A device-less bridge with the same state machine. Samples
    /// written while started are counted, not played.
    pub fn simulated(sample_rate: i32, channels: i32) -> Self {
        Self {
            sample_rate,
            channels,
            state: AAudioState::Idle,
            functions: None,
            lib: std::ptr::null_mut(),
            stream: std::ptr::null_mut(),
            simulated_frames: 0,
        }
    }

    pub fn state(&self) -> AAudioState {
        self.state
    }

    pub fn is_real(&self) -> bool {
        self.functions.is_some()
    }

    pub fn create(&mut self) -> Result<(), AAudioError> {
        if self.state != AAudioState::Idle {
            return Err(AAudioError::WrongState {
                expected: "idle",
                actual: self.state,
            });
        }
        self.state = AAudioState::Created;
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), AAudioError> {
        if self.state != AAudioState::Created {
            return Err(AAudioError::WrongState {
                expected: "created",
                actual: self.state,
            });
        }
        if let Some(fns) = &self.functions {
            let result = unsafe { (fns.request_start)(self.stream) };
            if result != AAUDIO_OK {
                return Err(AAudioError::StreamFailed(result));
            }
        }
        self.state = AAudioState::Started;
        Ok(())
    }

    /// Write interleaved i16 frames. Returns frames written.
    pub fn write(&mut self, samples: &[i16]) -> Result<i32, AAudioError> {
        if self.state != AAudioState::Started {
            return Err(AAudioError::WrongState {
                expected: "started",
                actual: self.state,
            });
        }
        let frames = (samples.len() / self.channels.max(1) as usize) as i32;
        if let Some(fns) = &self.functions {
            let written =
                unsafe { (fns.write)(self.stream, samples.as_ptr() as *const c_void, frames, 0) };
            if written < 0 {
                return Err(AAudioError::StreamFailed(written));
            }
            return Ok(written);
        }
        self.simulated_frames += frames as i64;
        Ok(frames)
    }

    pub fn stop(&mut self) -> Result<(), AAudioError> {
        if self.state != AAudioState::Started {
            return Err(AAudioError::WrongState {
                expected: "started",
                actual: self.state,
            });
        }
        if let Some(fns) = &self.functions {
            let result = unsafe { (fns.request_stop)(self.stream) };
            if result != AAUDIO_OK {
                return Err(AAudioError::StreamFailed(result));
            }
        }
        self.state = AAudioState::Stopped;
        Ok(())
    }

    pub fn frames_written(&self) -> i64 {
        if let Some(fns) = &self.functions {
            if !self.stream.is_null() {
                return unsafe { (fns.get_frames_written)(self.stream) };
            }
        }
        self.simulated_frames
    }

    pub fn sample_rate(&self) -> i32 {
        self.sample_rate
    }

    pub fn channels(&self) -> i32 {
        self.channels
    }
}

impl Drop for AAudioBridge {
    fn drop(&mut self) {
        if let Some(fns) = &self.functions {
            if !self.stream.is_null() {
                unsafe { (fns.close)(self.stream) };
            }
            if !self.lib.is_null() {
                unsafe { libc::dlclose(self.lib) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(target_os = "android"))]
    fn real_backend_is_unavailable_without_libaaudio() {
        assert!(matches!(
            AAudioBridge::open(44100, 1),
            Err(AAudioError::LibraryNotFound)
        ));
    }

    #[test]
    fn simulated_bridge_reports_created_started_stopped() {
        let mut bridge = AAudioBridge::simulated(44100, 1);
        assert_eq!(bridge.state(), AAudioState::Idle);
        assert!(!bridge.is_real());
        assert!(bridge.start().is_err());
        assert!(bridge.write(&[1, 2]).is_err());
        bridge.create().unwrap();
        assert_eq!(bridge.state(), AAudioState::Created);
        assert!(bridge.create().is_err());
        bridge.start().unwrap();
        assert_eq!(bridge.state(), AAudioState::Started);
        assert_eq!(bridge.write(&[100, -100, 100, -100]).unwrap(), 4);
        assert_eq!(bridge.frames_written(), 4);
        bridge.stop().unwrap();
        assert_eq!(bridge.state(), AAudioState::Stopped);
        assert!(bridge.write(&[1]).is_err());
        assert_eq!(bridge.sample_rate(), 44100);
        assert_eq!(bridge.channels(), 1);
    }

    #[test]
    fn simulated_bridge_counts_stereo_frames() {
        let mut bridge = AAudioBridge::simulated(48000, 2);
        bridge.create().unwrap();
        bridge.start().unwrap();
        assert_eq!(bridge.write(&[1, 2, 3, 4, 5, 6]).unwrap(), 3);
        assert_eq!(bridge.frames_written(), 3);
        bridge.stop().unwrap();
    }
}
