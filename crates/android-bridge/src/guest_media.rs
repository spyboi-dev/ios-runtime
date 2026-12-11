//! Host bridge for the guest WebKit and AVFoundation
//! dylibs (tools/guest-dylib/src/GuestWebKit.m and
//! GuestAVFoundation.m).
//!
//! One multiplexed C function, `_IOSGuestMediaBridge`,
//! at bridge index 1021 (the C_FN table caps at 1024 and
//! 275..=1019 are taken). The guest passes an op code in
//! x0; web ops are 1..=49, player ops 50..=99. Remaining
//! arguments follow the usual bridge convention: integer
//! and pointer arguments in x1.., doubles in v0...
//!
//! Guest objects own their API state; this module owns
//! the host presentation state behind them: parsed web
//! content + JS context per web view, and the media
//! clock + decoded frames + audio sink per player.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use objc_runtime::bridge::BridgeError;
use objc_runtime::direct::{BridgeCore, DirectGate};

use crate::hle_dispatch::HleState;

pub const MEDIA_BRIDGE: u32 = 1021; // nib bridge holds 1020

pub fn media_fn_for_symbol(symbol: &str) -> Option<u32> {
    match symbol {
        "_IOSGuestMediaBridge" => Some(MEDIA_BRIDGE),
        _ => None,
    }
}

/// One block of laid-out web content. The host HTML
/// subset renderer parses guest HTML into these blocks
/// and draws them into the web view's mirror.
#[derive(Clone, Debug)]
pub struct WebBlock {
    pub text: String,
    pub font_size: f64,
    pub bold: bool,
    pub color: [f32; 4],
    pub background: Option<[f32; 4]>,
    pub y: f64,
    pub height: f64,
}

/// Host state behind one guest WKWebView.
pub struct WebState {
    pub blocks: Vec<WebBlock>,
    pub content_height: f64,
    pub scroll_y: f64,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub progress: f64,
    pub js: javascriptcore::JSContext,
    pub delegate: u64,
    pub pending_events: Vec<WebEvent>,
    /// Last loaded HTML source, kept so a frame-width
    /// change can re-run layout without a reload.
    pub html: String,
    /// Layout width the current blocks were laid out at.
    pub laid_width: f64,
    /// Guest address of the web view's scroll view (the
    /// host scroll mirror offset drives rendering).
    pub scroll_addr: u64,
    pub nav_counter: u64,
}

#[derive(Clone, Debug)]
pub enum WebEvent {
    DidStart,
    DidFinish,
    DidFail(String),
}

impl WebState {
    pub fn new() -> Self {
        WebState {
            blocks: Vec::new(),
            content_height: 0.0,
            scroll_y: 0.0,
            url: String::new(),
            title: String::new(),
            loading: false,
            progress: 0.0,
            js: javascriptcore::JSContext::new(),
            delegate: 0,
            pending_events: Vec::new(),
            html: String::new(),
            laid_width: 0.0,
            scroll_addr: 0,
            nav_counter: 0,
        }
    }
}

/// One decoded video frame (RGBA8).
#[derive(Clone, Debug)]
pub struct MediaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Host state behind one guest AVPlayer.
pub struct PlayerState {
    pub frames: Vec<MediaFrame>,
    pub frame_rate: f64,
    pub audio_samples: Vec<i16>,
    pub audio_channels: u16,
    pub audio_rate: u32,
    pub duration: f64,
    pub current_time: f64,
    pub rate: f64,
    pub playing: bool,
    pub volume: f64,
    pub muted: bool,
    pub layer: u64,
    pub item: u64,
    pub observers: Vec<TimeObserver>,
    pub audio_played: usize,
    pub sink: avfoundation::audio_output::WavFileSink,
    pub ended: bool,
    pub next_observer_id: u64,
    /// Guest buffer holding the CMTime struct passed to
    /// periodic-observer blocks (24 bytes, allocated once).
    pub cmtime_buf: u64,
    /// MP4 video dimensions (reported even when frames
    /// are validated but not pixel-decoded on this host).
    pub video_width: u32,
    pub video_height: u32,
    /// Per-frame presentation times for MP4 assets.
    pub frame_times: Vec<f64>,
    /// Video sample index the last seek landed on
    /// (keyframe seek), usize::MAX when never seeked.
    pub last_seek_sample: usize,
    /// MP4 track facts for probes/diagnostics.
    pub mp4_video_samples: usize,
    pub mp4_audio_samples: usize,
    pub mp4_audio_codec: String,
    mp4_video_track: Option<avfoundation::mp4::Track>,
}

pub struct TimeObserver {
    pub interval: f64,
    pub block: u64,
    pub last_fired: f64,
    pub id: u64,
}

impl PlayerState {
    pub fn new() -> Self {
        PlayerState {
            frames: Vec::new(),
            frame_rate: 30.0,
            audio_samples: Vec::new(),
            audio_channels: 1,
            audio_rate: 8000,
            duration: 0.0,
            current_time: 0.0,
            rate: 0.0,
            playing: false,
            volume: 1.0,
            muted: false,
            layer: 0,
            item: 0,
            observers: Vec::new(),
            audio_played: 0,
            sink: avfoundation::audio_output::WavFileSink::new(1),
            ended: false,
            next_observer_id: 1,
            cmtime_buf: 0,
            video_width: 0,
            video_height: 0,
            frame_times: Vec::new(),
            last_seek_sample: usize::MAX,
            mp4_video_samples: 0,
            mp4_audio_samples: 0,
            mp4_audio_codec: String::new(),
            mp4_video_track: None,
        }
    }

    pub fn frame_index(&self) -> usize {
        if self.frames.is_empty() {
            return 0;
        }
        if !self.frame_times.is_empty() {
            let mut idx = 0usize;
            for (i, t) in self.frame_times.iter().enumerate() {
                if *t <= self.current_time {
                    idx = i;
                } else {
                    break;
                }
            }
            return idx.min(self.frames.len() - 1);
        }
        let idx = (self.current_time * self.frame_rate) as usize;
        idx.min(self.frames.len() - 1)
    }

    /// Load media bytes (AVFX, WAV, or MP4) into this
    /// player. Returns false when the container does not
    /// parse. MP4 audio decodes through the decoder
    /// interface (PCM in-process; AAC via MediaCodec on
    /// Android, typed refusal on host stub); MP4 video
    /// frames with pixels come from the decoder, while
    /// validated-only frames still set dimensions, frame
    /// times, and duration.
    pub fn load_bytes(&mut self, bytes: &[u8]) -> bool {
        let Some(parsed) = parse_media(bytes) else {
            return false;
        };
        self.frames = parsed.frames;
        self.frame_rate = parsed.frame_rate;
        self.audio_samples = parsed.audio;
        self.audio_channels = parsed.channels;
        self.audio_rate = parsed.rate;
        self.duration = parsed.duration;
        self.video_width = parsed.video_width;
        self.video_height = parsed.video_height;
        self.frame_times = parsed.frame_times;
        self.mp4_video_samples = parsed.mp4_video_samples;
        self.mp4_audio_samples = parsed.mp4_audio_samples;
        self.mp4_audio_codec = parsed.mp4_audio_codec;
        self.mp4_video_track = parsed.mp4_video_track;
        self.current_time = 0.0;
        self.playing = false;
        self.rate = 0.0;
        self.ended = false;
        self.last_seek_sample = usize::MAX;
        self.sink = avfoundation::audio_output::WavFileSink::new(parsed.channels.max(1));
        self.audio_played = 0;
        for observer in self.observers.iter_mut() {
            observer.last_fired = 0.0;
        }
        true
    }

    /// Seek to a time; for MP4 assets records the keyframe
    /// sample the seek lands on.
    pub fn seek_to(&mut self, target: f64) {
        self.current_time = target;
        if let Some(track) = &self.mp4_video_track {
            self.last_seek_sample = track.seek_sample(target);
        }
    }

    /// Advance the playback clock by dt seconds (the same
    /// tick the render path drives). Returns true at end.
    pub fn advance(&mut self, dt: f64) -> bool {
        let (_firings, _span) = tick_player_state(self, dt);
        self.ended
    }

