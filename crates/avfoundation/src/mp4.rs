//! ISO-BMFF (MP4) demuxer: box parsing, sample tables,
//! avcC SPS/PPS extraction, esds AAC configuration, and
//! sample extraction with DTS/PTS. All parsing is
//! bounds-checked; malformed input yields typed errors,
//! never panics. Fragmented MP4 (moof) is refused with a
//! typed error in this slice.

use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum Mp4Error {
    Truncated(&'static str),
    BadBox(&'static str),
    Missing(&'static str),
    Unsupported(&'static str),
    Fragmented,
}

impl fmt::Display for Mp4Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Mp4Error::Truncated(w) => write!(f, "truncated {w}"),
            Mp4Error::BadBox(w) => write!(f, "bad box {w}"),
            Mp4Error::Missing(w) => write!(f, "missing {w}"),
            Mp4Error::Unsupported(w) => write!(f, "unsupported {w}"),
            Mp4Error::Fragmented => write!(f, "fragmented mp4 not supported"),
        }
    }
}
impl std::error::Error for Mp4Error {}

type R<T> = Result<T, Mp4Error>;

fn u8at(b: &[u8], i: usize) -> R<u8> {
    b.get(i).copied().ok_or(Mp4Error::Truncated("u8"))
}
fn u16at(b: &[u8], i: usize) -> R<u16> {
    let s = b.get(i..i + 2).ok_or(Mp4Error::Truncated("u16"))?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}
fn u32at(b: &[u8], i: usize) -> R<u32> {
    let s = b.get(i..i + 4).ok_or(Mp4Error::Truncated("u32"))?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}
fn u64at(b: &[u8], i: usize) -> R<u64> {
    let s = b.get(i..i + 8).ok_or(Mp4Error::Truncated("u64"))?;
    Ok(u64::from_be_bytes(s.try_into().unwrap()))
}
fn fourcc(b: &[u8], i: usize) -> R<[u8; 4]> {
    let s = b.get(i..i + 4).ok_or(Mp4Error::Truncated("fourcc"))?;
    Ok([s[0], s[1], s[2], s[3]])
}

struct BoxRef<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

/// Iterate child boxes in `data` (already the parent body).
fn children<'a>(data: &'a [u8]) -> R<Vec<BoxRef<'a>>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 8 <= data.len() {
        let size32 = u32at(data, off)? as usize;
        let kind = fourcc(data, off + 4)?;
        let (header, size) = if size32 == 1 {
            (16usize, u64at(data, off + 8)? as usize)
        } else if size32 == 0 {
            (8usize, data.len() - off)
        } else {
            (8usize, size32)
        };
        if size < header || off + size > data.len() {
            return Err(Mp4Error::BadBox("box size"));
        }
        out.push(BoxRef { kind, body: &data[off + header..off + size] });
        off += size;
    }
    Ok(out)
}

fn find<'a>(boxes: &[BoxRef<'a>], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes.iter().find(|b| &b.kind == kind).map(|b| b.body)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Aac,
    PcmS16Le,
    PcmS16Be,
    Other([u8; 4]),
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub offset: usize,
    pub size: usize,
    pub dts: u64,
    pub pts: u64,
    pub duration: u32,
    pub sync: bool,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub id: u32,
    pub handler: [u8; 4],
    pub codec: Codec,
    pub timescale: u32,
    pub duration_ticks: u64,
    pub width: u32,
    pub height: u32,
    pub channels: u16,
    pub sample_rate: u32,
    pub sample_size_bits: u16,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
    pub nal_length_size: usize,
    pub aac_object_type: u8,
    pub aac_sample_rate_index: u8,
    pub aac_channels: u8,
    pub samples: Vec<Sample>,
}

