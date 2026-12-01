//! Networking round 9: HTTP/2 frame parsing, WebSocket frame
//! codec, a data-task state machine, path choice, Bonjour TXT
//! records, and nearby advertising/browsing.
//!
//! Milestone 36 speaks HTTP/2 through the `h2` crate and
//! WebSockets through a full RFC 6455 client, but neither
//! exposes its frames. This module works at the frame level:
//! the 9-byte HTTP/2 header and SETTINGS entries per RFC 7540,
//! the masked WebSocket frame per RFC 6455, and the small
//! state machines and records that sit on top of them. The
//! frame codec is pure byte work, so it runs identically on
//! host and under qemu-aarch64 with no socket.

use crate::multipeer::{MCPeerID, MCSession, MCSessionState, MultipeerHub};
use crate::{
    InterfaceType, NetworkError, NWPath, NWPathMonitor, PathStatus, UrlRequest, UrlResponse,
    UrlSession,
};

// ---------------------------------------------------------------- HTTP/2 frames

/// HTTP/2 frame types, RFC 7540 section 6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Http2FrameType {
    Data,
    Headers,
    Priority,
    RstStream,
    Settings,
    PushPromise,
    Ping,
    GoAway,
    WindowUpdate,
    Continuation,
    Unknown(u8),
}

impl Http2FrameType {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Data,
            1 => Self::Headers,
            2 => Self::Priority,
            3 => Self::RstStream,
            4 => Self::Settings,
            5 => Self::PushPromise,
            6 => Self::Ping,
            7 => Self::GoAway,
            8 => Self::WindowUpdate,
            9 => Self::Continuation,
            other => Self::Unknown(other),
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Self::Data => 0,
            Self::Headers => 1,
            Self::Priority => 2,
            Self::RstStream => 3,
            Self::Settings => 4,
            Self::PushPromise => 5,
            Self::Ping => 6,
            Self::GoAway => 7,
            Self::WindowUpdate => 8,
            Self::Continuation => 9,
            Self::Unknown(v) => v,
        }
    }
}

/// One HTTP/2 frame: type, flags, stream id, payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Http2Frame {
    pub frame_type: Http2FrameType,
    pub flags: u8,
    pub stream_id: u32,
    pub payload: Vec<u8>,
}

impl Http2Frame {
    pub fn new(frame_type: Http2FrameType, flags: u8, stream_id: u32, payload: Vec<u8>) -> Self {
        Self {
            frame_type,
            flags,
            stream_id: stream_id & 0x7fff_ffff,
            payload,
        }
    }

    /// Encode the 9-byte header plus payload.
    pub fn encode(&self) -> Vec<u8> {
        let len = self.payload.len();
        let mut out = Vec::with_capacity(9 + len);
        out.push(((len >> 16) & 0xff) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
        out.push(self.frame_type.as_u8());
        out.push(self.flags);
        out.extend_from_slice(&self.stream_id.to_be_bytes());
        out.extend_from_slice(&self.payload);
        out
    }
}

/// Parse every frame in `bytes`, in order. A truncated frame
/// or a payload length past the end of the buffer is an error.
pub fn parse_http2_frames(bytes: &[u8]) -> Result<Vec<Http2Frame>, NetworkError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if pos + 9 > bytes.len() {
            return Err(NetworkError::Http2(format!(
                "truncated HTTP/2 frame header at {pos}"
            )));
        }
        let len = ((bytes[pos] as usize) << 16)
            | ((bytes[pos + 1] as usize) << 8)
            | (bytes[pos + 2] as usize);
        let frame_type = Http2FrameType::from_u8(bytes[pos + 3]);
        let flags = bytes[pos + 4];
        let stream_id = u32::from_be_bytes(bytes[pos + 5..pos + 9].try_into().unwrap())
            & 0x7fff_ffff;
        if pos + 9 + len > bytes.len() {
            return Err(NetworkError::Http2(format!(
                "truncated HTTP/2 frame payload at {pos}"
            )));
        }
        out.push(Http2Frame {
            frame_type,
            flags,
            stream_id,
            payload: bytes[pos + 9..pos + 9 + len].to_vec(),
        });
        pos += 9 + len;
    }
    Ok(out)
}

