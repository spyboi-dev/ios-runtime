//! Decoder interfaces for MP4 playback.
//!
//! Audio: PCM samples decode in-process (real). AAC-LC
//! decoding runs through Android MediaCodec on device
//! (`target_os = "android"`); elsewhere a validating stub
//! checks access-unit structure and reports a typed
//! refusal instead of fabricating samples. A pure-Rust
//! AAC-LC decoder is the named next gate for host/qeum
//! AAC audio.
//!
//! Video: H.264 frames decode through Android MediaCodec
//! on device with YUV->RGBA conversion into the existing
//! present path. Elsewhere a validating stub parses SPS,
//! checks NAL framing and IDR presence, and reports frame
//! dimensions/timing without pixel claims.

use crate::mp4::{aac_first_element, decode_pcm_sample, nal_type, parse_sps, split_nals, Codec, Mp4Error, SpsInfo, Track};

#[derive(Clone, Debug, PartialEq)]
pub enum DecodeError {
    NoDecoder(&'static str),
    BadStream(String),
    CodecFailed(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::NoDecoder(w) => write!(f, "no decoder for {w}"),
            DecodeError::BadStream(w) => write!(f, "bad stream: {w}"),
            DecodeError::CodecFailed(w) => write!(f, "codec failed: {w}"),
        }
    }
}
impl std::error::Error for DecodeError {}

impl From<Mp4Error> for DecodeError {
    fn from(e: Mp4Error) -> Self {
        DecodeError::BadStream(e.to_string())
    }
}

type R<T> = Result<T, DecodeError>;

pub trait AudioDecoder {
    /// Decode one access unit to interleaved PCM16.
    fn decode(&mut self, sample: &[u8]) -> R<Vec<i16>>;
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
}