    /// RMS of the audio fed to the sink so far.
    pub fn played_audio_rms(&self) -> f64 {
        let samples = self.sink.samples();
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    }
}

pub fn call_media_fn(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    let op = gate.x[0];
    gate.x[0] = 0;
    match op {
        1..=49 => call_web_op(cell, core, gate, op),
        50..=99 => call_player_op(cell, core, gate, op),
        _ => Ok(()),
    }
}

/// Web ops (1..=13). Arguments: x1 web view address,
/// then per-op integer/pointer args in x2.. and the
/// double arg in v0. Integer results return in x0;
/// double results return in v0 with the same bits in x0
/// (the guest bridge prototype returns long).
fn call_web_op(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    gate: &mut DirectGate,
    op: u64,
) -> Result<(), BridgeError> {
    let x = gate.x;
    let web_addr = x[1];
    match op {
        // 1 created: x2 = scroll view guest address.
        1 => {
            let mut state = cell.borrow_mut();
            {
                let web = web_state(&mut state, web_addr);
                web.scroll_addr = x[2];
            }
            render_web(&mut state, web_addr);
        }
        // 2 loadHTML: x2 = UTF-8 ptr, x3 = byte length.
        // Returns the navigation id.
        2 => {
            let html = read_guest_string(core, x[2], x[3]);
            let mut state = cell.borrow_mut();
            let width = mirror_width(&state, web_addr);
            let nav = {
                let web = web_state(&mut state, web_addr);
                web.html = html;
                web.url = "about:blank".to_string();
                apply_page(web, width);
                web.pending_events = vec![WebEvent::DidStart, WebEvent::DidFinish];
                web.nav_counter += 1;
                web.nav_counter
            };
            render_web(&mut state, web_addr);
            gate.x[0] = nav;
        }
        // 3 loadRequest: x2 = URL UTF-8 ptr, x3 = length.
        // data: URLs decode to HTML, about:blank succeeds
        // empty, everything else fails (no network stack
        // behind the guest web view). Returns nav id.
        3 => {
            let url = read_guest_string(core, x[2], x[3]);
            let mut state = cell.borrow_mut();
            let width = mirror_width(&state, web_addr);
            let nav = {
                let web = web_state(&mut state, web_addr);
                web.url = url.clone();
                web.nav_counter += 1;
                if let Some(html) = decode_data_url(&url) {
                    web.html = html;
                    apply_page(web, width);
                    web.pending_events = vec![WebEvent::DidStart, WebEvent::DidFinish];
                } else if url == "about:blank" || url.is_empty() {
                    web.html = String::new();
                    apply_page(web, width);
                    web.pending_events = vec![WebEvent::DidStart, WebEvent::DidFinish];
                } else {
                    web.loading = false;
                    web.progress = 0.0;
                    web.pending_events = vec![
                        WebEvent::DidStart,
                        WebEvent::DidFail(format!("unsupported URL scheme: {url}")),
                    ];
                }
                web.nav_counter
            };
            render_web(&mut state, web_addr);
            gate.x[0] = nav;
        }
        // 4 evalJS: x2 = script ptr, x3 = length,
        // x4 = out buffer, x5 = capacity. Writes a tagged
        // repr (tag byte + payload) and returns its byte
        // length, or -1 when the script threw.
        4 => {
            let script = read_guest_string(core, x[2], x[3]);
            let mut state = cell.borrow_mut();
            let web = web_state(&mut state, web_addr);
            match web.js.evaluate_script(&script) {
                Ok(value) => {
                    let repr = js_repr(&value);
                    let cap = x[5] as usize;
                    let write_len = repr.len().min(cap);
                    let _ = core.write_bytes(x[4], &repr.as_bytes()[..write_len]);
                    gate.x[0] = write_len as u64;
                    // A script may have set document.title.
                    if let Ok(javascriptcore::JSValue::String(title)) =
                        web.js.evaluate_script("document.title")
                    {
                        web.title = title;
                    }
                }
                Err(_) => {
                    gate.x[0] = u64::MAX; // -1
                }
            }
        }
        // 5 setScroll: v0 = content offset y. Re-renders
        // the mirror shifted by the scroll offset.
        5 => {
            let y = crate::guest_uikit::double_at(gate, 0);
            let mut state = cell.borrow_mut();
            web_state(&mut state, web_addr).scroll_y = y.max(0.0);
            render_web(&mut state, web_addr);
        }
        // 7 title / 8 url: x2 = out buffer, x3 = capacity.
        // Returns bytes written.
        7 | 8 => {
            let mut state = cell.borrow_mut();
            let web = web_state(&mut state, web_addr);
            let text = if op == 7 { web.title.clone() } else { web.url.clone() };
            let cap = x[3] as usize;
            let write_len = text.len().min(cap);
            let _ = core.write_bytes(x[2], &text.as_bytes()[..write_len]);
            gate.x[0] = write_len as u64;
        }
        // 10 loading: x0 = 1 while a load is in flight.
        // Loads complete synchronously, so this is 0
        // outside the load call itself.
        10 => {
            let mut state = cell.borrow_mut();
            gate.x[0] = u64::from(web_state(&mut state, web_addr).loading);
        }
        // 11 setDelegate: x2 = delegate guest address.
        // Delivery stays guest-side (the guest polls
        // op 12); the host records the address only.
        11 => {
            let mut state = cell.borrow_mut();
            web_state(&mut state, web_addr).delegate = x[2];
        }
        // 12 pollEvent: x0 = 0 none, 1 didStart,
        // 2 didFinish, 3 didFail.
        12 => {
            let mut state = cell.borrow_mut();
            let web = web_state(&mut state, web_addr);
            gate.x[0] = if web.pending_events.is_empty() {
                0
            } else {
                match web.pending_events.remove(0) {
                    WebEvent::DidStart => 1,
                    WebEvent::DidFinish => 2,
                    WebEvent::DidFail(_) => 3,
                }
            };
        }
        _ => {}
    }
    // Double-returning ops: 6 getScroll, 9 progress,
    // 13 contentHeight.
    if matches!(op, 6 | 9 | 13) {
        let mut state = cell.borrow_mut();
        let web = web_state(&mut state, web_addr);
        let value = match op {
            6 => web.scroll_y,
            9 => web.progress,
            _ => web.content_height,
        };
        gate.v[0] = value.to_bits() as u128;
        gate.x[0] = value.to_bits();
    }
    Ok(())
}

fn read_guest_string(core: &BridgeCore, ptr: u64, len: u64) -> String {
    if ptr == 0 || len == 0 {
        return String::new();
    }
    let len = (len as usize).min(1 << 20);
    match core.read_bytes(ptr, len) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    }
}

/// Tagged JS result repr for the guest: one tag byte
/// (s string, n number, b bool, u undefined, 0 null)
/// followed by the payload text.
fn js_repr(value: &javascriptcore::JSValue) -> String {
    use javascriptcore::JSValue;
    match value {
        JSValue::String(s) => format!("s{s}"),
        JSValue::Number(n) => {
            if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e15 {
                format!("n{}", *n as i64)
            } else {
                format!("n{n}")
            }
        }
        JSValue::Boolean(b) => format!("b{b}"),
        JSValue::Undefined => "uundefined".to_string(),
        JSValue::Null => "0null".to_string(),
        JSValue::Object(_) | JSValue::ObjectHandle(_) => "s[object Object]".to_string(),
    }
}

fn js_string_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Parse `web.html` at `width`, refresh title, blocks,
/// content height, load state, and the JS document.
fn apply_page(web: &mut WebState, width: f64) {
    let page = parse_html(&web.html, width);
    web.title = page.title;
    web.blocks = page.blocks;
    web.content_height = page.content_height;
    web.laid_width = width;
    web.scroll_y = 0.0;
    web.loading = false;
    web.progress = 1.0;
    web.js = javascriptcore::JSContext::new();
    let setup = format!(
        "var document = {{title: {}, URL: {}}}; var window = {{document: document}};",
        js_string_literal(&web.title),
        js_string_literal(&web.url)
    );
    let _ = web.js.evaluate_script(&setup);
}