impl Track {
    pub fn is_video(&self) -> bool {
        &self.handler == b"vide"
    }
    pub fn is_audio(&self) -> bool {
        &self.handler == b"soun"
    }
    pub fn duration_secs(&self) -> f64 {
        if self.timescale == 0 {
            return 0.0;
        }
        self.duration_ticks as f64 / self.timescale as f64
    }
    /// Index of the sync sample at or before `time_secs`
    /// (keyframe seek landing); falls back to the sample
    /// covering the time when no sync table exists.
    pub fn seek_sample(&self, time_secs: f64) -> usize {
        if self.samples.is_empty() || self.timescale == 0 {
            return 0;
        }
        let target = (time_secs.max(0.0) * self.timescale as f64) as u64;
        let mut covering = 0usize;
        for (i, s) in self.samples.iter().enumerate() {
            if s.pts <= target {
                covering = i;
            } else {
                break;
            }
        }
        let mut i = covering;
        loop {
            if self.samples[i].sync {
                return i;
            }
            if i == 0 {
                return covering;
            }
            i -= 1;
        }
    }
}

#[derive(Clone, Debug)]
pub struct Mp4File {
    pub major_brand: [u8; 4],
    pub movie_timescale: u32,
    pub movie_duration_ticks: u64,
    pub tracks: Vec<Track>,
}

impl Mp4File {
    pub fn duration_secs(&self) -> f64 {
        let movie = if self.movie_timescale > 0 {
            self.movie_duration_ticks as f64 / self.movie_timescale as f64
        } else {
            0.0
        };
        let track_max = self.tracks.iter().map(|t| t.duration_secs()).fold(0.0f64, f64::max);
        movie.max(track_max)
    }
    pub fn video_track(&self) -> Option<&Track> {
        self.tracks.iter().find(|t| t.is_video())
    }
    pub fn audio_track(&self) -> Option<&Track> {
        self.tracks.iter().find(|t| t.is_audio())
    }
    pub fn sample_bytes<'a>(&self, data: &'a [u8], sample: &Sample) -> R<&'a [u8]> {
        data.get(sample.offset..sample.offset + sample.size)
            .ok_or(Mp4Error::Truncated("sample"))
    }
}

fn parse_mvhd(body: &[u8]) -> R<(u32, u64)> {
    let version = u8at(body, 0)?;
    if version == 1 {
        Ok((u32at(body, 20)?, u64at(body, 24)?))
    } else {
        Ok((u32at(body, 12)?, u32at(body, 16)? as u64))
    }
}

fn parse_tkhd(body: &[u8]) -> R<(u32, u64, u32, u32)> {
    let version = u8at(body, 0)?;
    let (id, dur, wh_off) = if version == 1 {
        (u32at(body, 20)?, u64at(body, 28)?, 88usize)
    } else {
        (u32at(body, 12)?, u32at(body, 20)? as u64, 76usize)
    };
    let width = u32at(body, wh_off)? >> 16;
    let height = u32at(body, wh_off + 4)? >> 16;
    Ok((id, dur, width, height))
}

fn parse_mdhd(body: &[u8]) -> R<(u32, u64)> {
    let version = u8at(body, 0)?;
    if version == 1 {
        Ok((u32at(body, 20)?, u64at(body, 24)?))
    } else {
        Ok((u32at(body, 12)?, u32at(body, 16)? as u64))
    }
}

fn parse_avcc(body: &[u8], track: &mut Track) -> R<()> {
    if body.len() < 7 {
        return Err(Mp4Error::Truncated("avcC"));
    }
    track.nal_length_size = (body[4] & 0x03) as usize + 1;
    let mut off = 5usize;
    let n_sps = (body[off] & 0x1f) as usize;
    off += 1;
    for _ in 0..n_sps {
        let len = u16at(body, off)? as usize;
        off += 2;
        let sps = body.get(off..off + len).ok_or(Mp4Error::Truncated("sps"))?;
        track.sps.push(sps.to_vec());
        off += len;
    }
    let n_pps = u8at(body, off)? as usize;
    off += 1;
    for _ in 0..n_pps {
        let len = u16at(body, off)? as usize;
        off += 2;
        let pps = body.get(off..off + len).ok_or(Mp4Error::Truncated("pps"))?;
        track.pps.push(pps.to_vec());
        off += len;
    }
    Ok(())
}

