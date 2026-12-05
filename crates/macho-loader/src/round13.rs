//! Mach-O loader round 13: `LC_FUNCTION_STARTS` delta
//! decoding, `LC_DATA_IN_CODE` ranges, and a code-region
//! audit over both.
//!
//! The unwind and profiling machinery reads two tables this
//! loader has not decoded yet. `LC_FUNCTION_STARTS` is a
//! stream of ULEB128 deltas from the start of `__TEXT`;
//! each nonzero delta advances to the next function, and a
//! zero delta ends the stream. `LC_DATA_IN_CODE` lists
//! byte ranges inside `__TEXT` that hold data (jump tables,
//! literal pools) rather than instructions, each tagged
//! with a kind. A malformed starts stream (a delta landing
//! outside `__TEXT`, a truncated ULEB) or a data range
//! overlapping a function start breaks symbolication, so
//! this round decodes both tables strictly and audits them
//! against each other: function starts sorted and inside
//! the text segment, data ranges inside the segment and
//! disjoint from function bodies they would corrupt, and
//! address-to-function lookup for crash reports.

/// One `LC_DATA_IN_CODE` entry: a byte range inside
/// `__TEXT` holding data, not instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataInCode13 {
    /// Offset from the start of `__TEXT`.
    pub offset: u64,
    pub length: u64,
    /// `DICE_KIND_*`: 1 data, 2 jump table 8-bit,
    /// 3 jump table 16-bit, 4 jump table 32-bit,
    /// 5 absolute jump table 32-bit.
    pub kind: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeTableError13 {
    /// The starts stream ended mid-ULEB128.
    TruncatedUleb { at: usize },
    /// A ULEB128 exceeded 64 bits of payload.
    UlebOverflow { at: usize },
    /// A function start landed outside `__TEXT`.
    StartOutsideText { offset: u64, text_size: u64 },
    /// A data-in-code range escapes `__TEXT`.
    DataOutsideText { offset: u64, length: u64, text_size: u64 },
    /// A data-in-code kind outside 1..=5.
    UnknownDataKind { kind: u16 },
    /// A data-in-code entry with zero length.
    EmptyDataRange { offset: u64 },
    /// The data-in-code blob is not a whole number of
    /// 10-byte entries.
    RaggedDataTable { bytes: usize },
}

/// Decode an `LC_FUNCTION_STARTS` stream into sorted
/// function offsets from the start of `__TEXT`. A zero
/// delta terminates the stream; trailing bytes after the
/// terminator must be zero padding, as linkers emit.
pub fn decode_function_starts13(
    stream: &[u8],
    text_size: u64,
) -> Result<Vec<u64>, CodeTableError13> {
    let mut starts = Vec::new();
    let mut offset: u64 = 0;
    let mut i = 0usize;
    while i < stream.len() {
        let at = i;
        let mut value: u64 = 0;
        let mut shift = 0u32;
        loop {
            if i >= stream.len() {
                return Err(CodeTableError13::TruncatedUleb { at });
            }
            let byte = stream[i];
            i += 1;
            let low = (byte & 0x7f) as u64;
            if shift == 63 && low > 1 {
                return Err(CodeTableError13::UlebOverflow { at });
            }
            value |= low << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 63 {
                return Err(CodeTableError13::UlebOverflow { at });
            }
        }
        if value == 0 {
            // Terminator: the rest must be zero padding.
            if stream[i..].iter().any(|b| *b != 0) {
                return Err(CodeTableError13::TruncatedUleb { at: i });
            }
            return Ok(starts);
        }
        offset = offset.checked_add(value).ok_or(CodeTableError13::UlebOverflow { at })?;
        if offset >= text_size {
            return Err(CodeTableError13::StartOutsideText { offset, text_size });
        }
        starts.push(offset);
    }
    Ok(starts)
}

/// Parse an `LC_DATA_IN_CODE` blob: 10-byte little-endian
/// entries of offset (u32), length (u16), kind (u16),
/// reserved (u16).
pub fn parse_data_in_code13(
    blob: &[u8],
    text_size: u64,
) -> Result<Vec<DataInCode13>, CodeTableError13> {
    if blob.len() % 10 != 0 {
        return Err(CodeTableError13::RaggedDataTable { bytes: blob.len() });
    }
    let mut entries = Vec::with_capacity(blob.len() / 10);
    for chunk in blob.chunks_exact(10) {
        let offset = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64;
        let length = u16::from_le_bytes([chunk[4], chunk[5]]) as u64;
        let kind = u16::from_le_bytes([chunk[6], chunk[7]]);
        if !(1..=5).contains(&kind) {
            return Err(CodeTableError13::UnknownDataKind { kind });
        }
        if length == 0 {
            return Err(CodeTableError13::EmptyDataRange { offset });
        }
        if offset + length > text_size {
            return Err(CodeTableError13::DataOutsideText { offset, length, text_size });
        }
        entries.push(DataInCode13 { offset, length, kind });
    }
    Ok(entries)
}