/// One SETTINGS entry: a 16-bit id and a 32-bit value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Http2SettingsEntry {
    pub id: u16,
    pub value: u32,
}

/// SETTINGS ids, RFC 7540 section 6.5.2.
pub const SETTINGS_HEADER_TABLE_SIZE: u16 = 0x1;
pub const SETTINGS_ENABLE_PUSH: u16 = 0x2;
pub const SETTINGS_MAX_CONCURRENT_STREAMS: u16 = 0x3;
pub const SETTINGS_INITIAL_WINDOW_SIZE: u16 = 0x4;
pub const SETTINGS_MAX_FRAME_SIZE: u16 = 0x5;
pub const SETTINGS_MAX_HEADER_LIST_SIZE: u16 = 0x6;

pub fn encode_settings(entries: &[Http2SettingsEntry]) -> Http2Frame {
    let mut payload = Vec::with_capacity(entries.len() * 6);
    for entry in entries {
        payload.extend_from_slice(&entry.id.to_be_bytes());
        payload.extend_from_slice(&entry.value.to_be_bytes());
    }
    Http2Frame::new(Http2FrameType::Settings, 0, 0, payload)
}

pub fn decode_settings(frame: &Http2Frame) -> Result<Vec<Http2SettingsEntry>, NetworkError> {
    if frame.frame_type != Http2FrameType::Settings {
        return Err(NetworkError::Http2(
            "decode_settings needs a SETTINGS frame".to_string(),
        ));
    }
    if frame.payload.len() % 6 != 0 {
        return Err(NetworkError::Http2(
            "SETTINGS payload is not a multiple of 6 bytes".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(frame.payload.len() / 6);
    for chunk in frame.payload.chunks_exact(6) {
        out.push(Http2SettingsEntry {
            id: u16::from_be_bytes(chunk[0..2].try_into().unwrap()),
            value: u32::from_be_bytes(chunk[2..6].try_into().unwrap()),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------- WebSocket frames

/// WebSocket opcodes, RFC 6455 section 5.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsOpcode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl WsOpcode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Continuation),
            1 => Some(Self::Text),
            2 => Some(Self::Binary),
            8 => Some(Self::Close),
            9 => Some(Self::Ping),
            10 => Some(Self::Pong),
            _ => None,
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Self::Continuation => 0,
            Self::Text => 1,
            Self::Binary => 2,
            Self::Close => 8,
            Self::Ping => 9,
            Self::Pong => 10,
        }
    }
}

/// One WebSocket frame: the FIN bit, the opcode, and the
/// unmasked payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame {
    pub fin: bool,
    pub opcode: WsOpcode,
    pub payload: Vec<u8>,
}

impl WsFrame {
    pub fn text(payload: &str) -> Self {
        Self {
            fin: true,
            opcode: WsOpcode::Text,
            payload: payload.as_bytes().to_vec(),
        }
    }

    pub fn binary(payload: Vec<u8>) -> Self {
        Self {
            fin: true,
            opcode: WsOpcode::Binary,
            payload,
        }
    }

    pub fn ping(payload: Vec<u8>) -> Self {
        Self {
            fin: true,
            opcode: WsOpcode::Ping,
            payload,
        }
    }

    pub fn pong(payload: Vec<u8>) -> Self {
        Self {
            fin: true,
            opcode: WsOpcode::Pong,
            payload,
        }
    }

    /// Encode the frame. Clients mask with the given key; a
    /// server frame passes `None`.
    pub fn encode(&self, mask: Option<[u8; 4]>) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(((self.fin as u8) << 7) | self.opcode.as_u8());
        let len = self.payload.len();
        let masked = mask.is_some();
        if len < 126 {
            out.push(((masked as u8) << 7) | len as u8);
        } else if len < 65536 {
            out.push(((masked as u8) << 7) | 126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(((masked as u8) << 7) | 127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
        match mask {
            Some(key) => {
                out.extend_from_slice(&key);
                out.extend(
                    self.payload
                        .iter()
                        .enumerate()
                        .map(|(i, b)| b ^ key[i % 4]),
                );
            }
            None => out.extend_from_slice(&self.payload),
        }
        out
    }
}

/// Decode one frame from the front of `bytes`, returning the
/// frame and the bytes consumed. A masked frame is unmasked.
/// Control frames over 125 bytes, reserved opcodes, and a
/// truncated frame are errors.
pub fn decode_ws_frame(bytes: &[u8]) -> Result<(WsFrame, usize), NetworkError> {
    if bytes.len() < 2 {
        return Err(NetworkError::WebSocket(
            "truncated WebSocket frame header".to_string(),
        ));
    }
    let fin = bytes[0] & 0x80 != 0;
    if bytes[0] & 0x70 != 0 {
        return Err(NetworkError::WebSocket(
            "reserved WebSocket header bits are set".to_string(),
        ));
    }
    let Some(opcode) = WsOpcode::from_u8(bytes[0] & 0x0f) else {
        return Err(NetworkError::WebSocket(format!(
            "reserved WebSocket opcode {}",
            bytes[0] & 0x0f
        )));
    };
    let masked = bytes[1] & 0x80 != 0;
    let mut len = (bytes[1] & 0x7f) as usize;
    let mut pos = 2usize;
    if len == 126 {
        if bytes.len() < 4 {
            return Err(NetworkError::WebSocket(
                "truncated WebSocket extended length".to_string(),
            ));
        }
        len = u16::from_be_bytes(bytes[2..4].try_into().unwrap()) as usize;
        pos = 4;
    } else if len == 127 {
        if bytes.len() < 10 {
            return Err(NetworkError::WebSocket(
                "truncated WebSocket extended length".to_string(),
            ));
        }
        let wide = u64::from_be_bytes(bytes[2..10].try_into().unwrap());
        if wide > usize::MAX as u64 {
            return Err(NetworkError::WebSocket(
                "WebSocket payload too large".to_string(),
            ));
        }
        len = wide as usize;
        pos = 10;
    }
    let is_control = matches!(
        opcode,
        WsOpcode::Close | WsOpcode::Ping | WsOpcode::Pong
    );
    if is_control && len > 125 {
        return Err(NetworkError::WebSocket(
            "control frame payload over 125 bytes".to_string(),
        ));
    }
    if is_control && !fin {
        return Err(NetworkError::WebSocket(
            "fragmented control frame".to_string(),
        ));
    }
    let key = if masked {
        if bytes.len() < pos + 4 {
            return Err(NetworkError::WebSocket(
                "truncated WebSocket mask key".to_string(),
            ));
        }
        let key: [u8; 4] = bytes[pos..pos + 4].try_into().unwrap();
        pos += 4;
        Some(key)
    } else {
        None
    };
    if bytes.len() < pos + len {
        return Err(NetworkError::WebSocket(
            "truncated WebSocket payload".to_string(),
        ));
    }
    let mut payload = bytes[pos..pos + len].to_vec();
    if let Some(key) = key {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= key[i % 4];
        }
    }
    Ok((WsFrame { fin, opcode, payload }, pos + len))
}

// ---------------------------------------------------------------- Data task

/// `URLSessionDataTask` state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataTaskState {
    Suspended,
    Running,
    Completed,
    Cancelled,
}

/// One data task over a `UrlSession`: suspended until `resume`
/// runs the request exactly once, then completed with the
/// response. Cancelling ends it; resuming a finished task is
/// an error.
pub struct UrlSessionDataTask {
    session: UrlSession,
    request: UrlRequest,
    state: DataTaskState,
    response: Option<UrlResponse>,
    bytes_received: usize,
}

impl UrlSessionDataTask {
    pub fn new(session: UrlSession, request: UrlRequest) -> Self {
        Self {
            session,
            request,
            state: DataTaskState::Suspended,
            response: None,
            bytes_received: 0,
        }
    }

    pub fn state(&self) -> DataTaskState {
        self.state
    }

    pub fn response(&self) -> Option<&UrlResponse> {
        self.response.as_ref()
    }

    pub fn bytes_received(&self) -> usize {
        self.bytes_received
    }

    /// Bytes received and the total from `Content-Length`,
    /// when the response carries one.
    pub fn progress(&self) -> (usize, Option<usize>) {
        let total = self.response.as_ref().and_then(|r| {
            r.header("Content-Length")
                .and_then(|v| v.parse::<usize>().ok())
        });
        (self.bytes_received, total)
    }

    pub fn resume(&mut self) -> Result<(), NetworkError> {
        if self.state != DataTaskState::Suspended {
            return Err(NetworkError::Transport(format!(
                "data task cannot resume from {:?}",
                self.state
            )));
        }
        self.state = DataTaskState::Running;
        let response = self.session.data_task(&self.request)?;
        self.bytes_received = response.body.len();
        self.response = Some(response);
        self.state = DataTaskState::Completed;
        Ok(())
    }

    pub fn suspend(&mut self) {
        if self.state == DataTaskState::Running {
            self.state = DataTaskState::Suspended;
        }
    }

    pub fn cancel(&mut self) {
        self.state = DataTaskState::Cancelled;
    }
}

// ---------------------------------------------------------------- Path choice

/// A usable network path: which interface, and whether it is
/// metered or Low Data Mode constrained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathChoice {
    pub interface: InterfaceType,
    pub metered: bool,
    pub constrained: bool,
}

/// Pick the path the monitor currently reports. An unsatisfied
/// path is an error; a satisfied one reports its interface and
/// its metered/constrained flags so the caller can decide
/// whether a big download may start.
pub fn choose_path(monitor: &NWPathMonitor) -> Result<PathChoice, NetworkError> {
    let path = monitor.current_path();
    if path.status != PathStatus::Satisfied {
        return Err(NetworkError::Transport(
            "no satisfied network path".to_string(),
        ));
    }
    Ok(PathChoice {
        interface: path.interface,
        metered: path.is_expensive,
        constrained: path.is_constrained,
    })
}

pub fn choose_path_value(path: &NWPath) -> Result<PathChoice, NetworkError> {
    if path.status != PathStatus::Satisfied {
        return Err(NetworkError::Transport(
            "no satisfied network path".to_string(),
        ));
    }
    Ok(PathChoice {
        interface: path.interface,
        metered: path.is_expensive,
        constrained: path.is_constrained,
    })
}

// ---------------------------------------------------------------- Bonjour TXT records

/// Encode TXT records the way mDNS sends them: each entry is
/// a length byte followed by `key=value`, or a bare `key` when
/// the value is `None`. A single entry over 255 bytes is an
/// error.
pub fn encode_txt_record(
    pairs: &[(String, Option<String>)],
) -> Result<Vec<u8>, NetworkError> {
    let mut out = Vec::new();
    for (key, value) in pairs {
        if key.contains('=') {
            return Err(NetworkError::Transport(format!(
                "TXT key {key} contains '='"
            )));
        }
        let entry = match value {
            Some(v) => format!("{key}={v}"),
            None => key.clone(),
        };
        if entry.len() > 255 {
            return Err(NetworkError::Transport(format!(
                "TXT entry {key} is over 255 bytes"
            )));
        }
        out.push(entry.len() as u8);
        out.extend_from_slice(entry.as_bytes());
    }
    Ok(out)
}

/// Decode length-prefixed TXT entries. A truncated entry or
/// non-UTF-8 bytes is an error.
pub fn decode_txt_record(
    bytes: &[u8],
) -> Result<Vec<(String, Option<String>)>, NetworkError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let len = bytes[pos] as usize;
        pos += 1;
        if pos + len > bytes.len() {
            return Err(NetworkError::Transport(
                "truncated TXT record entry".to_string(),
            ));
        }
        let entry = std::str::from_utf8(&bytes[pos..pos + len])
            .map_err(|_| NetworkError::Transport("TXT entry is not UTF-8".to_string()))?;
        pos += len;
        match entry.split_once('=') {
            Some((k, v)) => out.push((k.to_string(), Some(v.to_string()))),
            None => out.push((entry.to_string(), None)),
        }
    }
    Ok(out)
}