fn mirror_width(state: &HleState, web_addr: u64) -> f64 {
    if let Some(handle) = state.guest_views.get(&web_addr) {
        if let Ok(view) = state.uikit.view(uikit::ViewId(*handle as u32)) {
            let width = view.frame.width() as f64;
            if width > 0.0 {
                return width;
            }
        }
    }
    320.0
}

/// Render the web blocks into the mirror view's layer
/// contents, shifted by the scroll offset. The offset
/// comes from the host scroll mirror when it exists
/// (the guest scroll view mirrors its offset there),
/// falling back to the bridge-reported scroll_y. A
/// width change since layout re-runs the parser.
fn render_web(state: &mut HleState, web_addr: u64) {
    let Some(handle) = state.guest_views.get(&web_addr).copied() else {
        return;
    };
    let view_id = uikit::ViewId(handle as u32);
    let (width, height) = match state.uikit.view(view_id) {
        Ok(view) => (view.frame.width() as f64, view.frame.height() as f64),
        Err(_) => return,
    };
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    // Scroll offset from the host scroll mirror.
    let mirror_scroll = {
        let scroll_addr = state.media_web.get(&web_addr).map(|w| w.scroll_addr).unwrap_or(0);
        state
            .guest_views
            .get(&scroll_addr)
            .and_then(|scroll_handle| {
                state
                    .uikit
                    .scroll_views
                    .get(&uikit::ViewId(*scroll_handle as u32))
                    .map(|scroll| scroll.content_offset.y as f64)
            })
    };
    let (blocks, scroll_y) = {
        let web = web_state(state, web_addr);
        if (web.laid_width - width).abs() > 0.5 && !web.html.is_empty() {
            let html = web.html.clone();
            let page = parse_html(&html, width);
            web.blocks = page.blocks;
            web.content_height = page.content_height;
            web.laid_width = width;
        }
        let max_scroll = (web.content_height - height).max(0.0);
        let scroll_y = mirror_scroll.unwrap_or(web.scroll_y).clamp(0.0, max_scroll);
        web.scroll_y = scroll_y;
        (web.blocks.clone(), scroll_y)
    };
    let scale = 2.0f32;
    let px_w = (width as f32 * scale).round().clamp(1.0, 8192.0) as usize;
    let px_h = (height as f32 * scale).round().clamp(1.0, 8192.0) as usize;
    let Ok(mut ctx) = coregraphics::CGContext::new(px_w, px_h) else {
        return;
    };
    ctx.scale_ctm(scale, scale);
    ctx.clear(coregraphics::CGColor::white());
    for block in &blocks {
        let top = block.y - scroll_y;
        if top + block.height < 0.0 || top > height {
            continue;
        }
        if let Some(bg) = block.background {
            ctx.set_fill_color(coregraphics::CGColor::new(bg[0], bg[1], bg[2], bg[3]));
            ctx.fill_rect(coregraphics::CGRect::new(0.0, top as f32, width as f32, block.height as f32));
        }
        if block.text.is_empty() {
            continue;
        }
        let font = web_font(block.font_size, block.bold);
        let line_height = font.line_height() as f64;
        let pad = if block.background.is_some() { 6.0 } else { 0.0 };
        let color = coregraphics::CGColor::new(block.color[0], block.color[1], block.color[2], block.color[3]);
        let lines = wrap_lines(&block.text, &font, (width - 16.0).max(8.0));
        for (index, line) in lines.iter().enumerate() {
            let y = top + pad + index as f64 * line_height;
            ctx.draw_text(line, coregraphics::CGPoint::new(8.0, y as f32), &font, color);
        }
    }
    let image = coregraphics::CGImage::from_context(&ctx);
    if let Ok(view) = state.uikit.view_mut(view_id) {
        view.background_color = Some(coregraphics::CGColor::white());
        view.layer.contents = Some(image);
        view.layer.contents_gravity = "resize".to_string();
        view.layer.contents_scale = scale;
    }
}

fn web_font(size: f64, bold: bool) -> coregraphics::CGFont {
    coregraphics::CGFont::styled(
        "Web",
        size as f32,
        if bold { 0.4 } else { 0.0 },
        false,
        false,
        false,
    )
}

