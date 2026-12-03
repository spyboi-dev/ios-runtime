//! Round 6: DER entitlements decoding and encoding.
//!
//! Modern code signatures carry entitlements twice: the XML
//! plist in `CSSLOT_ENTITLEMENTS` and a DER encoding in
//! `CSSLOT_DER_ENTITLEMENTS`, which the kernel reads first.
//! Round 5 reported the DER form as present-or-absent; this
//! round decodes it.
//!
//! The DER entitlements blob is the 8-byte magic/length header
//! followed by one DER value: a SEQUENCE holding a SET of
//! entries, each entry a SEQUENCE of a UTF8String key and one
//! value. Values are BOOLEAN, INTEGER, UTF8String (IA5String
//! accepted), a SEQUENCE of values (an array), or a SEQUENCE
//! of key/value SEQUENCEs (a nested dict). A SEQUENCE whose
//! elements are all two-element SEQUENCEs starting with a
//! UTF8String decodes as a dict; anything else decodes as an
//! array. That is the only reading the format allows, since
//! DER carries no array/dict tag distinction here.
//!
//! The decoder is strict DER: definite lengths only
//! (indefinite form refused), long-form lengths must be
//! minimal, BOOLEAN must be 0x00 or 0xFF, INTEGER must be
//! minimal two's complement, and trailing bytes after the
//! top-level value are refused. Duplicate keys at any dict
//! level are refused.
//!
//! The encoder emits canonical DER: SET members sorted by
//! their encoded bytes, minimal lengths and integers. A
//! decode-encode round trip therefore canonicalizes.

use crate::round5::{SuperBlob5, CSMAGIC_EMBEDDED_DER_ENTITLEMENTS, CSSLOT_DER_ENTITLEMENTS};
use crate::LoaderError;

pub const TAG_BOOLEAN6: u8 = 0x01;
pub const TAG_INTEGER6: u8 = 0x02;
pub const TAG_OCTET_STRING6: u8 = 0x04;
pub const TAG_OID6: u8 = 0x06;
pub const TAG_UTF8_STRING6: u8 = 0x0c;
pub const TAG_SEQUENCE6: u8 = 0x30;
pub const TAG_SET6: u8 = 0x31;
pub const TAG_IA5_STRING6: u8 = 0x16;
/// Context-specific constructed [0], the EXPLICIT wrapper
/// CMS uses around eContent and certificates.
pub const TAG_CONTEXT_0_6: u8 = 0xa0;

/// One decoded DER value in an entitlements tree.
#[derive(Debug, Clone, PartialEq)]
pub enum DerValue6 {
    Bool(bool),
    Int(i64),
    Text(String),
    Array(Vec<DerValue6>),
    Dict(Vec<(String, DerValue6)>),
}

/// A parsed DER TLV: tag byte, content bytes, and the total
/// encoded length including header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DerTlv6<'a> {
    pub tag: u8,
    pub content: &'a [u8],
    pub total_len: usize,
}

fn der_err(msg: &'static str) -> LoaderError {
    LoaderError::NotImplemented(msg)
}

/// Read one DER TLV at the start of `data`. Lengths must be
/// definite and minimal; multi-byte tags are refused (the
/// entitlements and CMS grammars never use them).
pub fn read_tlv6(data: &[u8]) -> Result<DerTlv6<'_>, LoaderError> {
    let tag = *data.first().ok_or(der_err("DER value truncated at tag"))?;
    if tag & 0x1f == 0x1f {
        return Err(der_err("DER multi-byte tag not supported"));
    }
    let len_byte = *data.get(1).ok_or(der_err("DER value truncated at length"))?;
    let (len, header_len) = if len_byte & 0x80 == 0 {
        (len_byte as usize, 2)
    } else {
        let n = (len_byte & 0x7f) as usize;
        if n == 0 {
            return Err(der_err("DER indefinite length refused"));
        }
        if n > 4 {
            return Err(der_err("DER length over 4 bytes refused"));
        }
        let bytes = data
            .get(2..2 + n)
            .ok_or(der_err("DER length bytes truncated"))?;
        if bytes[0] == 0 {
            return Err(der_err("DER length not minimal"));
        }
        let mut len = 0usize;
        for b in bytes {
            len = (len << 8) | *b as usize;
        }
        if len < 128 {
            return Err(der_err("DER long-form length for short value"));
        }
        (len, 2 + n)
    };
    let content = data
        .get(header_len..header_len + len)
        .ok_or(der_err("DER content truncated"))?;
    Ok(DerTlv6 {
        tag,
        content,
        total_len: header_len + len,
    })
}