/// Walk esds descriptors to the DecoderSpecificInfo
/// (AudioSpecificConfig): object type, rate index, channels.
fn parse_esds(body: &[u8], track: &mut Track) -> R<()> {
    // FullBox header (4) then ES_Descriptor tag 0x03.
    let mut data = body.get(4..).ok_or(Mp4Error::Truncated("esds"))?;
    fn read_len(d: &[u8]) -> R<(usize, usize)> {
        let mut len = 0usize;
        let mut n = 0usize;
        loop {
            let byte = u8at(d, n)?;
            n += 1;
            len = (len << 7) | (byte & 0x7f) as usize;
            if byte & 0x80 == 0 || n >= 4 {
                break;
            }
        }
        Ok((len, n))
    }
    // Find tag 0x05 (DecoderSpecificInfo) by walking.
    fn walk(d: &[u8], track: &mut Track, depth: usize) -> R<bool> {
        if depth > 6 {
            return Ok(false);
        }
        let mut off = 0usize;
        while off < d.len() {
            let tag = d[off];
            let (len, n) = read_len(&d[off + 1..])?;
            let start = off + 1 + n;
            let end = start.checked_add(len).ok_or(Mp4Error::BadBox("esds len"))?;
            let payload = d.get(start..end).ok_or(Mp4Error::Truncated("esds payload"))?;
            match tag {
                0x05 => {
                    if payload.len() >= 2 {
                        track.aac_object_type = payload[0] >> 3;
                        track.aac_sample_rate_index =
                            ((payload[0] & 0x07) << 1) | (payload[1] >> 7);
                        track.aac_channels = (payload[1] >> 3) & 0x0f;
                    }
                    return Ok(true);
                }
                0x03 => {
                    // ES_ID(2) + flags(1); optional fields by flags.
                    if payload.len() < 3 {
                        return Err(Mp4Error::Truncated("es desc"));
                    }
                    let flags = payload[2];
                    let mut skip = 3usize;
                    if flags & 0x80 != 0 {
                        skip += 2;
                    }
                    if flags & 0x40 != 0 {
                        skip += 1 + u8at(payload, skip)? as usize;
                    }
                    if flags & 0x20 != 0 {
                        skip += 2;
                    }
                    let inner = payload.get(skip..).ok_or(Mp4Error::Truncated("es inner"))?;
                    if walk(inner, track, depth + 1)? {
                        return Ok(true);
                    }
                }
                0x04 => {
                    // DecoderConfigDescriptor: 13 fixed bytes then
                    // DecoderSpecificInfo.
                    if payload.len() < 13 {
                        return Err(Mp4Error::Truncated("decoder config"));
                    }
                    if walk(&payload[13..], track, depth + 1)? {
                        return Ok(true);
                    }
                }
                _ => {}
            }
            off = end;
        }
        Ok(false)
    }
    let _ = &mut data;
    walk(data, track, 0)?;
    Ok(())
}