/// Greedy word wrap with real font metrics; words wider
/// than the line hard-split by character.
fn wrap_lines(text: &str, font: &coregraphics::CGFont, max_width: f64) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split(' ') {
        if word.is_empty() {
            continue;
        }
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        if (font.measure_text(&candidate) as f64) <= max_width {
            current = candidate;
            continue;
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }
        if (font.measure_text(word) as f64) <= max_width {
            current = word.to_string();
        } else {
            let mut piece = String::new();
            for ch in word.chars() {
                let next = format!("{piece}{ch}");
                if (font.measure_text(&next) as f64) > max_width && !piece.is_empty() {
                    lines.push(std::mem::take(&mut piece));
                    piece.push(ch);
                } else {
                    piece = next;
                }
            }
            current = piece;
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

// --- HTML subset parser -----------------------------------
//
// Block elements h1/h2/h3/p/div (plus implicit body
// text), inline span/b/strong/i/em/a/font, br, and the
// title tag. Inline style supports color,
// background-color, font-size, and font-weight.
// Script/style/head content and unknown elements are
// skipped or treated as transparent inline wrappers;
// there is no CSS cascade, no tables, no images, and
// no link navigation.

pub struct ParsedPage {
    pub title: String,
    pub blocks: Vec<WebBlock>,
    pub content_height: f64,
}

#[derive(Clone)]
struct BlockFrame {
    tag: String,
    size: f64,
    bold: bool,
    color: [f32; 4],
    background: Option<[f32; 4]>,
    margin_top: f64,
    margin_bottom: f64,
    buffer: String,
    buffer_style: Option<(f64, bool, [f32; 4])>,
}

#[derive(Clone, Default)]
struct InlineStyle {
    size: Option<f64>,
    bold: Option<bool>,
    color: Option<[f32; 4]>,
}

pub fn parse_html(html: &str, width: f64) -> ParsedPage {
    let mut title = String::new();
    let mut blocks: Vec<WebBlock> = Vec::new();
    let mut cursor = 8.0f64;
    let mut stack: Vec<BlockFrame> = vec![body_frame()];
    let mut inline: Vec<InlineStyle> = Vec::new();
    let mut skip_depth = 0usize;
    let mut in_title = false;

    let mut flush = |frame: &mut BlockFrame, blocks: &mut Vec<WebBlock>, cursor: &mut f64| {
        let text = collapse_ws(&frame.buffer);
        frame.buffer.clear();
        let style = frame.buffer_style.take();
        if text.is_empty() && frame.background.is_none() {
            return;
        }
        let (size, bold, color) = style.unwrap_or((frame.size, frame.bold, frame.color));
        let font = web_font(size, bold);
        let line_height = font.line_height() as f64;
        let lines = if text.is_empty() {
            1
        } else {
            wrap_lines(&text, &font, (width - 16.0).max(8.0)).len()
        };
        let pad = if frame.background.is_some() { 12.0 } else { 0.0 };
        let height = lines as f64 * line_height + pad;
        let y = *cursor + frame.margin_top;
        blocks.push(WebBlock {
            text,
            font_size: size,
            bold,
            color,
            background: frame.background,
            y,
            height,
        });
        *cursor = y + height + frame.margin_bottom;
    };

    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Comment.
            if html[i..].starts_with("<!--") {
                match html[i + 4..].find("-->") {
                    Some(end) => i += 4 + end + 3,
                    None => break,
                }
                continue;
            }
            let Some(close) = html[i..].find('>') else { break };
            let raw_tag = &html[i + 1..i + close];
            i += close + 1;
            let closing = raw_tag.starts_with('/');
            let tag_body = raw_tag.trim_start_matches('/').trim();
            let name_end = tag_body
                .find(|c: char| c.is_whitespace() || c == '/')
                .unwrap_or(tag_body.len());
            let name = tag_body[..name_end].to_ascii_lowercase();
            let style_attr = parse_style_attr(tag_body);
            let self_closing = raw_tag.ends_with('/');

            if matches!(name.as_str(), "script" | "style" | "noscript" | "svg" | "iframe" | "form" | "select" | "textarea" | "button" | "head") {
                if closing {
                    skip_depth = skip_depth.saturating_sub(1);
                } else if !self_closing {
                    skip_depth += 1;
                }
                continue;
            }
            if name == "title" {
                in_title = !closing;
                continue;
            }
            if skip_depth > 0 {
                continue;
            }
            match name.as_str() {
                "br" => {
                    if !closing {
                        let frame = stack.last_mut().expect("body frame");
                        if collapse_ws(&frame.buffer).is_empty() {
                            let font = web_font(frame.size, frame.bold);
                            let height = font.line_height() as f64;
                            let y = cursor + frame.margin_top;
                            blocks.push(WebBlock {
                                text: String::new(),
                                font_size: frame.size,
                                bold: frame.bold,
                                color: frame.color,
                                background: frame.background,
                                y,
                                height,
                            });
                            cursor = y + height + frame.margin_bottom;
                        } else {
                            flush(frame, &mut blocks, &mut cursor);
                        }
                    }
                }
                "h1" | "h2" | "h3" | "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "ul" | "ol" | "li" | "blockquote" => {
                    if closing {
                        // Flush frames up to the matching tag.
                        while stack.len() > 1 {
                            let mut frame = stack.pop().expect("frame");
                            let matched = frame.tag == name;
                            flush(&mut frame, &mut blocks, &mut cursor);
                            if matched {
                                break;
                            }
                        }
                    } else {
                        // Parent text flushes before a child block.
                        {
                            let parent = stack.last_mut().expect("body frame");
                            if !collapse_ws(&parent.buffer).is_empty() {
                                flush(parent, &mut blocks, &mut cursor);
                            }
                        }
                        let parent = stack.last().expect("body frame").clone();
                        stack.push(block_frame(&name, &parent, &style_attr));
                        if self_closing {
                            let mut frame = stack.pop().expect("frame");
                            flush(&mut frame, &mut blocks, &mut cursor);
                        }
                    }
                }
                "span" | "a" | "font" | "b" | "strong" | "i" | "em" | "small" | "code" | "u" | "s" => {
                    if closing {
                        inline.pop();
                    } else if !self_closing {
                        let mut entry = InlineStyle::default();
                        if matches!(name.as_str(), "b" | "strong") {
                            entry.bold = Some(true);
                        }
                        if name == "small" {
                            entry.size = Some(13.0);
                        }
                        if name == "code" {
                            entry.size = Some(14.0);
                        }
                        apply_style(&style_attr, &mut entry.size, &mut entry.bold, &mut entry.color, &mut None);
                        inline.push(entry);
                    }
                }
                "html" | "body" => {
                    if !closing {
                        if let Some(bg) = style_attr.background {
                            let frame = stack.first_mut().expect("body frame");
                            frame.background = Some(bg);
                        }
                    }
                }
                _ => {}
            }
        } else {
            let next = html[i..].find('<').map(|at| i + at).unwrap_or(bytes.len());
            let raw_text = &html[i..next];
            i = next;
            let text = decode_entities(raw_text);
            if in_title {
                title.push_str(&text);
                continue;
            }
            if skip_depth > 0 {
                continue;
            }
            if text.trim().is_empty() {
                continue;
            }
            let frame = stack.last_mut().expect("body frame");
            if frame.buffer_style.is_none() {
                let mut size = frame.size;
                let mut bold = frame.bold;
                let mut color = frame.color;
                for entry in &inline {
                    if let Some(s) = entry.size {
                        size = s;
                    }
                    if let Some(b) = entry.bold {
                        bold = b;
                    }
                    if let Some(c) = entry.color {
                        color = c;
                    }
                }
                frame.buffer_style = Some((size, bold, color));
            }
            if !frame.buffer.is_empty() && !frame.buffer.ends_with(' ') {
                frame.buffer.push(' ');
            }
            frame.buffer.push_str(text.trim());
        }
    }
    while stack.len() > 1 {
        let mut frame = stack.pop().expect("frame");
        flush(&mut frame, &mut blocks, &mut cursor);
    }
    {
        let frame = stack.last_mut().expect("body frame");
        flush(frame, &mut blocks, &mut cursor);
    }
    ParsedPage {
        title: collapse_ws(&title),
        blocks,
        content_height: cursor + 8.0,
    }
}

fn body_frame() -> BlockFrame {
    BlockFrame {
        tag: "body".to_string(),
        size: 16.0,
        bold: false,
        color: [0.0, 0.0, 0.0, 1.0],
        background: None,
        margin_top: 2.0,
        margin_bottom: 2.0,
        buffer: String::new(),
        buffer_style: None,
    }
}

fn block_frame(tag: &str, parent: &BlockFrame, style: &StyleAttr) -> BlockFrame {
    let (size, bold, margin_top, margin_bottom) = match tag {
        "h1" => (32.0, true, 10.0, 6.0),
        "h2" => (24.0, true, 8.0, 5.0),
        "h3" => (19.0, true, 7.0, 4.0),
        "p" | "li" | "blockquote" => (16.0, false, 4.0, 4.0),
        _ => (parent.size, parent.bold, 4.0, 4.0),
    };
    let mut frame = BlockFrame {
        tag: tag.to_string(),
        size,
        bold,
        color: parent.color,
        background: None,
        margin_top,
        margin_bottom,
        buffer: String::new(),
        buffer_style: None,
    };
    if let Some(s) = style.size {
        frame.size = s;
    }
    if let Some(b) = style.bold {
        frame.bold = b;
    }
    if let Some(c) = style.color {
        frame.color = c;
    }
    frame.background = style.background;
    frame
}

#[derive(Default)]
struct StyleAttr {
    size: Option<f64>,
    bold: Option<bool>,
    color: Option<[f32; 4]>,
    background: Option<[f32; 4]>,
}

fn apply_style(
    style: &StyleAttr,
    size: &mut Option<f64>,
    bold: &mut Option<bool>,
    color: &mut Option<[f32; 4]>,
    background: &mut Option<[f32; 4]>,
) {
    if style.size.is_some() {
        *size = style.size;
    }
    if style.bold.is_some() {
        *bold = style.bold;
    }
    if style.color.is_some() {
        *color = style.color;
    }
    if style.background.is_some() {
        *background = style.background;
    }
}

fn parse_style_attr(tag_body: &str) -> StyleAttr {
    let mut style = StyleAttr::default();
    let lower = tag_body.to_ascii_lowercase();
    let Some(at) = lower.find("style") else { return style };
    let rest = &tag_body[at + 5..];
    let Some(eq) = rest.find('=') else { return style };
    let rest = rest[eq + 1..].trim_start();
    let value = if let Some(stripped) = rest.strip_prefix('"') {
        stripped.split('"').next().unwrap_or("")
    } else if let Some(stripped) = rest.strip_prefix('\'') {
        stripped.split('\'').next().unwrap_or("")
    } else {
        rest.split_whitespace().next().unwrap_or("")
    };
    for decl in value.split(';') {
        let Some((key, val)) = decl.split_once(':') else { continue };
        let key = key.trim().to_ascii_lowercase();
        let val = val.trim();
        match key.as_str() {
            "color" => style.color = parse_color(val),
            "background-color" | "background" => style.background = parse_color(val),
            "font-size" => style.size = parse_font_size(val),
            "font-weight" => {
                style.bold = Some(matches!(val.to_ascii_lowercase().as_str(), "bold" | "bolder")
                    || val.parse::<u32>().map(|w| w >= 600).unwrap_or(false));
            }
            _ => {}
        }
    }
    style
}

fn parse_font_size(value: &str) -> Option<f64> {
    let value = value.trim().to_ascii_lowercase();
    let number: String = value.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let parsed: f64 = number.parse().ok()?;
    if value.ends_with("em") {
        Some(parsed * 16.0)
    } else {
        Some(parsed)
    }
}