/// Split a constructed value's content into child TLVs. The
/// children must exactly fill the content.
pub fn child_tlvs6(content: &[u8]) -> Result<Vec<DerTlv6<'_>>, LoaderError> {
    let mut out = Vec::new();
    let mut rest = content;
    while !rest.is_empty() {
        let tlv = read_tlv6(rest)?;
        out.push(tlv);
        rest = &rest[tlv.total_len..];
    }
    Ok(out)
}

/// Decode a DER INTEGER's content as i64. The encoding must
/// be minimal two's complement and fit in 8 bytes.
pub fn decode_int6(content: &[u8]) -> Result<i64, LoaderError> {
    if content.is_empty() || content.len() > 8 {
        return Err(der_err("DER integer length out of range"));
    }
    if content.len() > 1 {
        let redundant = (content[0] == 0x00 && content[1] & 0x80 == 0)
            || (content[0] == 0xff && content[1] & 0x80 != 0);
        if redundant {
            return Err(der_err("DER integer not minimal"));
        }
    }
    let mut value: i64 = if content[0] & 0x80 != 0 { -1 } else { 0 };
    for b in content {
        value = (value << 8) | *b as i64;
    }
    Ok(value)
}

fn decode_text6(tlv: &DerTlv6) -> Result<String, LoaderError> {
    match tlv.tag {
        TAG_UTF8_STRING6 => std::str::from_utf8(tlv.content)
            .map(|s| s.to_string())
            .map_err(|_| der_err("DER UTF8String is not valid UTF-8")),
        TAG_IA5_STRING6 => {
            if tlv.content.iter().any(|b| *b >= 0x80) {
                return Err(der_err("DER IA5String holds non-ASCII"));
            }
            Ok(tlv.content.iter().map(|b| *b as char).collect())
        }
        _ => Err(der_err("DER text value has wrong tag")),
    }
}

fn is_pair6(tlv: &DerTlv6) -> bool {
    if tlv.tag != TAG_SEQUENCE6 {
        return false;
    }
    match child_tlvs6(tlv.content) {
        Ok(children) => {
            children.len() == 2
                && (children[0].tag == TAG_UTF8_STRING6 || children[0].tag == TAG_IA5_STRING6)
        }
        Err(_) => false,
    }
}

fn decode_value6(tlv: &DerTlv6) -> Result<DerValue6, LoaderError> {
    match tlv.tag {
        TAG_BOOLEAN6 => {
            if tlv.content.len() != 1 {
                return Err(der_err("DER boolean length is not 1"));
            }
            match tlv.content[0] {
                0x00 => Ok(DerValue6::Bool(false)),
                0xff => Ok(DerValue6::Bool(true)),
                _ => Err(der_err("DER boolean is not 0x00 or 0xFF")),
            }
        }
        TAG_INTEGER6 => Ok(DerValue6::Int(decode_int6(tlv.content)?)),
        TAG_UTF8_STRING6 | TAG_IA5_STRING6 => Ok(DerValue6::Text(decode_text6(tlv)?)),
        TAG_SEQUENCE6 => {
            let children = child_tlvs6(tlv.content)?;
            if !children.is_empty() && children.iter().all(is_pair6) {
                Ok(DerValue6::Dict(decode_pairs6(&children)?))
            } else {
                let mut items = Vec::with_capacity(children.len());
                for child in &children {
                    items.push(decode_value6(child)?);
                }
                Ok(DerValue6::Array(items))
            }
        }
        _ => Err(der_err("DER value tag not in entitlements grammar")),
    }
}

fn decode_pairs6(pairs: &[DerTlv6]) -> Result<Vec<(String, DerValue6)>, LoaderError> {
    let mut out: Vec<(String, DerValue6)> = Vec::with_capacity(pairs.len());
    for pair in pairs {
        if pair.tag != TAG_SEQUENCE6 {
            return Err(der_err("DER entitlement entry is not a SEQUENCE"));
        }
        let children = child_tlvs6(pair.content)?;
        if children.len() != 2 {
            return Err(der_err("DER entitlement entry does not hold key and value"));
        }
        let key = decode_text6(&children[0])?;
        if out.iter().any(|(k, _)| *k == key) {
            return Err(der_err("DER entitlements hold a duplicate key"));
        }
        out.push((key, decode_value6(&children[1])?));
    }
    Ok(out)
}