fn parse_stsd(body: &[u8], track: &mut Track) -> R<()> {
    // FullBox(4) + entry_count(4), then sample entries.
    let count = u32at(body, 4)? as usize;
    if count == 0 {
        return Err(Mp4Error::Missing("stsd entry"));
    }
    let entries = children(body.get(8..).ok_or(Mp4Error::Truncated("stsd"))?)?;
    let entry = entries.first().ok_or(Mp4Error::Missing("stsd entry"))?;
    let b = entry.body;
    match &entry.kind {
        b"avc1" | b"avc3" => {
            track.codec = Codec::H264;
            track.width = u16at(b, 24)? as u32;
            track.height = u16at(b, 26)? as u32;
            // VisualSampleEntry fixed part is 78 bytes.
            let inner = children(b.get(78..).ok_or(Mp4Error::Truncated("avc1"))?)?;
            let avcc = find(&inner, b"avcC").ok_or(Mp4Error::Missing("avcC"))?;
            parse_avcc(avcc, track)?;
        }
        b"mp4a" => {
            track.codec = Codec::Aac;
            track.channels = u16at(b, 16)?;
            track.sample_size_bits = u16at(b, 18)?;
            track.sample_rate = u32at(b, 24)? >> 16;
            // AudioSampleEntry v0 fixed part is 28 bytes.
            let inner = children(b.get(28..).ok_or(Mp4Error::Truncated("mp4a"))?)?;
            if let Some(esds) = find(&inner, b"esds") {
                parse_esds(esds, track)?;
            }
            if track.aac_channels > 0 {
                track.channels = track.aac_channels as u16;
            }
            const RATES: [u32; 13] =
                [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
            if (track.aac_sample_rate_index as usize) < RATES.len() && track.aac_sample_rate_index != 15 {
                track.sample_rate = RATES[track.aac_sample_rate_index as usize];
            }
        }
        b"ipcm" => {
            // ISO PCM: pcmC child carries endianness.
            track.channels = u16at(b, 16)?;
            track.sample_size_bits = u16at(b, 18)?;
            track.sample_rate = u32at(b, 24)? >> 16;
            let mut little = true;
            if let Ok(inner) = children(b.get(28..).unwrap_or(&[])) {
                if let Some(pcmc) = find(&inner, b"pcmC") {
                    if pcmc.len() >= 6 {
                        little = pcmc[4] & 1 == 1;
                        track.sample_size_bits = pcmc[5] as u16;
                    }
                }
            }
            track.codec = if little { Codec::PcmS16Le } else { Codec::PcmS16Be };
        }
        b"sowt" => {
            track.codec = Codec::PcmS16Le;
            track.channels = u16at(b, 16)?;
            track.sample_size_bits = u16at(b, 18)?;
            track.sample_rate = u32at(b, 24)? >> 16;
        }
        b"twos" => {
            track.codec = Codec::PcmS16Be;
            track.channels = u16at(b, 16)?;
            track.sample_size_bits = u16at(b, 18)?;
            track.sample_rate = u32at(b, 24)? >> 16;
        }
        other => {
            track.codec = Codec::Other(*other);
            if track.is_video() {
                track.width = u16at(b, 24).unwrap_or(0) as u32;
                track.height = u16at(b, 26).unwrap_or(0) as u32;
            }
        }
    }
    Ok(())
}

fn parse_stbl(body: &[u8], track: &mut Track) -> R<()> {
    let boxes = children(body)?;
    let stsd = find(&boxes, b"stsd").ok_or(Mp4Error::Missing("stsd"))?;
    parse_stsd(stsd, track)?;

    // stts: (count, delta) runs -> per-sample duration + DTS.
    let stts = find(&boxes, b"stts").ok_or(Mp4Error::Missing("stts"))?;
    let n_runs = u32at(stts, 4)? as usize;
    let mut durations: Vec<u32> = Vec::new();
    for i in 0..n_runs {
        let count = u32at(stts, 8 + i * 8)? as usize;
        let delta = u32at(stts, 12 + i * 8)?;
        if durations.len() + count > 4_000_000 {
            return Err(Mp4Error::BadBox("stts count"));
        }
        durations.extend(std::iter::repeat(delta).take(count));
    }
    let total = durations.len();
    if total == 0 {
        return Err(Mp4Error::Missing("samples"));
    }

    // ctts (optional): composition offsets -> PTS = DTS + off.
    let mut ctts: Vec<u64> = vec![0; total];
    if let Some(ctts_body) = find(&boxes, b"ctts") {
        let version = u8at(ctts_body, 0)?;
        let n = u32at(ctts_body, 4)? as usize;
        let mut idx = 0usize;
        for i in 0..n {
            let count = u32at(ctts_body, 8 + i * 8)? as usize;
            let off = u32at(ctts_body, 12 + i * 8)?;
            let off = if version == 1 { off as i32 as i64 } else { off as i64 };
            for _ in 0..count {
                if idx < total {
                    ctts[idx] = off.max(0) as u64;
                }
                idx += 1;
            }
        }
    }

    // stsz: sample sizes.
    let stsz = find(&boxes, b"stsz").ok_or(Mp4Error::Missing("stsz"))?;
    let uniform = u32at(stsz, 4)?;
    let count = u32at(stsz, 8)? as usize;
    if count != total {
        // stts total is authoritative for timing; sizes must
        // cover at least the timed samples.
        if count < total {
            return Err(Mp4Error::BadBox("stsz count"));
        }
    }
    let mut sizes: Vec<usize> = Vec::with_capacity(total);
    for i in 0..total {
        let s = if uniform != 0 { uniform } else { u32at(stsz, 12 + i * 4)? };
        sizes.push(s as usize);
    }

    // stsc + stco/co64: chunk offsets and samples per chunk.
    let stsc = find(&boxes, b"stsc").ok_or(Mp4Error::Missing("stsc"))?;
    let n_sc = u32at(stsc, 4)? as usize;
    let mut sc: Vec<(u32, u32)> = Vec::new();
    for i in 0..n_sc {
        sc.push((u32at(stsc, 8 + i * 12)?, u32at(stsc, 12 + i * 12)?));
    }
    let mut chunk_offsets: Vec<usize> = Vec::new();
    if let Some(stco) = find(&boxes, b"stco") {
        let n = u32at(stco, 4)? as usize;
        for i in 0..n {
            chunk_offsets.push(u32at(stco, 8 + i * 4)? as usize);
        }
    } else if let Some(co64) = find(&boxes, b"co64") {
        let n = u32at(co64, 4)? as usize;
        for i in 0..n {
            chunk_offsets.push(u64at(co64, 8 + i * 8)? as usize);
        }
    } else {
        return Err(Mp4Error::Missing("stco/co64"));
    }

    // stss (optional): sync sample numbers (1-based). Absent
    // means every sample is sync.
    let mut sync: Vec<bool> = vec![true; total];
    if let Some(stss) = find(&boxes, b"stss") {
        sync.iter_mut().for_each(|s| *s = false);
        let n = u32at(stss, 4)? as usize;
        for i in 0..n {
            let num = u32at(stss, 8 + i * 4)? as usize;
            if num >= 1 && num <= total {
                sync[num - 1] = true;
            }
        }
    }

    let mut samples: Vec<Sample> = Vec::with_capacity(total);
    let mut dts: u64 = 0;
    let mut sample_idx = 0usize;
    for (chunk_i, chunk_off) in chunk_offsets.iter().enumerate() {
        let chunk_num = chunk_i as u32 + 1;
        let per_chunk = sc
            .iter()
            .rev()
            .find(|(first, _)| *first <= chunk_num)
            .map(|(_, per)| *per)
            .ok_or(Mp4Error::BadBox("stsc"))? as usize;
        let mut off = *chunk_off;
        for _ in 0..per_chunk {
            if sample_idx >= total {
                break;
            }
            let size = sizes[sample_idx];
            samples.push(Sample {
                offset: off,
                size,
                dts,
                pts: dts + ctts[sample_idx],
                duration: durations[sample_idx],
                sync: sync[sample_idx],
            });
            dts += durations[sample_idx] as u64;
            off += size;
            sample_idx += 1;
        }
        if sample_idx >= total {
            break;
        }
    }
    if samples.len() != total {
        return Err(Mp4Error::BadBox("sample table walk"));
    }
    track.samples = samples;
    Ok(())
}

fn parse_trak(body: &[u8]) -> R<Track> {
    let boxes = children(body)?;
    let mut track = Track {
        id: 0,
        handler: [0; 4],
        codec: Codec::Other([0; 4]),
        timescale: 0,
        duration_ticks: 0,
        width: 0,
        height: 0,
        channels: 0,
        sample_rate: 0,
        sample_size_bits: 0,
        sps: Vec::new(),
        pps: Vec::new(),
        nal_length_size: 4,
        aac_object_type: 0,
        aac_sample_rate_index: 0,
        aac_channels: 0,
        samples: Vec::new(),
    };
    let tkhd = find(&boxes, b"tkhd").ok_or(Mp4Error::Missing("tkhd"))?;
    let (id, _dur, w, h) = parse_tkhd(tkhd)?;
    track.id = id;
    track.width = w;
    track.height = h;
    let mdia = find(&boxes, b"mdia").ok_or(Mp4Error::Missing("mdia"))?;
    let mdia_boxes = children(mdia)?;
    let mdhd = find(&mdia_boxes, b"mdhd").ok_or(Mp4Error::Missing("mdhd"))?;
    let (timescale, duration) = parse_mdhd(mdhd)?;
    track.timescale = timescale;
    track.duration_ticks = duration;
    let hdlr = find(&mdia_boxes, b"hdlr").ok_or(Mp4Error::Missing("hdlr"))?;
    track.handler = fourcc(hdlr, 8)?;
    let minf = find(&mdia_boxes, b"minf").ok_or(Mp4Error::Missing("minf"))?;
    let minf_boxes = children(minf)?;
    let stbl = find(&minf_boxes, b"stbl").ok_or(Mp4Error::Missing("stbl"))?;
    parse_stbl(stbl, &mut track)?;
    Ok(track)
}

/// Parse an MP4 file's structure (no sample data copied).
pub fn parse(data: &[u8]) -> R<Mp4File> {
    let top = children(data)?;
    if find(&top, b"moof").is_some() {
        return Err(Mp4Error::Fragmented);
    }
    let ftyp = find(&top, b"ftyp").ok_or(Mp4Error::Missing("ftyp"))?;
    let major_brand = fourcc(ftyp, 0)?;
    let moov = find(&top, b"moov").ok_or(Mp4Error::Missing("moov"))?;
    let moov_boxes = children(moov)?;
    let (movie_timescale, movie_duration_ticks) = match find(&moov_boxes, b"mvhd") {
        Some(mvhd) => parse_mvhd(mvhd)?,
        None => (0, 0),
    };
    let mut tracks = Vec::new();
    for b in &moov_boxes {
        if &b.kind == b"trak" {
            tracks.push(parse_trak(b.body)?);
        }
    }
    if tracks.is_empty() {
        return Err(Mp4Error::Missing("trak"));
    }
    Ok(Mp4File { major_brand, movie_timescale, movie_duration_ticks, tracks })
}

/// True when the bytes look like MP4 (ftyp at offset 4).
pub fn looks_like_mp4(data: &[u8]) -> bool {
    data.len() >= 12 && &data[4..8] == b"ftyp"
}

/// Split one avc1 sample into NAL units (length-prefixed).
pub fn split_nals(sample: &[u8], nal_length_size: usize) -> R<Vec<&[u8]>> {
    if !(1..=4).contains(&nal_length_size) {
        return Err(Mp4Error::BadBox("nal length size"));
    }
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + nal_length_size <= sample.len() {
        let mut len = 0usize;
        for i in 0..nal_length_size {
            len = (len << 8) | sample[off + i] as usize;
        }
        off += nal_length_size;
        let nal = sample.get(off..off + len).ok_or(Mp4Error::Truncated("nal"))?;
        out.push(nal);
        off += len;
    }
    if out.is_empty() {
        return Err(Mp4Error::BadBox("empty sample"));
    }
    Ok(out)
}

pub fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map(|b| b & 0x1f).unwrap_or(0)
}