fn parse_color(value: &str) -> Option<[f32; 4]> {
    let value = value.trim().to_ascii_lowercase();
    let named: [(&str, [f32; 4]); 24] = [
        ("black", [0.0, 0.0, 0.0, 1.0]),
        ("white", [1.0, 1.0, 1.0, 1.0]),
        ("red", [1.0, 0.0, 0.0, 1.0]),
        ("green", [0.0, 0.5, 0.0, 1.0]),
        ("blue", [0.0, 0.0, 1.0, 1.0]),
        ("yellow", [1.0, 1.0, 0.0, 1.0]),
        ("orange", [1.0, 0.65, 0.0, 1.0]),
        ("purple", [0.5, 0.0, 0.5, 1.0]),
        ("pink", [1.0, 0.75, 0.8, 1.0]),
        ("gray", [0.5, 0.5, 0.5, 1.0]),
        ("grey", [0.5, 0.5, 0.5, 1.0]),
        ("silver", [0.75, 0.75, 0.75, 1.0]),
        ("maroon", [0.5, 0.0, 0.0, 1.0]),
        ("navy", [0.0, 0.0, 0.5, 1.0]),
        ("teal", [0.0, 0.5, 0.5, 1.0]),
        ("lime", [0.0, 1.0, 0.0, 1.0]),
        ("aqua", [0.0, 1.0, 1.0, 1.0]),
        ("cyan", [0.0, 1.0, 1.0, 1.0]),
        ("magenta", [1.0, 0.0, 1.0, 1.0]),
        ("fuchsia", [1.0, 0.0, 1.0, 1.0]),
        ("olive", [0.5, 0.5, 0.0, 1.0]),
        ("brown", [0.65, 0.16, 0.16, 1.0]),
        ("transparent", [0.0, 0.0, 0.0, 0.0]),
        ("gold", [1.0, 0.84, 0.0, 1.0]),
    ];
    for (name, color) in named {
        if value == name {
            return Some(color);
        }
    }
    if let Some(hex) = value.strip_prefix('#') {
        let hex = hex.trim();
        if hex.len() == 3 {
            let mut out = [0.0f32; 4];
            for (i, ch) in hex.chars().enumerate() {
                let digit = ch.to_digit(16)? as f32;
                out[i] = (digit * 16.0 + digit) / 255.0;
            }
            out[3] = 1.0;
            return Some(out);
        }
        if hex.len() == 6 || hex.len() == 8 {
            let mut out = [0.0f32; 4];
            for i in 0..3 {
                out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()? as f32 / 255.0;
            }
            out[3] = if hex.len() == 8 {
                u8::from_str_radix(&hex[6..8], 16).ok()? as f32 / 255.0
            } else {
                1.0
            };
            return Some(out);
        }
        return None;
    }
    if let Some(inner) = value.strip_prefix("rgb(").and_then(|v| v.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() == 3 {
            let mut out = [0.0f32; 4];
            for i in 0..3 {
                out[i] = parts[i].trim().parse::<f32>().ok()? / 255.0;
            }
            out[3] = 1.0;
            return Some(out);
        }
    }
    if let Some(inner) = value.strip_prefix("rgba(").and_then(|v| v.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() == 4 {
            let mut out = [0.0f32; 4];
            for i in 0..3 {
                out[i] = parts[i].trim().parse::<f32>().ok()? / 255.0;
            }
            out[3] = parts[3].trim().parse::<f32>().ok()?;
            return Some(out);
        }
    }
    None
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        let Some(semi) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        if semi > 10 {
            out.push('&');
            rest = &after[1..];
            continue;
        }
        let entity = &after[1..semi];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            "nbsp" => out.push(' '),
            _ => {
                if let Some(num) = entity.strip_prefix('#') {
                    if let Ok(code) = num.parse::<u32>() {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                } else {
                    out.push_str(&after[..=semi]);
                }
            }
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

/// Decode a data: URL to HTML text. Supports base64
/// and percent-encoded payloads.
fn decode_data_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("data:")?;
    let comma = rest.find(',')?;
    let meta = &rest[..comma];
    let payload = &rest[comma + 1..];
    if meta.to_ascii_lowercase().contains(";base64") {
        let bytes = base64_decode(payload)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        Some(String::from_utf8_lossy(&percent_decode(payload)).into_owned())
    }
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some((byte - b'A') as u32),
            b'a'..=b'z' => Some((byte - b'a' + 26) as u32),
            b'0'..=b'9' => Some((byte - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        acc = (acc << 6) | value(byte)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

// --- AVPlayer host side ---------------------------------------
//
// Player ops (x0 = op, x1 = player address, x2/x3 integer
// arguments, v0 double argument; integer results in x0,
// double results in v0):
//   50 created, 51 loadAssetPath(x2=path, x3=len) -> ok,
//   52 play, 53 pause, 54 seek(v0), 55 currentTime -> v0,
//   56 duration -> v0, 57 rate -> v0, 58 setRate(v0),
//   59 setLayer(x2=layer), 60 addTimeObserver(v0, x2=block)
//   -> id, 61 removeTimeObserver(x2=id), 62 tick(v0=dt)
//   -> ended, 63 audioPlayed -> sink sample count,
//   64 setVolume(v0), 65 setMuted(x2), 66 frameSize ->
//   (w<<32)|h, 67 assetDuration(x2=path, x3=len) -> v0,
//   68 assetFrameSize(x2=path, x3=len) -> (w<<32)|h.
//
// Containers decoded host-side: the AVFX test container
// (magic, u32 width, u32 height, u32 fps_milli, u32
// frame_count, u32 wav_len, WAV bytes, RGBA frames) and
// bare WAV files (audio-only assets), and MP4 files
// (ISO-BMFF demux in avfoundation::mp4; PCM audio
// decodes in-process, AAC/H.264 decode through
// MediaCodec on Android with validating stubs
// elsewhere — see avfoundation::decode). WAV decoding
// is real PCM16 at any rate/channel count.
//
// Ticking is deterministic: the session render path ticks
// every playing player by a fixed 1/60 s per render (see
// tick_players), and op 62 ticks one player by an explicit
// dt. Wall-clock playback timing is not modeled.

use avfoundation::audio_output::AudioSink;

fn double_at(gate: &DirectGate, index: usize) -> f64 {
    f64::from_bits(gate.v[index] as u64)
}

fn set_double(gate: &mut DirectGate, index: usize, value: f64) {
    gate.v[index] = value.to_bits() as u128;
}

/// Guest path argument (pointer + length), with a C-string
/// fallback and file:// stripping.
fn read_path(core: &BridgeCore, addr: u64, len: u64) -> String {
    let mut text = if addr != 0 && len > 0 {
        let bytes = core.read_bytes(addr, (len as usize).min(8192)).unwrap_or_default();
        String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_string()
    } else {
        String::new()
    };
    if text.is_empty() && addr != 0 {
        text = core.read_cstr(addr).unwrap_or_default();
    }
    if let Some(rest) = text.strip_prefix("file://") {
        text = rest.strip_prefix("localhost").unwrap_or(rest).to_string();
        if !text.starts_with('/') {
            text = format!("/{text}");
        }
    }
    text
}

struct ParsedMedia {
    frames: Vec<MediaFrame>,
    frame_rate: f64,
    audio: Vec<i16>,
    channels: u16,
    rate: u32,
    duration: f64,
    video_width: u32,
    video_height: u32,
    frame_times: Vec<f64>,
    mp4_video_samples: usize,
    mp4_audio_samples: usize,
    mp4_audio_codec: String,
    mp4_video_track: Option<avfoundation::mp4::Track>,
}

impl ParsedMedia {
    fn plain(frames: Vec<MediaFrame>, frame_rate: f64, audio: Vec<i16>, channels: u16, rate: u32, duration: f64) -> Self {
        let (video_width, video_height) = frames
            .first()
            .map(|f| (f.width, f.height))
            .unwrap_or((0, 0));
        ParsedMedia {
            frames,
            frame_rate,
            audio,
            channels,
            rate,
            duration,
            video_width,
            video_height,
            frame_times: Vec::new(),
            mp4_video_samples: 0,
            mp4_audio_samples: 0,
            mp4_audio_codec: String::new(),
            mp4_video_track: None,
        }
    }
}

/// Parse an MP4 file: demux, decode audio through the
/// decoder interface, decode/validate video samples.
/// AAC on a host without a decoder loads with duration
/// and tracks but no audio samples (typed refusal inside
/// the decoder; nothing fabricated).
fn parse_mp4(bytes: &[u8]) -> Option<ParsedMedia> {
    use avfoundation::decode::{make_audio_decoder, make_video_decoder};
    let file = avfoundation::mp4::parse(bytes).ok()?;
    let duration = file.duration_secs();
    let mut audio: Vec<i16> = Vec::new();
    let mut channels = 1u16;
    let mut rate = 8000u32;
    let mut mp4_audio_samples = 0usize;
    let mut mp4_audio_codec = String::new();
    if let Some(track) = file.audio_track() {
        mp4_audio_samples = track.samples.len();
        mp4_audio_codec = format!("{:?}", track.codec);
        channels = track.channels.max(1);
        rate = if track.sample_rate > 0 { track.sample_rate } else { 8000 };
        if let Ok(mut decoder) = make_audio_decoder(track) {
            for sample in &track.samples {
                let Ok(data) = file.sample_bytes(bytes, sample) else { break };
                match decoder.decode(data) {
                    Ok(mut pcm) => audio.append(&mut pcm),
                    Err(_) => break,
                }
            }
        }
    }
    let mut frames: Vec<MediaFrame> = Vec::new();
    let mut frame_times: Vec<f64> = Vec::new();
    let mut frame_rate = 30.0f64;
    let mut video_width = 0u32;
    let mut video_height = 0u32;
    let mut mp4_video_samples = 0usize;
    let mut mp4_video_track = None;
    if let Some(track) = file.video_track() {
        mp4_video_samples = track.samples.len();
        video_width = track.width;
        video_height = track.height;
        if track.timescale > 0 && track.samples.len() > 1 {
            let span = track.samples.last().map(|s| s.pts + s.duration as u64).unwrap_or(0) as f64
                / track.timescale as f64;
            if span > 0.0 {
                frame_rate = track.samples.len() as f64 / span;
            }
        }
        if let Ok(mut decoder) = make_video_decoder(track) {
            if let Some(sps) = decoder.sps_info() {
                video_width = sps.width;
                video_height = sps.height;
            }
            for sample in &track.samples {
                let Ok(data) = file.sample_bytes(bytes, sample) else { break };
                let pts = if track.timescale > 0 {
                    sample.pts as f64 / track.timescale as f64
                } else {
                    0.0
                };
                match decoder.decode(data, pts, sample.sync) {
                    Ok(decoded) => {
                        for frame in decoded {
                            if !frame.rgba.is_empty() {
                                frame_times.push(frame.pts_secs);
                                frames.push(MediaFrame {
                                    width: frame.width,
                                    height: frame.height,
                                    rgba: frame.rgba,
                                });
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        mp4_video_track = Some(track.clone());
    }
    Some(ParsedMedia {
        frames,
        frame_rate,
        audio,
        channels,
        rate,
        duration,
        video_width,
        video_height,
        frame_times,
        mp4_video_samples,
        mp4_audio_samples,
        mp4_audio_codec,
        mp4_video_track,
    })
}

/// Parse a PCM16 WAV file: (interleaved samples, channels,
/// sample rate). Any rate and channel count; compressed or
/// non-16-bit WAVs are rejected.
fn parse_wav(bytes: &[u8]) -> Option<(Vec<i16>, u16, u32)> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut channels = 0u16;
    let mut rate = 0u32;
    let mut bits = 0u16;
    let mut format = 0u16;
    let mut data: Option<&[u8]> = None;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let start = offset + 8;
        let end = start.saturating_add(size).min(bytes.len());
        match id {
            b"fmt " if end - start >= 16 => {
                format = u16::from_le_bytes([bytes[start], bytes[start + 1]]);
                channels = u16::from_le_bytes([bytes[start + 2], bytes[start + 3]]);
                rate = u32::from_le_bytes([
                    bytes[start + 4],
                    bytes[start + 5],
                    bytes[start + 6],
                    bytes[start + 7],
                ]);
                bits = u16::from_le_bytes([bytes[start + 14], bytes[start + 15]]);
            }
            b"data" => data = Some(&bytes[start..end]),
            _ => {}
        }
        offset = start + size + (size % 2);
    }
    let data = data?;
    if format != 1 || bits != 16 || channels == 0 || rate == 0 {
        return None;
    }
    let mut samples = Vec::with_capacity(data.len() / 2);
    for pair in data.chunks_exact(2) {
        samples.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    Some((samples, channels, rate))
}

fn wav_duration(samples: &[i16], channels: u16, rate: u32) -> f64 {
    if channels == 0 || rate == 0 {
        return 0.0;
    }
    samples.len() as f64 / (channels as f64 * rate as f64)
}

/// Parse AVFX or a bare WAV file into frames + audio.
fn parse_media(bytes: &[u8]) -> Option<ParsedMedia> {
    if bytes.len() >= 24 && &bytes[0..4] == b"AVFX" {
        let u32_at = |i: usize| -> u32 {
            u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]])
        };
        let width = u32_at(4);
        let height = u32_at(8);
        let fps_milli = u32_at(12);
        let frame_count = u32_at(16) as usize;
        let wav_len = u32_at(20) as usize;
        let wav_start = 24usize;
        let wav_end = wav_start.saturating_add(wav_len).min(bytes.len());
        let (audio, channels, rate) = if wav_len > 0 {
            parse_wav(&bytes[wav_start..wav_end]).unwrap_or((Vec::new(), 1, 8000))
        } else {
            (Vec::new(), 1, 8000)
        };
        let frame_rate = if fps_milli > 0 { fps_milli as f64 / 1000.0 } else { 30.0 };
        let frame_bytes = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        let mut frames = Vec::new();
        if frame_bytes > 0 && width > 0 && height > 0 {
            let available = bytes.len().saturating_sub(wav_end) / frame_bytes;
            for i in 0..frame_count.min(available) {
                let start = wav_end + i * frame_bytes;
                frames.push(MediaFrame {
                    width,
                    height,
                    rgba: bytes[start..start + frame_bytes].to_vec(),
                });
            }
        }
        let video_duration = if frame_rate > 0.0 {
            frames.len() as f64 / frame_rate
        } else {
            0.0
        };
        let duration = video_duration.max(wav_duration(&audio, channels, rate));
        return Some(ParsedMedia::plain(frames, frame_rate, audio, channels, rate, duration));
    }
    if avfoundation::mp4::looks_like_mp4(bytes) {
        return parse_mp4(bytes);
    }
    let (audio, channels, rate) = parse_wav(bytes)?;
    let duration = wav_duration(&audio, channels, rate);
    Some(ParsedMedia::plain(Vec::new(), 30.0, audio, channels, rate, duration))
}

/// Read and parse a media file at a guest path, resolved
/// through the libSystem sandbox/system-image mapping.
fn read_media(state: &mut HleState, path: &str) -> Option<ParsedMedia> {
    let (host, _) = state.libsys.resolve_path_checked(path, true).ok()?;
    let bytes = std::fs::read(&host).ok()?;
    parse_media(&bytes)
}

/// The host layer id for a guest layer address (mirrors
/// guest_quartzcore's layer lookup).
fn layer_id(state: &mut HleState, addr: u64) -> Option<u32> {
    if addr == 0 {
        return None;
    }
    if let Some(id) = state.guest_layers.get(&addr) {
        return Some(*id);
    }
    let id = state.uikit.alloc_guest_layer("CALayer");
    state.guest_layers.insert(addr, id);
    Some(id)
}

fn host_layer<'a>(state: &'a mut HleState, addr: u64) -> Option<&'a mut coreanimation::CALayer> {
    let id = layer_id(state, addr)?;
    let root = state.uikit.guest_layer_root_of(id)?;
    state.uikit.guest_layer_mut(root, id)
}

/// Push the player's current frame into its bound host
/// layer's contents (the SET_CONTENTS image path).
fn update_layer_contents(state: &mut HleState, addr: u64) {
    let (layer_addr, frame) = {
        let player = player_state(state, addr);
        if player.layer == 0 || player.frames.is_empty() {
            return;
        }
        (player.layer, player.frames[player.frame_index()].clone())
    };
    if let Some(layer) = host_layer(state, layer_addr) {
        layer.contents =
            coregraphics::CGImage::new(frame.width as usize, frame.height as usize, frame.rgba)
                .ok();
        layer.contents_scale = 1.0;
    }
}

/// Feed the audio span (old, new] into the sink, scaled by
/// volume (silence while muted, timeline preserved). The
/// WAV sink records the span unchanged; the returned span
/// feeds the host audio channel (device sink) for mixing.
fn feed_audio(player: &mut PlayerState, old: f64, new: f64) -> Option<crate::audio_out::AudioSpan> {
    if new <= old || player.audio_rate == 0 || player.audio_samples.is_empty() {
        return None;
    }
    let channels = player.audio_channels.max(1) as usize;
    let total_frames = player.audio_samples.len() / channels;
    let start = ((old * player.audio_rate as f64).round() as usize).min(total_frames);
    let end = ((new * player.audio_rate as f64).round() as usize).min(total_frames);
    if end <= start {
        return None;
    }
    let gain = if player.muted { 0.0 } else { player.volume.clamp(0.0, 1.0) };
    let mut out = Vec::with_capacity((end - start) * channels);
    for sample in &player.audio_samples[start * channels..end * channels] {
        out.push((*sample as f64 * gain).round() as i16);
    }
    let _ = player.sink.write(&out);
    player.audio_played = player.sink.samples().len();
    Some(crate::audio_out::AudioSpan {
        player: 0, // filled in by the caller, which knows the address
        samples: out,
        channels: player.audio_channels.max(1),
        rate: player.audio_rate,
    })
}

/// Advance one player's clock by dt. Returns the periodic
/// observers to fire: (block address, time). Layer contents
/// and audio are updated here; block invocation happens in
/// fire_observers after the state borrow drops, because a
/// block can call back into the bridge.
fn tick_player_state(
    player: &mut PlayerState,
    dt: f64,
) -> (Vec<(u64, f64)>, Option<crate::audio_out::AudioSpan>) {
    let mut firings = Vec::new();
    if !player.playing || player.ended || dt <= 0.0 || player.rate == 0.0 {
        return (firings, None);
    }
    let old = player.current_time;
    let mut new = old + dt * player.rate;
    if player.duration > 0.0 && new >= player.duration {
        new = player.duration;
    }
    if new < 0.0 {
        new = 0.0;
    }
    player.current_time = new;
    let span = feed_audio(player, old, new);
    for observer in player.observers.iter_mut() {
        if observer.interval > 0.0 {
            let crossed = (new / observer.interval).floor()
                > (observer.last_fired / observer.interval).floor();
            if crossed && observer.block != 0 {
                firings.push((observer.block, new));
            }
            observer.last_fired = new;
        }
    }
    if player.duration > 0.0 && new >= player.duration {
        player.ended = true;
        player.playing = false;
        player.rate = 0.0;
    }
    (firings, span)
}

fn ensure_cmtime_buf(state: &mut HleState, core: &mut BridgeCore, addr: u64) -> u64 {
    let player = player_state(state, addr);
    if player.cmtime_buf == 0 {
        player.cmtime_buf = core.data_alloc(24, 8);
    }
    player.cmtime_buf
}

/// Invoke periodic-observer blocks with a CMTime argument.
/// CMTime is 24 bytes (value i64, timescale i32, flags u32,
/// epoch i64), so AAPCS64 passes it by reference: the
/// struct is written to a guest buffer and its pointer is
/// the block's first argument after the block itself.
fn fire_observers(core: &mut BridgeCore, buf: u64, firings: &[(u64, f64)]) {
    for (block, time) in firings {
        if *block == 0 || buf == 0 {
            continue;
        }
        let value = (time * 1000.0).round() as i64;
        let mut bytes = [0u8; 24];
        bytes[0..8].copy_from_slice(&value.to_le_bytes());
        bytes[8..12].copy_from_slice(&1000i32.to_le_bytes());
        bytes[12..16].copy_from_slice(&1u32.to_le_bytes()); // kCMTimeFlags_Valid
        let _ = core.write_bytes(buf, &bytes);
        let _ = core.call_guest_block(*block, &[buf], &[]);
    }
}

/// Tick one player and fire its observers. Returns ended
/// plus the audio span the tick produced, for mixing.
fn tick_one(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    dt: f64,
) -> (bool, Option<crate::audio_out::AudioSpan>) {
    let (firings, ended, buf, span) = {
        let mut state = cell.borrow_mut();
        let (firings, mut span) = {
            let player = player_state(&mut state, addr);
            tick_player_state(player, dt)
        };
        if let Some(span) = span.as_mut() {
            span.player = addr;
        }
        update_layer_contents(&mut state, addr);
        let ended = player_state(&mut state, addr).ended;
        let buf = ensure_cmtime_buf(&mut state, core, addr);
        (firings, ended, buf, span)
    };
    fire_observers(core, buf, &firings);
    (ended, span)
}

/// Tick every playing player by a fixed 1/60 s. Called
/// from the session render path next to the CADisplayLink
/// tick, so probes advance deterministically per render.
pub(crate) fn tick_players(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore) {
    let addrs: Vec<u64> = {
        let state = cell.borrow();
        state
            .media_players
            .iter()
            .filter(|(_, player)| player.playing)
            .map(|(addr, _)| *addr)
            .collect()
    };
    let trace = std::env::var_os("IOS_RUNTIME_TRACE").is_some() && !addrs.is_empty();
    if trace {
        eprintln!("trace: tick_players {addrs:?}");
    }
    let mut spans = Vec::new();
    for addr in addrs {
        let (_, span) = tick_one(cell, core, addr, 1.0 / 60.0);
        if let Some(span) = span {
            spans.push(span);
        }
    }
    // Device start for the output clock: anchor at this
    // tick's mach time on the first audio tick.
    crate::audio_out::anchor_clock(cell.borrow().libsys.clock.ticks());
    crate::audio_out::mix_tick(&spans);
    if trace {
        eprintln!("trace: tick_players done");
    }
}

fn load_asset(state: &mut HleState, addr: u64, path: &str) -> bool {
    let (host, _) = state.libsys.resolve_path(path);
    let Ok(bytes) = std::fs::read(&host) else {
        return false;
    };
    let player = player_state(state, addr);
    if !player.load_bytes(&bytes) {
        return false;
    }
    update_layer_contents(state, addr);
    true
}

fn call_player_op(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    gate: &mut DirectGate,
    op: u64,
) -> Result<(), BridgeError> {
    let x = gate.x;
    let player_addr = x[1];
    let v0 = double_at(gate, 0);
    match op {
        50 => {
            let mut state = cell.borrow_mut();
            player_state(&mut state, player_addr);
        }
        51 => {
            let path = read_path(core, x[2], x[3]);
            let mut state = cell.borrow_mut();
            gate.x[0] = load_asset(&mut state, player_addr, &path) as u64;
        }
        52 => {
            let mut state = cell.borrow_mut();
            let player = player_state(&mut state, player_addr);
            player.playing = true;
            if player.rate == 0.0 {
                player.rate = 1.0;
            }
        }
        53 => {
            let mut state = cell.borrow_mut();
            player_state(&mut state, player_addr).playing = false;
        }
        54 => {
            let (firings, buf) = {
                let mut state = cell.borrow_mut();
                let firings = {
                    let player = player_state(&mut state, player_addr);
                    let target = if player.duration > 0.0 {
                        v0.clamp(0.0, player.duration)
                    } else {
                        v0.max(0.0)
                    };
                    player.seek_to(target);
                    player.ended = player.duration > 0.0 && target >= player.duration;
                    let mut firings = Vec::new();
                    for observer in player.observers.iter_mut() {
                        observer.last_fired = target;
                        if observer.block != 0 {
                            firings.push((observer.block, target));
                        }
                    }
                    firings
                };
                update_layer_contents(&mut state, player_addr);
                let buf = ensure_cmtime_buf(&mut state, core, player_addr);
                (firings, buf)
            };
            fire_observers(core, buf, &firings);
        }
        55 => {
            let state = cell.borrow();
            let time = state
                .media_players
                .get(&player_addr)
                .map(|p| p.current_time)
                .unwrap_or(0.0);
            set_double(gate, 0, time);
        }
        56 => {
            let state = cell.borrow();
            let duration = state
                .media_players
                .get(&player_addr)
                .map(|p| p.duration)
                .unwrap_or(0.0);
            set_double(gate, 0, duration);
        }
        57 => {
            let state = cell.borrow();
            let rate = state
                .media_players
                .get(&player_addr)
                .map(|p| if p.playing { p.rate } else { 0.0 })
                .unwrap_or(0.0);
            set_double(gate, 0, rate);
        }
        58 => {
            let mut state = cell.borrow_mut();
            let player = player_state(&mut state, player_addr);
            player.rate = v0;
            player.playing = v0 != 0.0;
            if v0 != 0.0 && player.current_time < player.duration {
                player.ended = false;
            }
        }
        59 => {
            let mut state = cell.borrow_mut();
            player_state(&mut state, player_addr).layer = x[2];
            update_layer_contents(&mut state, player_addr);
        }
        60 => {
            // Copy the block to the heap before borrowing
            // state: the copy helper runs guest code.
            let copied = if x[2] != 0 {
                core.copy_block(x[2]).unwrap_or(x[2])
            } else {
                0
            };
            let mut state = cell.borrow_mut();
            let player = player_state(&mut state, player_addr);
            let id = player.next_observer_id;
            player.next_observer_id += 1;
            player.observers.push(TimeObserver {
                interval: if v0 > 0.0 { v0 } else { 0.5 },
                block: copied,
                last_fired: player.current_time,
                id,
            });
            gate.x[0] = id;
        }
        61 => {
            let block = {
                let mut state = cell.borrow_mut();
                let player = player_state(&mut state, player_addr);
                let position = player.observers.iter().position(|o| o.id == x[2]);
                match position {
                    Some(index) => player.observers.remove(index).block,
                    None => 0,
                }
            };
            if block != 0 {
                let _ = core.release_block(block);
            }
        }
        62 => {
            let (ended, span) = tick_one(cell, core, player_addr, v0);
            if let Some(span) = span {
                crate::audio_out::anchor_clock(cell.borrow().libsys.clock.ticks());
                crate::audio_out::mix_tick(&[span]);
            }
            gate.x[0] = ended as u64;
        }
        63 => {
            let state = cell.borrow();
            gate.x[0] = state
                .media_players
                .get(&player_addr)
                .map(|p| p.sink.samples().len() as u64)
                .unwrap_or(0);
        }
        64 => {
            let mut state = cell.borrow_mut();
            player_state(&mut state, player_addr).volume = v0.clamp(0.0, 1.0);
        }
        65 => {
            let mut state = cell.borrow_mut();
            player_state(&mut state, player_addr).muted = x[2] != 0;
        }
        66 => {
            let state = cell.borrow();
            gate.x[0] = state
                .media_players
                .get(&player_addr)
                .map(|p| {
                    p.frames
                        .first()
                        .map(|f| ((f.width as u64) << 32) | f.height as u64)
                        .unwrap_or(((p.video_width as u64) << 32) | p.video_height as u64)
                })
                .unwrap_or(0);
        }
        67 => {
            let path = read_path(core, x[2], x[3]);
            let mut state = cell.borrow_mut();
            let duration = read_media(&mut state, &path).map(|m| m.duration).unwrap_or(0.0);
            set_double(gate, 0, duration);
        }
        68 => {
            let path = read_path(core, x[2], x[3]);
            let mut state = cell.borrow_mut();
            gate.x[0] = read_media(&mut state, &path)
                .map(|m| {
                    m.frames
                        .first()
                        .map(|f| ((f.width as u64) << 32) | f.height as u64)
                        .unwrap_or(((m.video_width as u64) << 32) | m.video_height as u64)
                })
                .unwrap_or(0);
        }
        // 69 setSessionVolume: v0 = AVAudioSession outputVolume.
        69 => {
            crate::audio_out::set_session_volume(v0 as f32);
        }
        // 70 sessionVolume: returns the outputVolume double.
        70 => {
            set_double(gate, 0, crate::audio_out::session_volume() as f64);
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod player_tests {
    use super::*;

    fn test_wav(samples: &[i16], channels: u16, rate: u32) -> Vec<u8> {
        let data_bytes = (samples.len() * 2) as u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_bytes.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn parses_pcm16_wav_any_rate_channels() {
        let wav = test_wav(&[100, -100, 200, -200], 2, 44100);
        let (samples, channels, rate) = parse_wav(&wav).expect("wav parses");
        assert_eq!(samples, vec![100, -100, 200, -200]);
        assert_eq!(channels, 2);
        assert_eq!(rate, 44100);
        assert!((wav_duration(&samples, channels, rate) - 2.0 / 44100.0).abs() < 1e-9);
    }

    #[test]
    fn parses_avfx_and_bare_wav() {
        let wav = test_wav(&vec![7i16; 16000], 1, 8000);
        let mut avfx = Vec::new();
        avfx.extend_from_slice(b"AVFX");
        avfx.extend_from_slice(&2u32.to_le_bytes());
        avfx.extend_from_slice(&1u32.to_le_bytes());
        avfx.extend_from_slice(&30000u32.to_le_bytes());
        avfx.extend_from_slice(&3u32.to_le_bytes());
        avfx.extend_from_slice(&(wav.len() as u32).to_le_bytes());
        avfx.extend_from_slice(&wav);
        for i in 0..3u8 {
            avfx.extend_from_slice(&[i, 0, 0, 255, 0, i, 0, 255]);
        }
        let parsed = parse_media(&avfx).expect("avfx parses");
        assert_eq!(parsed.frames.len(), 3);
        assert_eq!(parsed.frames[0].width, 2);
        assert!((parsed.duration - 2.0).abs() < 1e-9);
        assert_eq!(parsed.audio.len(), 16000);

        let bare = parse_media(&wav).expect("bare wav parses");
        assert!(bare.frames.is_empty());
        assert!((bare.duration - 2.0).abs() < 1e-9);
    }

    #[test]
    fn tick_advances_feeds_audio_and_ends() {
        let mut player = PlayerState::new();
        player.duration = 1.0;
        player.audio_samples = vec![1000i16; 8000];
        player.audio_channels = 1;
        player.audio_rate = 8000;
        player.playing = true;
        player.rate = 1.0;
        player.observers.push(TimeObserver {
            interval: 0.25,
            block: 42,
            last_fired: 0.0,
            id: 1,
        });
        let (firings, span) = tick_player_state(&mut player, 0.3);
        assert_eq!(firings.len(), 1);
        let span = span.expect("tick produces an audio span");
        assert_eq!(span.samples.len(), 2400);
        assert_eq!(span.rate, 8000);
        assert!((player.current_time - 0.3).abs() < 1e-9);
        assert_eq!(player.sink.samples().len(), 2400);
        player.volume = 0.5;
        let _ = tick_player_state(&mut player, 0.1);
        assert_eq!(player.sink.samples()[2400], 500);
        let _ = tick_player_state(&mut player, 5.0);
        assert!(player.ended);
        assert!((player.current_time - 1.0).abs() < 1e-9);
        assert_eq!(player.rate, 0.0);
    }
}

pub fn web_state<'a>(
    state: &'a mut HleState,
    addr: u64,
) -> &'a mut WebState {
    state.media_web.entry(addr).or_insert_with(WebState::new)
}

pub fn player_state<'a>(
    state: &'a mut HleState,
    addr: u64,
) -> &'a mut PlayerState {
    state
        .media_players
        .entry(addr)
        .or_insert_with(PlayerState::new)
}

pub type MediaWebMap = HashMap<u64, WebState>;
pub type MediaPlayerMap = HashMap<u64, PlayerState>;