/// Decoded DER entitlements: the top-level key/value pairs
/// in encoded order.
#[derive(Debug, Clone, PartialEq)]
pub struct DerEntitlements6 {
    pub entries: Vec<(String, DerValue6)>,
}

impl DerEntitlements6 {
    pub fn get(&self, key: &str) -> Option<&DerValue6> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn keys(&self) -> Vec<&str> {
        self.entries.iter().map(|(k, _)| k.as_str()).collect()
    }

    pub fn bool_value(&self, key: &str) -> Option<bool> {
        match self.get(key) {
            Some(DerValue6::Bool(b)) => Some(*b),
            _ => None,
        }
    }

    pub fn string_value(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(DerValue6::Text(s)) => Some(s),
            _ => None,
        }
    }

    pub fn array_strings(&self, key: &str) -> Vec<String> {
        match self.get(key) {
            Some(DerValue6::Array(items)) => items
                .iter()
                .filter_map(|v| match v {
                    DerValue6::Text(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Decode the DER entitlements blob (magic and length header
/// included, as stored in the superblob).
pub fn parse_der_entitlements6(blob: &[u8]) -> Result<DerEntitlements6, LoaderError> {
    if blob.len() < 8 {
        return Err(der_err("DER entitlements blob shorter than header"));
    }
    let magic = u32::from_be_bytes([blob[0], blob[1], blob[2], blob[3]]);
    if magic != CSMAGIC_EMBEDDED_DER_ENTITLEMENTS {
        return Err(der_err("DER entitlements magic mismatch"));
    }
    let declared = u32::from_be_bytes([blob[4], blob[5], blob[6], blob[7]]) as usize;
    if declared != blob.len() {
        return Err(der_err("DER entitlements length mismatch"));
    }
    let body = &blob[8..];
    let top = read_tlv6(body)?;
    if top.total_len != body.len() {
        return Err(der_err("DER entitlements hold trailing bytes"));
    }
    if top.tag != TAG_SEQUENCE6 {
        return Err(der_err("DER entitlements top level is not a SEQUENCE"));
    }
    let top_children = child_tlvs6(top.content)?;
    if top_children.len() != 1 || top_children[0].tag != TAG_SET6 {
        return Err(der_err("DER entitlements SEQUENCE does not hold one SET"));
    }
    let entries = decode_pairs6(&child_tlvs6(top_children[0].content)?)?;
    Ok(DerEntitlements6 { entries })
}

/// Decode the DER entitlements from a parsed superblob, when
/// the DER slot is present.
pub fn der_entitlements_from_superblob6(
    data: &[u8],
    superblob: &SuperBlob5,
) -> Result<Option<DerEntitlements6>, LoaderError> {
    match superblob.blob(data, CSSLOT_DER_ENTITLEMENTS) {
        Some(blob) => Ok(Some(parse_der_entitlements6(blob)?)),
        None => Ok(None),
    }
}

fn encode_length6(len: usize, out: &mut Vec<u8>) {
    if len < 128 {
        out.push(len as u8);
    } else {
        let mut bytes = Vec::new();
        let mut rest = len;
        while rest > 0 {
            bytes.push((rest & 0xff) as u8);
            rest >>= 8;
        }
        bytes.reverse();
        out.push(0x80 | bytes.len() as u8);
        out.extend_from_slice(&bytes);
    }
}

fn encode_tlv6(tag: u8, content: &[u8], out: &mut Vec<u8>) {
    out.push(tag);
    encode_length6(content.len(), out);
    out.extend_from_slice(content);
}

fn encode_int_content6(value: i64) -> Vec<u8> {
    let mut bytes = value.to_be_bytes().to_vec();
    while bytes.len() > 1
        && ((bytes[0] == 0x00 && bytes[1] & 0x80 == 0)
            || (bytes[0] == 0xff && bytes[1] & 0x80 != 0))
    {
        bytes.remove(0);
    }
    bytes
}

fn encode_value6(value: &DerValue6, out: &mut Vec<u8>) {
    match value {
        DerValue6::Bool(b) => encode_tlv6(TAG_BOOLEAN6, &[if *b { 0xff } else { 0x00 }], out),
        DerValue6::Int(i) => encode_tlv6(TAG_INTEGER6, &encode_int_content6(*i), out),
        DerValue6::Text(s) => encode_tlv6(TAG_UTF8_STRING6, s.as_bytes(), out),
        DerValue6::Array(items) => {
            let mut content = Vec::new();
            for item in items {
                encode_value6(item, &mut content);
            }
            encode_tlv6(TAG_SEQUENCE6, &content, out);
        }
        DerValue6::Dict(pairs) => {
            let mut content = Vec::new();
            for (key, val) in pairs {
                let mut pair = Vec::new();
                encode_tlv6(TAG_UTF8_STRING6, key.as_bytes(), &mut pair);
                encode_value6(val, &mut pair);
                encode_tlv6(TAG_SEQUENCE6, &pair, &mut content);
            }
            encode_tlv6(TAG_SEQUENCE6, &content, out);
        }
    }
}

/// Encode entitlements as a DER blob with the magic/length
/// header. SET members are sorted by encoded bytes, so the
/// output is canonical DER.
pub fn encode_der_entitlements6(entries: &[(String, DerValue6)]) -> Vec<u8> {
    let mut members: Vec<Vec<u8>> = Vec::with_capacity(entries.len());
    for (key, val) in entries {
        let mut pair = Vec::new();
        encode_tlv6(TAG_UTF8_STRING6, key.as_bytes(), &mut pair);
        encode_value6(val, &mut pair);
        let mut member = Vec::new();
        encode_tlv6(TAG_SEQUENCE6, &pair, &mut member);
        members.push(member);
    }
    members.sort();
    let mut set_content = Vec::new();
    for member in &members {
        set_content.extend_from_slice(member);
    }
    let mut set = Vec::new();
    encode_tlv6(TAG_SET6, &set_content, &mut set);
    let mut body = Vec::new();
    encode_tlv6(TAG_SEQUENCE6, &set, &mut body);
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&CSMAGIC_EMBEDDED_DER_ENTITLEMENTS.to_be_bytes());
    out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<(String, DerValue6)> {
        vec![
            (
                "application-identifier".to_string(),
                DerValue6::Text("TEAMID.com.example.app".to_string()),
            ),
            ("get-task-allow".to_string(), DerValue6::Bool(true)),
            (
                "com.apple.developer.team-identifier".to_string(),
                DerValue6::Text("TEAMID".to_string()),
            ),
            (
                "keychain-access-groups".to_string(),
                DerValue6::Array(vec![
                    DerValue6::Text("TEAMID.com.example.app".to_string()),
                    DerValue6::Text("TEAMID.shared".to_string()),
                ]),
            ),
            (
                "com.apple.developer.default-data-protection".to_string(),
                DerValue6::Text("NSFileProtectionComplete".to_string()),
            ),
        ]
    }

    #[test]
    fn der_round_trip_preserves_values() {
        let entries = sample_entries();
        let blob = encode_der_entitlements6(&entries);
        let decoded = parse_der_entitlements6(&blob).unwrap();
        assert_eq!(decoded.entries.len(), entries.len());
        assert_eq!(
            decoded.string_value("application-identifier"),
            Some("TEAMID.com.example.app")
        );
        assert_eq!(decoded.bool_value("get-task-allow"), Some(true));
        assert_eq!(
            decoded.array_strings("keychain-access-groups"),
            vec!["TEAMID.com.example.app", "TEAMID.shared"]
        );
        // Canonical: re-encoding the decode is byte-identical.
        let again = encode_der_entitlements6(&decoded.entries);
        assert_eq!(again, blob);
    }

    #[test]
    fn der_set_members_are_sorted_by_encoding() {
        // Input order is deliberately unsorted. Equal-length
        // keys and values, so encoded-byte order follows the
        // key text.
        let entries = vec![
            ("key-zzz".to_string(), DerValue6::Bool(true)),
            ("key-aaa".to_string(), DerValue6::Bool(true)),
        ];
        let blob = encode_der_entitlements6(&entries);
        let top = read_tlv6(&blob[8..]).unwrap();
        let set = child_tlvs6(top.content).unwrap()[0];
        let members = child_tlvs6(set.content).unwrap();
        assert_eq!(members.len(), 2);
        let text = String::from_utf8_lossy(set.content);
        assert!(text.find("key-aaa").unwrap() < text.find("key-zzz").unwrap());
        // Canonical DER: member encodings ascend bytewise.
        let first = &set.content[..members[0].total_len];
        let second = &set.content[members[0].total_len..];
        assert!(first < second);
    }

    #[test]
    fn der_nested_dict_and_int_round_trip() {
        let entries = vec![
            (
                "com.apple.developer.icloud-container-identifiers".to_string(),
                DerValue6::Array(vec![DerValue6::Text("iCloud.com.example".to_string())]),
            ),
            (
                "nested".to_string(),
                DerValue6::Dict(vec![
                    ("inner-flag".to_string(), DerValue6::Bool(false)),
                    ("inner-count".to_string(), DerValue6::Int(-42)),
                ]),
            ),
            ("big".to_string(), DerValue6::Int(0x0102_0304_0506)),
        ];
        let blob = encode_der_entitlements6(&entries);
        let decoded = parse_der_entitlements6(&blob).unwrap();
        match decoded.get("nested") {
            Some(DerValue6::Dict(pairs)) => {
                assert_eq!(pairs.len(), 2);
                assert_eq!(pairs[1].1, DerValue6::Int(-42));
            }
            other => panic!("nested dict decoded as {other:?}"),
        }
        assert_eq!(decoded.get("big"), Some(&DerValue6::Int(0x0102_0304_0506)));
    }

    #[test]
    fn der_long_form_length_round_trip() {
        let long = "x".repeat(300);
        let entries = vec![("long-value".to_string(), DerValue6::Text(long.clone()))];
        let blob = encode_der_entitlements6(&entries);
        let decoded = parse_der_entitlements6(&blob).unwrap();
        assert_eq!(decoded.string_value("long-value"), Some(long.as_str()));
    }

    #[test]
    fn der_rejects_bad_magic_and_length() {
        let mut blob = encode_der_entitlements6(&sample_entries());
        blob[0] ^= 0xff;
        assert!(parse_der_entitlements6(&blob).is_err());
        let mut blob = encode_der_entitlements6(&sample_entries());
        blob[7] ^= 0x01;
        assert!(parse_der_entitlements6(&blob).is_err());
    }

    #[test]
    fn der_rejects_duplicate_keys() {
        let entries = vec![
            ("dup".to_string(), DerValue6::Bool(true)),
            ("dup".to_string(), DerValue6::Bool(false)),
        ];
        let blob = encode_der_entitlements6(&entries);
        assert!(parse_der_entitlements6(&blob).is_err());
    }

    #[test]
    fn der_rejects_indefinite_and_nonminimal_lengths() {
        // SEQUENCE with indefinite length.
        let mut blob = Vec::new();
        blob.extend_from_slice(&CSMAGIC_EMBEDDED_DER_ENTITLEMENTS.to_be_bytes());
        let body = [TAG_SEQUENCE6, 0x80, TAG_SET6, 0x00, 0x00, 0x00];
        blob.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        blob.extend_from_slice(&body);
        assert!(parse_der_entitlements6(&blob).is_err());
        // Long-form length 0x81 0x05 for a 5-byte content.
        let mut blob = Vec::new();
        blob.extend_from_slice(&CSMAGIC_EMBEDDED_DER_ENTITLEMENTS.to_be_bytes());
        let body = [TAG_SEQUENCE6, 0x81, 0x05, TAG_SET6, 0x03, 0x30, 0x01, 0x00];
        blob.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        blob.extend_from_slice(&body);
        assert!(parse_der_entitlements6(&blob).is_err());
    }

    #[test]
    fn der_rejects_nonminimal_integer_and_bad_boolean() {
        assert!(decode_int6(&[0x00, 0x7f]).is_err());
        assert!(decode_int6(&[0xff, 0x80]).is_err());
        assert_eq!(decode_int6(&[0x00, 0x80]).unwrap(), 128);
        assert_eq!(decode_int6(&[0xff]).unwrap(), -1);
        // Boolean 0x01 is not DER.
        let entries = vec![("k".to_string(), DerValue6::Bool(true))];
        let mut blob = encode_der_entitlements6(&entries);
        let pos = blob.iter().rposition(|b| *b == 0xff).unwrap();
        blob[pos] = 0x01;
        assert!(parse_der_entitlements6(&blob).is_err());
    }

    #[test]
    fn der_rejects_trailing_bytes() {
        let mut blob = encode_der_entitlements6(&sample_entries());
        blob.push(0x00);
        let len = blob.len() as u32;
        blob[4..8].copy_from_slice(&len.to_be_bytes());
        assert!(parse_der_entitlements6(&blob).is_err());
    }

    #[test]
    fn der_empty_entitlements_round_trip() {
        let blob = encode_der_entitlements6(&[]);
        let decoded = parse_der_entitlements6(&blob).unwrap();
        assert!(decoded.entries.is_empty());
    }
}