/// The function containing `offset`: the greatest start at
/// or below it, with the function's end (next start or the
/// segment end).
pub fn function_containing13(
    starts: &[u64],
    text_size: u64,
    offset: u64,
) -> Option<(u64, u64)> {
    if offset >= text_size {
        return None;
    }
    let idx = match starts.binary_search(&offset) {
        Ok(i) => i,
        Err(0) => return None,
        Err(i) => i - 1,
    };
    let end = starts.get(idx + 1).copied().unwrap_or(text_size);
    Some((starts[idx], end))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeAuditIssue13 {
    /// A data range covers a function start byte.
    DataCoversFunctionStart { data_offset: u64, start: u64 },
    /// Two data ranges overlap.
    OverlappingData { first: u64, second: u64 },
    /// A jump table whose length is not a whole number of
    /// entries for its kind.
    RaggedJumpTable { offset: u64, kind: u16, length: u64 },
}

/// Audit decoded starts against data-in-code ranges: data
/// must not cover a function start, ranges must not
/// overlap, and jump tables must hold whole entries.
pub fn audit_code_regions13(
    starts: &[u64],
    data: &[DataInCode13],
) -> Vec<CodeAuditIssue13> {
    let mut issues = Vec::new();
    let mut sorted: Vec<DataInCode13> = data.to_vec();
    sorted.sort_by_key(|d| d.offset);
    for (i, d) in sorted.iter().enumerate() {
        if let Some(next) = sorted.get(i + 1) {
            if d.offset + d.length > next.offset {
                issues.push(CodeAuditIssue13::OverlappingData {
                    first: d.offset,
                    second: next.offset,
                });
            }
        }
        let entry_size = match d.kind {
            2 => 1,
            3 => 2,
            4 | 5 => 4,
            _ => 0,
        };
        if entry_size > 0 && d.length % entry_size != 0 {
            issues.push(CodeAuditIssue13::RaggedJumpTable {
                offset: d.offset,
                kind: d.kind,
                length: d.length,
            });
        }
        for start in starts {
            if *start >= d.offset && *start < d.offset + d.length {
                issues.push(CodeAuditIssue13::DataCoversFunctionStart {
                    data_offset: d.offset,
                    start: *start,
                });
            }
        }
    }
    issues
}

/// Bytes of `__TEXT` that are instructions: segment size
/// minus data-in-code coverage.
pub fn instruction_bytes13(text_size: u64, data: &[DataInCode13]) -> u64 {
    let covered: u64 = data.iter().map(|d| d.length).sum();
    text_size.saturating_sub(covered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts_stream(deltas: &[u64]) -> Vec<u8> {
        let mut out = Vec::new();
        for d in deltas {
            let mut v = *d;
            loop {
                let b = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(b);
                    break;
                }
                out.push(b | 0x80);
            }
        }
        out.push(0);
        out
    }

    #[test]
    fn decodes_deltas_into_offsets() {
        let stream = starts_stream(&[0x100, 0x40, 0x80, 0x20]);
        let starts = decode_function_starts13(&stream, 0x1000).unwrap();
        assert_eq!(starts, vec![0x100, 0x140, 0x1c0, 0x1e0]);
    }

    #[test]
    fn terminator_padding_must_be_zero() {
        let mut stream = starts_stream(&[0x10]);
        stream.extend_from_slice(&[0, 0, 0]);
        assert_eq!(decode_function_starts13(&stream, 0x100).unwrap(), vec![0x10]);
        let mut bad = starts_stream(&[0x10]);
        bad.push(0x05);
        assert!(matches!(
            decode_function_starts13(&bad, 0x100),
            Err(CodeTableError13::TruncatedUleb { .. })
        ));
    }

    #[test]
    fn truncated_and_overflowing_ulebs_are_refused() {
        assert!(matches!(
            decode_function_starts13(&[0x80], 0x100),
            Err(CodeTableError13::TruncatedUleb { at: 0 })
        ));
        let overflow = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f];
        assert!(matches!(
            decode_function_starts13(&overflow, u64::MAX),
            Err(CodeTableError13::UlebOverflow { .. })
        ));
    }

    #[test]
    fn starts_outside_text_are_refused() {
        let stream = starts_stream(&[0x80, 0x80]);
        assert!(matches!(
            decode_function_starts13(&stream, 0x100),
            Err(CodeTableError13::StartOutsideText { offset: 0x100, .. })
        ));
    }

    #[test]
    fn parses_data_in_code_entries() {
        let mut blob = Vec::new();
        blob.extend_from_slice(&0x200u32.to_le_bytes());
        blob.extend_from_slice(&16u16.to_le_bytes());
        blob.extend_from_slice(&4u16.to_le_bytes());
        blob.extend_from_slice(&0u16.to_le_bytes());
        let entries = parse_data_in_code13(&blob, 0x1000).unwrap();
        assert_eq!(entries, vec![DataInCode13 { offset: 0x200, length: 16, kind: 4 }]);
        assert!(matches!(
            parse_data_in_code13(&blob[..9], 0x1000),
            Err(CodeTableError13::RaggedDataTable { bytes: 9 })
        ));
    }

    #[test]
    fn data_validation_catches_kind_empty_and_escape() {
        let mut blob = Vec::new();
        blob.extend_from_slice(&0x10u32.to_le_bytes());
        blob.extend_from_slice(&8u16.to_le_bytes());
        blob.extend_from_slice(&9u16.to_le_bytes());
        blob.extend_from_slice(&0u16.to_le_bytes());
        assert!(matches!(
            parse_data_in_code13(&blob, 0x1000),
            Err(CodeTableError13::UnknownDataKind { kind: 9 })
        ));
        blob[6] = 1;
        blob[4] = 0;
        blob[5] = 0;
        assert!(matches!(
            parse_data_in_code13(&blob, 0x1000),
            Err(CodeTableError13::EmptyDataRange { offset: 0x10 })
        ));
        blob[4] = 8;
        assert!(matches!(
            parse_data_in_code13(&blob, 0x14),
            Err(CodeTableError13::DataOutsideText { .. })
        ));
    }

    #[test]
    fn containing_lookup_finds_function_bounds() {
        let starts = vec![0x100, 0x140, 0x1c0];
        assert_eq!(function_containing13(&starts, 0x1000, 0x150), Some((0x140, 0x1c0)));
        assert_eq!(function_containing13(&starts, 0x1000, 0x1c0), Some((0x1c0, 0x1000)));
        assert_eq!(function_containing13(&starts, 0x1000, 0x50), None);
        assert_eq!(function_containing13(&starts, 0x1000, 0x1000), None);
    }

    #[test]
    fn audit_flags_data_covering_starts_and_overlaps() {
        let starts = vec![0x100, 0x140];
        let data = vec![
            DataInCode13 { offset: 0x138, length: 16, kind: 1 },
            DataInCode13 { offset: 0x140, length: 8, kind: 1 },
        ];
        let issues = audit_code_regions13(&starts, &data);
        assert!(issues.contains(&CodeAuditIssue13::OverlappingData { first: 0x138, second: 0x140 }));
        assert!(issues.contains(&CodeAuditIssue13::DataCoversFunctionStart {
            data_offset: 0x138,
            start: 0x140
        }));
    }

    #[test]
    fn audit_flags_ragged_jump_tables() {
        let data = vec![DataInCode13 { offset: 0x200, length: 6, kind: 4 }];
        let issues = audit_code_regions13(&[], &data);
        assert_eq!(
            issues,
            vec![CodeAuditIssue13::RaggedJumpTable { offset: 0x200, kind: 4, length: 6 }]
        );
        let ok = vec![DataInCode13 { offset: 0x200, length: 8, kind: 4 }];
        assert!(audit_code_regions13(&[], &ok).is_empty());
    }

    #[test]
    fn instruction_bytes_subtract_data_coverage() {
        let data = vec![
            DataInCode13 { offset: 0x200, length: 16, kind: 4 },
            DataInCode13 { offset: 0x300, length: 8, kind: 1 },
        ];
        assert_eq!(instruction_bytes13(0x1000, &data), 0x1000 - 24);
        assert_eq!(instruction_bytes13(10, &data), 0);
    }
}