pub fn txt_value<'a>(
    records: &'a [(String, Option<String>)],
    key: &str,
) -> Option<Option<&'a str>> {
    records
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_deref())
}

// ---------------------------------------------------------------- Nearby advertising / browsing

/// `MCNearbyServiceAdvertiser` over a `MultipeerHub`: advertise
/// this peer so browsers can find it.
pub struct NearbyAdvertiser {
    session: MCSession,
}

impl NearbyAdvertiser {
    pub fn new(hub: MultipeerHub, peer: MCPeerID) -> Self {
        Self {
            session: MCSession::new(hub, peer),
        }
    }

    pub fn peer_id(&self) -> &MCPeerID {
        self.session.peer_id()
    }

    pub fn start_advertising(&mut self) {
        self.session.start_advertising();
    }

    pub fn stop_advertising(&mut self) {
        self.session.stop_advertising();
    }

    pub fn log(&self) -> &[String] {
        &self.session.log
    }
}

/// `MCNearbyServiceBrowser` over a `MultipeerHub`: list the peers
/// currently advertising and invite one.
pub struct NearbyBrowser {
    session: MCSession,
}

impl NearbyBrowser {
    pub fn new(hub: MultipeerHub, peer: MCPeerID) -> Self {
        Self {
            session: MCSession::new(hub, peer),
        }
    }