/// Exp-Golomb reader over an RBSP (emulation-prevention
/// bytes removed by caller or here).
struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}
impl<'a> BitReader<'a> {
    fn bit(&mut self) -> R<u32> {
        let byte = self.data.get(self.pos / 8).copied().ok_or(Mp4Error::Truncated("sps bits"))?;
        let bit = (byte >> (7 - (self.pos % 8))) & 1;
        self.pos += 1;
        Ok(bit as u32)
    }
    fn bits(&mut self, n: usize) -> R<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Ok(v)
    }
    fn ue(&mut self) -> R<u32> {
        let mut zeros = 0usize;
        loop {
            if self.bit()? == 1 {
                break;
            }
            zeros += 1;
            if zeros > 31 {
                return Err(Mp4Error::BadBox("ue overflow"));
            }
        }
        Ok((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
    fn se(&mut self) -> R<i32> {
        let code = self.ue()?;
        Ok(if code % 2 == 1 { ((code + 1) / 2) as i32 } else { -((code / 2) as i32) })
    }
}

fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0usize;
    for &b in nal {
        if zeros >= 2 && b == 0x03 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpsInfo {
    pub profile_idc: u8,
    pub level_idc: u8,
    pub width: u32,
    pub height: u32,
    pub frame_mbs_only: bool,
}

/// Parse an SPS NAL (including its 1-byte header) for
/// profile/level and coded dimensions (cropping applied).
pub fn parse_sps(nal: &[u8]) -> R<SpsInfo> {
    if nal_type(nal) != 7 || nal.len() < 4 {
        return Err(Mp4Error::BadBox("not sps"));
    }
    let data = rbsp(&nal[1..]);
    let mut r = BitReader { data: &data, pos: 0 };
    let profile_idc = r.bits(8)? as u8;
    let _constraint = r.bits(8)?;
    let level_idc = r.bits(8)? as u8;
    let _sps_id = r.ue()?;
    let mut chroma_format_idc = 1u32;
    if matches!(profile_idc, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc == 3 {
            let _separate_colour = r.bit()?;
        }
        let _bit_depth_luma = r.ue()?;
        let _bit_depth_chroma = r.ue()?;
        let _qpprime = r.bit()?;
        let seq_scaling = r.bit()?;
        if seq_scaling == 1 {
            let lists = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..lists {
                if r.bit()? == 1 {
                    let size = if i < 6 { 16 } else { 64 };
                    let mut last = 8i32;
                    let mut next = 8i32;
                    for _ in 0..size {
                        if next != 0 {
                            next = (last + r.se()? + 256) % 256;
                        }
                        last = if next == 0 { last } else { next };
                    }
                }
            }
        }
    }
    let _log2_max_frame_num = r.ue()?;
    let poc_type = r.ue()?;
    if poc_type == 0 {
        let _ = r.ue()?;
    } else if poc_type == 1 {
        let _ = r.bit()?;
        let _ = r.se()?;
        let _ = r.se()?;
        let cycles = r.ue()?;
        for _ in 0..cycles {
            let _ = r.se()?;
        }
    }
    let _max_ref = r.ue()?;
    let _gaps = r.bit()?;
    let width_mbs = r.ue()? + 1;
    let height_map = r.ue()? + 1;
    let frame_mbs_only = r.bit()? == 1;
    if !frame_mbs_only {
        let _mb_adaptive = r.bit()?;
    }
    let _direct_8x8 = r.bit()?;
    let cropping = r.bit()?;
    let (mut crop_l, mut crop_r, mut crop_t, mut crop_b) = (0u32, 0u32, 0u32, 0u32);
    if cropping == 1 {
        crop_l = r.ue()?;
        crop_r = r.ue()?;
        crop_t = r.ue()?;
        crop_b = r.ue()?;
    }
    let (sub_w, sub_h) = match chroma_format_idc {
        0 => (1u32, 1u32),
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let crop_unit_x = if chroma_format_idc == 0 { 1 } else { sub_w };
    let crop_unit_y = if chroma_format_idc == 0 { 2 - frame_mbs_only as u32 } else { sub_h * (2 - frame_mbs_only as u32) };
    let width = width_mbs * 16 - (crop_l + crop_r) * crop_unit_x;
    let height = (2 - frame_mbs_only as u32) * height_map * 16 - (crop_t + crop_b) * crop_unit_y;
    Ok(SpsInfo { profile_idc, level_idc, width, height, frame_mbs_only })
}

/// Validate one raw AAC access unit's leading structure:
/// returns the raw_data_block element id (0 = SCE, 1 = CPE)
/// or a typed error. Full spectral decode lives behind the
/// decoder interface in `decode`.
pub fn aac_first_element(sample: &[u8]) -> R<u8> {
    let first = sample.first().copied().ok_or(Mp4Error::Truncated("aac sample"))?;
    let id = first >> 5;
    if id > 7 {
        return Err(Mp4Error::BadBox("aac element id"));
    }
    Ok(id)
}

/// Decode a PCM sample (sowt/twos) to interleaved i16.
pub fn decode_pcm_sample(sample: &[u8], codec: Codec) -> Vec<i16> {
    let mut out = Vec::with_capacity(sample.len() / 2);
    for pair in sample.chunks_exact(2) {
        out.push(match codec {
            Codec::PcmS16Be => i16::from_be_bytes([pair[0], pair[1]]),
            _ => i16::from_le_bytes([pair[0], pair[1]]),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/../../tests/fixtures/mp4/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(path).expect("mp4 fixture")
    }

    #[test]
    fn demuxes_h264_aac_fixture() {
        let data = fixture("h264-aac.mp4");
        let f = parse(&data).unwrap();
        assert!((f.duration_secs() - 2.0).abs() < 0.05, "dur {}", f.duration_secs());
        let v = f.video_track().unwrap();
        assert_eq!(v.codec, Codec::H264);
        assert_eq!((v.width, v.height), (320, 240));
        assert_eq!(v.samples.len(), 60);
        assert!(!v.sps.is_empty() && !v.pps.is_empty());
        let sps = parse_sps(&v.sps[0]).unwrap();
        assert_eq!((sps.width, sps.height), (320, 240));
        assert_eq!(sps.profile_idc, 66);
        let first = f.sample_bytes(&data, &v.samples[0]).unwrap();
        let nals = split_nals(first, v.nal_length_size).unwrap();
        assert!(nals.iter().any(|n| nal_type(n) == 5), "first sample has IDR");
        assert!(v.samples[0].sync);
        let a = f.audio_track().unwrap();
        assert_eq!(a.codec, Codec::Aac);
        assert_eq!(a.sample_rate, 44100);
        assert_eq!(a.channels, 2);
        assert_eq!(a.aac_object_type, 2);
        assert!(a.samples.len() >= 80, "aac samples {}", a.samples.len());
        let au = f.sample_bytes(&data, &a.samples[0]).unwrap();
        assert!(aac_first_element(au).is_ok());
        // Seek to 1.5 s lands on the 1.0 s keyframe (g=30).
        let idx = v.seek_sample(1.5);
        assert_eq!(idx, 30);
        assert!(v.samples[idx].sync);
    }

    #[test]
    fn demuxes_pcm_fixture_and_decodes_audio() {
        let data = fixture("h264-pcm.mp4");
        let f = parse(&data).unwrap();
        let a = f.audio_track().unwrap();
        assert!(matches!(a.codec, Codec::PcmS16Le | Codec::PcmS16Be));
        let mut pcm = Vec::new();
        for s in &a.samples {
            pcm.extend(decode_pcm_sample(f.sample_bytes(&data, s).unwrap(), a.codec));
        }
        assert!(pcm.len() > 80_000, "pcm {}", pcm.len());
        let rms = (pcm.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / pcm.len() as f64).sqrt();
        assert!(rms > 1000.0, "rms {rms}");
    }

    #[test]
    fn malformed_inputs_error_not_panic() {
        assert!(parse(&[]).is_err());
        assert!(parse(b"not an mp4 at all........").is_err());
        let data = fixture("h264-aac.mp4");
        for cut in [10usize, 100, 500, 2000] {
            let _ = parse(&data[..cut.min(data.len())]);
        }
        let mut bad = data.clone();
        bad[0] = 0xff;
        bad[1] = 0xff;
        assert!(parse(&bad).is_err());
    }
}