pub struct PcmDecoder {
    codec: Codec,
    rate: u32,
    channels: u16,
}
impl AudioDecoder for PcmDecoder {
    fn decode(&mut self, sample: &[u8]) -> R<Vec<i16>> {
        Ok(decode_pcm_sample(sample, self.codec))
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> u16 {
        self.channels
    }
}

/// Validating AAC stub: checks access-unit structure and
/// config, then refuses with a typed error (no fabricated
/// PCM). Used where no AAC decoder exists (host/qemu).
pub struct AacValidatingStub {
    rate: u32,
    channels: u16,
    pub validated: usize,
}
impl AudioDecoder for AacValidatingStub {
    fn decode(&mut self, sample: &[u8]) -> R<Vec<i16>> {
        aac_first_element(sample)?;
        self.validated += 1;
        Err(DecodeError::NoDecoder("aac-lc (host stub; MediaCodec on Android)"))
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> u16 {
        self.channels
    }
}

pub fn make_audio_decoder(track: &Track) -> R<Box<dyn AudioDecoder>> {
    match track.codec {
        Codec::PcmS16Le | Codec::PcmS16Be => Ok(Box::new(PcmDecoder {
            codec: track.codec,
            rate: track.sample_rate,
            channels: track.channels.max(1),
        })),
        Codec::Aac => {
            #[cfg(target_os = "android")]
            {
                if mediacodec::available() {
                    mediacodec::AacCodec::new(track)
                        .map(|c| Box::new(c) as Box<dyn AudioDecoder>)
                } else {
                    Ok(Box::new(AacValidatingStub {
                        rate: track.sample_rate,
                        channels: track.channels.max(1),
                        validated: 0,
                    }))
                }
            }
            #[cfg(not(target_os = "android"))]
            {
                Ok(Box::new(AacValidatingStub {
                    rate: track.sample_rate,
                    channels: track.channels.max(1),
                    validated: 0,
                }))
            }
        }
        _ => Err(DecodeError::NoDecoder("audio codec")),
    }
}

#[derive(Clone, Debug)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub pts_secs: f64,
    pub keyframe: bool,
}

pub trait VideoDecoder {
    fn decode(&mut self, sample: &[u8], pts_secs: f64, sync: bool) -> R<Vec<DecodedFrame>>;
    fn sps_info(&self) -> Option<&SpsInfo>;
}

/// Validating H.264 stub: parses SPS, splits NALs, checks
/// IDR/slice presence, reports dimensions and timing.
/// Produces frames with empty RGBA (no pixel claims) so
/// callers can distinguish "validated" from "decoded".
pub struct H264ValidatingStub {
    sps: SpsInfo,
    nal_length_size: usize,
    pub validated: usize,
    pub idr_seen: usize,
}

impl H264ValidatingStub {
    pub fn new(track: &Track) -> R<Self> {
        let sps_nal = track.sps.first().ok_or(DecodeError::BadStream("no sps".into()))?;
        if track.pps.is_empty() {
            return Err(DecodeError::BadStream("no pps".into()));
        }
        let sps = parse_sps(sps_nal)?;
        Ok(H264ValidatingStub { sps, nal_length_size: track.nal_length_size, validated: 0, idr_seen: 0 })
    }
}

impl VideoDecoder for H264ValidatingStub {
    fn decode(&mut self, sample: &[u8], pts_secs: f64, sync: bool) -> R<Vec<DecodedFrame>> {
        let nals = split_nals(sample, self.nal_length_size)?;
        let mut has_slice = false;
        let mut idr = false;
        for nal in &nals {
            match nal_type(nal) {
                1 => has_slice = true,
                5 => {
                    has_slice = true;
                    idr = true;
                }
                7 => {
                    parse_sps(nal)?;
                }
                _ => {}
            }
        }
        if !has_slice {
            return Err(DecodeError::BadStream("sample without slice".into()));
        }
        if sync && !idr {
            return Err(DecodeError::BadStream("sync sample without IDR".into()));
        }
        self.validated += 1;
        if idr {
            self.idr_seen += 1;
        }
        Ok(vec![DecodedFrame {
            width: self.sps.width,
            height: self.sps.height,
            rgba: Vec::new(),
            pts_secs,
            keyframe: idr,
        }])
    }
    fn sps_info(&self) -> Option<&SpsInfo> {
        Some(&self.sps)
    }
}

pub fn make_video_decoder(track: &Track) -> R<Box<dyn VideoDecoder>> {
    if track.codec != Codec::H264 {
        return Err(DecodeError::NoDecoder("video codec"));
    }
    #[cfg(target_os = "android")]
    {
        if mediacodec::available() {
            mediacodec::H264Codec::new(track).map(|c| Box::new(c) as Box<dyn VideoDecoder>)
        } else {
            H264ValidatingStub::new(track).map(|s| Box::new(s) as Box<dyn VideoDecoder>)
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        H264ValidatingStub::new(track).map(|s| Box::new(s) as Box<dyn VideoDecoder>)
    }
}

/// YUV420 planar/semiplanar to RGBA8 (BT.601 limited range,
/// matching typical MediaCodec output).
pub fn yuv420_to_rgba(
    y_plane: &[u8],
    u_plane: &[u8],
    v_plane: &[u8],
    width: usize,
    height: usize,
    y_stride: usize,
    uv_stride: usize,
    semiplanar: bool,
) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 4];
    for row in 0..height {
        for col in 0..width {
            let y = *y_plane.get(row * y_stride + col).unwrap_or(&0) as f32;
            let uv_row = row / 2;
            let uv_col = col / 2;
            let (u, v) = if semiplanar {
                let base = uv_row * uv_stride + uv_col * 2;
                (
                    *u_plane.get(base).unwrap_or(&128) as f32,
                    *u_plane.get(base + 1).unwrap_or(&128) as f32,
                )
            } else {
                (
                    *u_plane.get(uv_row * uv_stride + uv_col).unwrap_or(&128) as f32,
                    *v_plane.get(uv_row * uv_stride + uv_col).unwrap_or(&128) as f32,
                )
            };
            let yy = 1.164 * (y - 16.0);
            let r = yy + 1.596 * (v - 128.0);
            let g = yy - 0.813 * (v - 128.0) - 0.391 * (u - 128.0);
            let b = yy + 2.018 * (u - 128.0);
            let i = (row * width + col) * 4;
            out[i] = r.clamp(0.0, 255.0) as u8;
            out[i + 1] = g.clamp(0.0, 255.0) as u8;
            out[i + 2] = b.clamp(0.0, 255.0) as u8;
            out[i + 3] = 255;
        }
    }
    out
}

#[cfg(target_os = "android")]
mod mediacodec {
    //! AMediaCodec backend (NDK mediandk), resolved by
    //! dlopen at runtime so statically-linked probe
    //! binaries still link and run (dlopen failure falls
    //! back to the validating stubs). Compile-proven for
    //! aarch64-android; device execution is the gate that
    //! proves pixels/audio on hardware.
    use super::*;
    use std::ffi::{c_char, c_void, CString};
    use std::sync::OnceLock;