    pub fn peer_id(&self) -> &MCPeerID {
        self.session.peer_id()
    }

    pub fn browse(&self) -> Vec<MCPeerID> {
        self.session.browse()
    }

    pub fn invite(&mut self, peer: &MCPeerID) -> bool {
        self.session.invite(peer)
    }

    pub fn state(&self, peer: &MCPeerID) -> MCSessionState {
        self.session.state(peer)
    }

    pub fn connected_peers(&self) -> Vec<MCPeerID> {
        self.session.connected_peers()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multipeer::MultipeerHub;
    use crate::path::InterfaceType;
    use crate::{HttpMethod, MockTransport, NWPath};
    use std::sync::Arc;

    #[test]
    fn http2_frame_encode_decode_round_trip() {
        let frame = Http2Frame::new(Http2FrameType::Headers, 0x5, 1, vec![1, 2, 3, 4]);
        let bytes = frame.encode();
        assert_eq!(bytes.len(), 13);
        let parsed = parse_http2_frames(&bytes).expect("frame parses");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0], frame);
    }

    #[test]
    fn http2_frame_stream_id_masks_reserved_bit() {
        let frame = Http2Frame::new(Http2FrameType::Ping, 0, 0xffff_ffff, vec![0; 8]);
        assert_eq!(frame.stream_id, 0x7fff_ffff);
    }

    #[test]
    fn http2_frames_parse_in_order() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(
            &Http2Frame::new(Http2FrameType::Settings, 0, 0, vec![]).encode(),
        );
        bytes.extend_from_slice(
            &Http2Frame::new(Http2FrameType::Headers, 0x4, 3, vec![9, 9]).encode(),
        );
        bytes.extend_from_slice(
            &Http2Frame::new(Http2FrameType::Data, 0x1, 3, vec![7]).encode(),
        );
        let parsed = parse_http2_frames(&bytes).expect("frames parse");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].frame_type, Http2FrameType::Settings);
        assert_eq!(parsed[1].stream_id, 3);
        assert_eq!(parsed[2].payload, vec![7]);
    }

    #[test]
    fn http2_frames_reject_truncated_payload() {
        let mut bytes = Http2Frame::new(Http2FrameType::Data, 0, 1, vec![1, 2, 3]).encode();
        bytes.truncate(10);
        assert!(parse_http2_frames(&bytes).is_err());
        assert!(parse_http2_frames(&[]).expect("empty parses").is_empty());
    }

    #[test]
    fn http2_settings_encode_decode_round_trip() {
        let entries = vec![
            Http2SettingsEntry {
                id: SETTINGS_MAX_CONCURRENT_STREAMS,
                value: 100,
            },
            Http2SettingsEntry {
                id: SETTINGS_INITIAL_WINDOW_SIZE,
                value: 65535,
            },
        ];
        let frame = encode_settings(&entries);
        assert_eq!(frame.frame_type, Http2FrameType::Settings);
        assert_eq!(frame.stream_id, 0);
        assert_eq!(decode_settings(&frame).expect("settings decode"), entries);
    }

    #[test]
    fn http2_settings_reject_odd_payload() {
        let frame = Http2Frame::new(Http2FrameType::Settings, 0, 0, vec![0, 1, 2]);
        assert!(decode_settings(&frame).is_err());
        let data = Http2Frame::new(Http2FrameType::Data, 0, 0, vec![]);
        assert!(decode_settings(&data).is_err());
    }

    #[test]
    fn ws_text_frame_round_trip_unmasked() {
        let frame = WsFrame::text("hello");
        let bytes = frame.encode(None);
        let (decoded, used) = decode_ws_frame(&bytes).expect("frame decodes");
        assert_eq!(decoded, frame);
        assert_eq!(used, bytes.len());
    }

    #[test]
    fn ws_frame_masking_round_trip() {
        let frame = WsFrame::binary(vec![1, 2, 3, 4, 5]);
        let bytes = frame.encode(Some([0x37, 0xfa, 0x21, 0x3d]));
        // Second byte has the mask bit set.
        assert_eq!(bytes[1] & 0x80, 0x80);
        let (decoded, used) = decode_ws_frame(&bytes).expect("frame decodes");
        assert_eq!(decoded, frame);
        assert_eq!(used, bytes.len());
    }

    #[test]
    fn ws_frame_long_payload_uses_16_bit_length() {
        let payload = vec![b'x'; 300];
        let frame = WsFrame::binary(payload.clone());
        let bytes = frame.encode(None);
        assert_eq!(bytes[1], 126);
        let (decoded, _) = decode_ws_frame(&bytes).expect("frame decodes");
        assert_eq!(decoded.payload, payload);
    }

    #[test]
    fn ws_frame_rejects_reserved_opcode() {
        let bytes = vec![0x83, 0x00];
        assert!(decode_ws_frame(&bytes).is_err());
    }

    #[test]
    fn ws_frame_rejects_fragmented_ping() {
        // FIN=0, opcode=9 (ping), no payload.
        let bytes = vec![0x09, 0x00];
        assert!(decode_ws_frame(&bytes).is_err());
    }

    #[test]
    fn ws_close_frame_decodes() {
        let frame = WsFrame {
            fin: true,
            opcode: WsOpcode::Close,
            payload: vec![0x03, 0xe8],
        };
        let bytes = frame.encode(None);
        let (decoded, _) = decode_ws_frame(&bytes).expect("frame decodes");
        assert_eq!(decoded.opcode, WsOpcode::Close);
        assert_eq!(decoded.payload, vec![0x03, 0xe8]);
    }

    fn mock_session_with_body() -> UrlSession {
        let transport = MockTransport::new().with_response(
            HttpMethod::Get,
            "https://example.com/data",
            UrlResponse {
                status: 200,
                headers: vec![("Content-Length".to_string(), "5".to_string())],
                body: b"hello".to_vec(),
            },
        );
        UrlSession::new(Arc::new(transport))
    }

    #[test]
    fn data_task_runs_once_and_reports_progress() {
        let session = mock_session_with_body();
        let request = UrlRequest::get("https://example.com/data").expect("url parses");
        let mut task = UrlSessionDataTask::new(session, request);
        assert_eq!(task.state(), DataTaskState::Suspended);
        task.resume().expect("task resumes");
        assert_eq!(task.state(), DataTaskState::Completed);
        assert_eq!(task.bytes_received(), 5);
        assert_eq!(task.progress(), (5, Some(5)));
        assert_eq!(task.response().unwrap().status, 200);
        assert!(task.resume().is_err());
    }

    #[test]
    fn data_task_cancel_ends_it() {
        let session = mock_session_with_body();
        let request = UrlRequest::get("https://example.com/data").expect("url parses");
        let mut task = UrlSessionDataTask::new(session, request);
        task.cancel();
        assert_eq!(task.state(), DataTaskState::Cancelled);
        assert!(task.resume().is_err());
    }

    #[test]
    fn path_choice_accepts_wifi_and_flags_metered() {
        let mut monitor = NWPathMonitor::new();
        monitor.start();
        monitor.set_path(NWPath::satisfied(InterfaceType::Wifi));
        let choice = choose_path(&monitor).expect("wifi path is usable");
        assert_eq!(choice.interface, InterfaceType::Wifi);
        assert!(!choice.metered);
        monitor.set_path(NWPath {
            status: PathStatus::Satisfied,
            is_expensive: true,
            is_constrained: false,
            interface: InterfaceType::Cellular,
        });
        let choice = choose_path(&monitor).expect("cellular path is usable");
        assert!(choice.metered);
        assert_eq!(choose_path_value(&NWPath::unsatisfied()), Err(NetworkError::Transport(
            "no satisfied network path".to_string()
        )));
    }

    #[test]
    fn txt_record_encode_decode_round_trip() {
        let pairs = vec![
            ("path".to_string(), Some("/index".to_string())),
            ("version".to_string(), Some("2".to_string())),
            ("secure".to_string(), None),
        ];
        let bytes = encode_txt_record(&pairs).expect("record encodes");
        let decoded = decode_txt_record(&bytes).expect("record decodes");
        assert_eq!(decoded, pairs);
        assert_eq!(txt_value(&decoded, "path"), Some(Some("/index")));
        assert_eq!(txt_value(&decoded, "secure"), Some(None));
        assert_eq!(txt_value(&decoded, "missing"), None);
    }

    #[test]
    fn txt_record_rejects_key_with_equals() {
        let pairs = vec![("a=b".to_string(), Some("c".to_string()))];
        assert!(encode_txt_record(&pairs).is_err());
        assert!(decode_txt_record(&[5, b'a', b'b']).is_err());
    }

    #[test]
    fn nearby_advertiser_and_browser_find_each_other() {
        let hub = MultipeerHub::new();
        let mut advertiser =
            NearbyAdvertiser::new(hub.clone(), MCPeerID::new("phone"));
        advertiser.start_advertising();
        let mut browser = NearbyBrowser::new(hub, MCPeerID::new("tablet"));
        assert_eq!(browser.browse(), vec![MCPeerID::new("phone")]);
        assert!(browser.invite(&MCPeerID::new("phone")));
        assert_eq!(
            browser.state(&MCPeerID::new("phone")),
            MCSessionState::Connected
        );
        assert_eq!(browser.connected_peers(), vec![MCPeerID::new("phone")]);
        assert!(!browser.invite(&MCPeerID::new("ghost")));
    }
}