    #[repr(C)]
    struct AMediaCodec {
        _opaque: [u8; 0],
    }
    #[repr(C)]
    struct AMediaFormat {
        _opaque: [u8; 0],
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AMediaCodecBufferInfo {
        offset: i32,
        size: i32,
        presentation_time_us: i64,
        flags: u32,
    }

    type CreateFn = unsafe extern "C" fn(*const c_char) -> *mut AMediaCodec;
    type DeleteCodecFn = unsafe extern "C" fn(*mut AMediaCodec) -> i32;
    type ConfigureFn = unsafe extern "C" fn(*mut AMediaCodec, *const AMediaFormat, *mut c_void, *mut c_void, u32) -> i32;
    type SimpleCodecFn = unsafe extern "C" fn(*mut AMediaCodec) -> i32;
    type DequeueInputFn = unsafe extern "C" fn(*mut AMediaCodec, i64) -> i64;
    type GetBufferFn = unsafe extern "C" fn(*mut AMediaCodec, usize, *mut usize) -> *mut u8;
    type QueueInputFn = unsafe extern "C" fn(*mut AMediaCodec, usize, usize, usize, u64, u32) -> i32;
    type DequeueOutputFn = unsafe extern "C" fn(*mut AMediaCodec, *mut AMediaCodecBufferInfo, i64) -> i64;
    type ReleaseOutputFn = unsafe extern "C" fn(*mut AMediaCodec, usize, bool) -> i32;
    type GetOutputFormatFn = unsafe extern "C" fn(*mut AMediaCodec) -> *mut AMediaFormat;
    type FormatNewFn = unsafe extern "C" fn() -> *mut AMediaFormat;
    type FormatDeleteFn = unsafe extern "C" fn(*mut AMediaFormat) -> i32;
    type FormatSetStringFn = unsafe extern "C" fn(*mut AMediaFormat, *const c_char, *const c_char);
    type FormatSetInt32Fn = unsafe extern "C" fn(*mut AMediaFormat, *const c_char, i32);
    type FormatSetBufferFn = unsafe extern "C" fn(*mut AMediaFormat, *const c_char, *const c_void, usize);
    type FormatGetInt32Fn = unsafe extern "C" fn(*const AMediaFormat, *const c_char, *mut i32) -> bool;

    struct Api {
        create: CreateFn,
        delete: DeleteCodecFn,
        configure: ConfigureFn,
        start: SimpleCodecFn,
        stop: SimpleCodecFn,
        dequeue_input: DequeueInputFn,
        get_input: GetBufferFn,
        queue_input: QueueInputFn,
        dequeue_output: DequeueOutputFn,
        get_output: GetBufferFn,
        release_output: ReleaseOutputFn,
        get_output_format: GetOutputFormatFn,
        format_new: FormatNewFn,
        format_delete: FormatDeleteFn,
        format_set_string: FormatSetStringFn,
        format_set_int32: FormatSetInt32Fn,
        format_set_buffer: FormatSetBufferFn,
        format_get_int32: FormatGetInt32Fn,
    }

    fn api() -> Option<&'static Api> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| unsafe {
            let lib_name = CString::new("libmediandk.so").ok()?;
            let handle = libc::dlopen(lib_name.as_ptr(), libc::RTLD_NOW);
            if handle.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    let c = CString::new($name).ok()?;
                    let p = libc::dlsym(handle, c.as_ptr());
                    if p.is_null() {
                        return None;
                    }
                    std::mem::transmute::<*mut c_void, $ty>(p)
                }};
            }
            Some(Api {
                create: sym!("AMediaCodec_createDecoderByType", CreateFn),
                delete: sym!("AMediaCodec_delete", DeleteCodecFn),
                configure: sym!("AMediaCodec_configure", ConfigureFn),
                start: sym!("AMediaCodec_start", SimpleCodecFn),
                stop: sym!("AMediaCodec_stop", SimpleCodecFn),
                dequeue_input: sym!("AMediaCodec_dequeueInputBuffer", DequeueInputFn),
                get_input: sym!("AMediaCodec_getInputBuffer", GetBufferFn),
                queue_input: sym!("AMediaCodec_queueInputBuffer", QueueInputFn),
                dequeue_output: sym!("AMediaCodec_dequeueOutputBuffer", DequeueOutputFn),
                get_output: sym!("AMediaCodec_getOutputBuffer", GetBufferFn),
                release_output: sym!("AMediaCodec_releaseOutputBuffer", ReleaseOutputFn),
                get_output_format: sym!("AMediaCodec_getOutputFormat", GetOutputFormatFn),
                format_new: sym!("AMediaFormat_new", FormatNewFn),
                format_delete: sym!("AMediaFormat_delete", FormatDeleteFn),
                format_set_string: sym!("AMediaFormat_setString", FormatSetStringFn),
                format_set_int32: sym!("AMediaFormat_setInt32", FormatSetInt32Fn),
                format_set_buffer: sym!("AMediaFormat_setBuffer", FormatSetBufferFn),
                format_get_int32: sym!("AMediaFormat_getInt32", FormatGetInt32Fn),
            })
        })
        .as_ref()
    }

    pub fn available() -> bool {
        api().is_some()
    }

    const AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED: i64 = -2;
    const AMEDIACODEC_INFO_TRY_AGAIN_LATER: i64 = -1;
    const BUFFER_FLAG_KEY_FRAME: u32 = 1;

    fn cstr(s: &str) -> CString {
        CString::new(s).unwrap()
    }

    struct Codec {
        ptr: *mut AMediaCodec,
        api: &'static Api,
    }
    unsafe impl Send for Codec {}

    impl Codec {
        fn new(mime: &str, format: *mut AMediaFormat) -> R<Self> {
            let api = api().ok_or(DecodeError::NoDecoder("mediandk unavailable"))?;
            unsafe {
                let mime_c = cstr(mime);
                let ptr = (api.create)(mime_c.as_ptr());
                if ptr.is_null() {
                    return Err(DecodeError::CodecFailed(format!("create {mime}")));
                }
                let codec = Codec { ptr, api };
                if (api.configure)(ptr, format, std::ptr::null_mut(), std::ptr::null_mut(), 0) != 0 {
                    return Err(DecodeError::CodecFailed("configure".into()));
                }
                if (api.start)(ptr) != 0 {
                    return Err(DecodeError::CodecFailed("start".into()));
                }
                Ok(codec)
            }
        }
        fn feed(&self, data: &[u8], pts_us: u64, keyframe: bool) -> R<()> {
            unsafe {
                let idx = (self.api.dequeue_input)(self.ptr, 10_000);
                if idx < 0 {
                    return Err(DecodeError::CodecFailed("no input buffer".into()));
                }
                let mut cap = 0usize;
                let buf = (self.api.get_input)(self.ptr, idx as usize, &mut cap);
                if buf.is_null() || data.len() > cap {
                    return Err(DecodeError::CodecFailed("input buffer size".into()));
                }
                std::ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
                let flags = if keyframe { BUFFER_FLAG_KEY_FRAME } else { 0 };
                if (self.api.queue_input)(self.ptr, idx as usize, 0, data.len(), pts_us, flags) != 0 {
                    return Err(DecodeError::CodecFailed("queue input".into()));
                }
                Ok(())
            }
        }
        fn drain<F: FnMut(&[u8], i64, bool)>(&self, mut cb: F) {
            unsafe {
                loop {
                    let mut info = AMediaCodecBufferInfo { offset: 0, size: 0, presentation_time_us: 0, flags: 0 };
                    let idx = (self.api.dequeue_output)(self.ptr, &mut info, 0);
                    if idx == AMEDIACODEC_INFO_TRY_AGAIN_LATER {
                        break;
                    }
                    if idx == AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED {
                        continue;
                    }
                    if idx < 0 {
                        break;
                    }
                    let mut cap = 0usize;
                    let buf = (self.api.get_output)(self.ptr, idx as usize, &mut cap);
                    if !buf.is_null() && info.size > 0 {
                        let start = info.offset.max(0) as usize;
                        let slice = std::slice::from_raw_parts(buf.add(start), info.size as usize);
                        cb(slice, info.presentation_time_us, info.flags & BUFFER_FLAG_KEY_FRAME != 0);
                    }
                    (self.api.release_output)(self.ptr, idx as usize, false);
                }
            }
        }
        fn output_int(&self, name: &str) -> Option<i32> {
            unsafe {
                let format = (self.api.get_output_format)(self.ptr);
                if format.is_null() {
                    return None;
                }
                let name_c = cstr(name);
                let mut out = 0i32;
                let ok = (self.api.format_get_int32)(format, name_c.as_ptr(), &mut out);
                (self.api.format_delete)(format);
                if ok { Some(out) } else { None }
            }
        }
    }
    impl Drop for Codec {
        fn drop(&mut self) {
            unsafe {
                (self.api.stop)(self.ptr);
                (self.api.delete)(self.ptr);
            }
        }
    }

    fn make_format() -> R<*mut AMediaFormat> {
        let api = api().ok_or(DecodeError::NoDecoder("mediandk unavailable"))?;
        let format = unsafe { (api.format_new)() };
        if format.is_null() {
            return Err(DecodeError::CodecFailed("format".into()));
        }
        Ok(format)
    }
    fn drop_format(format: *mut AMediaFormat) {
        if let Some(api) = api() {
            unsafe { (api.format_delete)(format) };
        }
    }
    fn set_string(format: *mut AMediaFormat, name: &str, value: &str) {
        if let Some(api) = api() {
            unsafe { (api.format_set_string)(format, cstr(name).as_ptr(), cstr(value).as_ptr()) };
        }
    }
    fn set_int32(format: *mut AMediaFormat, name: &str, value: i32) {
        if let Some(api) = api() {
            unsafe { (api.format_set_int32)(format, cstr(name).as_ptr(), value) };
        }
    }
    fn set_buffer(format: *mut AMediaFormat, name: &str, data: &[u8]) {
        if let Some(api) = api() {
            unsafe {
                (api.format_set_buffer)(format, cstr(name).as_ptr(), data.as_ptr() as *const c_void, data.len())
            };
        }
    }

    pub struct AacCodec {
        codec: Codec,
        rate: u32,
        channels: u16,
        pts_us: u64,
    }
    impl AacCodec {
        pub fn new(track: &Track) -> R<Self> {
            let format = make_format()?;
            set_string(format, "mime", "audio/mp4a-latm");
            set_int32(format, "sample-rate", track.sample_rate as i32);
            set_int32(format, "channel-count", track.channels.max(1) as i32);
            let asc: [u8; 2] = [
                (track.aac_object_type << 3) | (track.aac_sample_rate_index >> 1),
                ((track.aac_sample_rate_index & 1) << 7) | (track.aac_channels << 3),
            ];
            set_buffer(format, "csd-0", &asc);
            let codec = Codec::new("audio/mp4a-latm", format);
            drop_format(format);
            Ok(AacCodec { codec: codec?, rate: track.sample_rate, channels: track.channels.max(1), pts_us: 0 })
        }
    }
    impl AudioDecoder for AacCodec {
        fn decode(&mut self, sample: &[u8]) -> R<Vec<i16>> {
            self.codec.feed(sample, self.pts_us, false)?;
            self.pts_us += 1024 * 1_000_000 / self.rate.max(1) as u64;
            let mut out = Vec::new();
            self.codec.drain(|bytes, _, _| {
                for pair in bytes.chunks_exact(2) {
                    out.push(i16::from_le_bytes([pair[0], pair[1]]));
                }
            });
            Ok(out)
        }
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn channels(&self) -> u16 {
            self.channels
        }
    }

    pub struct H264Codec {
        codec: Codec,
        sps: SpsInfo,
        nal_length_size: usize,
        sps_nal: Vec<u8>,
        pps_nal: Vec<u8>,
    }
    impl H264Codec {
        pub fn new(track: &Track) -> R<Self> {
            let sps_nal = track.sps.first().cloned().ok_or(DecodeError::BadStream("no sps".into()))?;
            let pps_nal = track.pps.first().cloned().ok_or(DecodeError::BadStream("no pps".into()))?;
            let sps = parse_sps(&sps_nal)?;
            let format = make_format()?;
            set_string(format, "mime", "video/avc");
            set_int32(format, "width", sps.width as i32);
            set_int32(format, "height", sps.height as i32);
            let mut csd0 = vec![0u8, 0, 0, 1];
            csd0.extend_from_slice(&sps_nal);
            let mut csd1 = vec![0u8, 0, 0, 1];
            csd1.extend_from_slice(&pps_nal);
            set_buffer(format, "csd-0", &csd0);
            set_buffer(format, "csd-1", &csd1);
            let codec = Codec::new("video/avc", format);
            drop_format(format);
            Ok(H264Codec { codec: codec?, sps, nal_length_size: track.nal_length_size, sps_nal, pps_nal })
        }
        fn annexb(&self, sample: &[u8], sync: bool) -> R<Vec<u8>> {
            let nals = split_nals(sample, self.nal_length_size)?;
            let mut out = Vec::new();
            if sync {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(&self.sps_nal);
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(&self.pps_nal);
            }
            for nal in nals {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(nal);
            }
            Ok(out)
        }
    }
    impl VideoDecoder for H264Codec {
        fn decode(&mut self, sample: &[u8], pts_secs: f64, sync: bool) -> R<Vec<DecodedFrame>> {
            let data = self.annexb(sample, sync)?;
            self.codec.feed(&data, (pts_secs * 1_000_000.0) as u64, sync)?;
            let width = self.codec.output_int("width").unwrap_or(self.sps.width as i32).max(0) as usize;
            let height = self.codec.output_int("height").unwrap_or(self.sps.height as i32).max(0) as usize;
            let stride = self.codec.output_int("stride").unwrap_or(width as i32).max(0) as usize;
            let slice_height = self.codec.output_int("slice-height").unwrap_or(height as i32).max(0) as usize;
            let color = self.codec.output_int("color-format").unwrap_or(21);
            let mut frames = Vec::new();
            let (w, h, st, sh) = (width, height, stride, slice_height);
            self.codec.drain(|bytes, pts_us, keyframe| {
                let y_len = st * sh;
                if bytes.len() < y_len || w == 0 || h == 0 {
                    return;
                }
                let y_plane = &bytes[..y_len];
                let semiplanar = color != 19;
                let rgba = if semiplanar {
                    let uv = &bytes[y_len..];
                    yuv420_to_rgba(y_plane, uv, &[], w, h, st, st, true)
                } else {
                    let uv_stride = st / 2;
                    let u_len = uv_stride * (sh / 2);
                    if bytes.len() < y_len + u_len {
                        return;
                    }
                    let u_plane = &bytes[y_len..y_len + u_len];
                    let v_plane = &bytes[y_len + u_len..];
                    yuv420_to_rgba(y_plane, u_plane, v_plane, w, h, st, uv_stride, false)
                };
                frames.push(DecodedFrame {
                    width: w as u32,
                    height: h as u32,
                    rgba,
                    pts_secs: pts_us as f64 / 1_000_000.0,
                    keyframe,
                });
            });
            Ok(frames)
        }
        fn sps_info(&self) -> Option<&SpsInfo> {
            Some(&self.sps)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::parse;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/../../tests/fixtures/mp4/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(path).expect("mp4 fixture")
    }

    #[test]
    fn pcm_decoder_produces_audible_audio() {
        let data = fixture("h264-pcm.mp4");
        let f = parse(&data).unwrap();
        let a = f.audio_track().unwrap();
        let mut dec = make_audio_decoder(a).unwrap();
        let mut pcm = Vec::new();
        for s in &a.samples {
            pcm.extend(dec.decode(f.sample_bytes(&data, s).unwrap()).unwrap());
        }
        let rms = (pcm.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / pcm.len() as f64).sqrt();
        assert!(rms > 1000.0, "rms {rms}");
    }

    #[test]
    fn aac_stub_validates_then_refuses_typed() {
        let data = fixture("h264-aac.mp4");
        let f = parse(&data).unwrap();
        let a = f.audio_track().unwrap();
        let mut dec = make_audio_decoder(a).unwrap();
        let au = f.sample_bytes(&data, &a.samples[0]).unwrap();
        let err = dec.decode(au).unwrap_err();
        assert!(matches!(err, DecodeError::NoDecoder(_)), "{err}");
    }

    #[test]
    fn h264_stub_validates_idr_and_dimensions() {
        let data = fixture("h264-aac.mp4");
        let f = parse(&data).unwrap();
        let v = f.video_track().unwrap();
        let mut dec = make_video_decoder(v).unwrap();
        assert_eq!(dec.sps_info().map(|s| (s.width, s.height)), Some((320, 240)));
        let first = f.sample_bytes(&data, &v.samples[0]).unwrap();
        let frames = dec.decode(first, 0.0, true).unwrap();
        assert_eq!(frames.len(), 1);
        assert!(frames[0].keyframe);
        assert_eq!((frames[0].width, frames[0].height), (320, 240));
        // A non-sync sample claimed as sync must refuse.
        let third = f.sample_bytes(&data, &v.samples[2]).unwrap();
        assert!(dec.decode(third, 0.066, true).is_err());
    }

    #[test]
    fn yuv_conversion_red() {
        // Y=76,U=85,V=255 ~ red in BT.601 limited.
        let y = vec![76u8; 4];
        let u = vec![85u8; 1];
        let v = vec![255u8; 1];
        let rgba = yuv420_to_rgba(&y, &u, &v, 2, 2, 2, 1, false);
        assert!(rgba[0] > 200 && rgba[1] < 80 && rgba[2] < 80, "{:?}", &rgba[0..4]);
    }
}
