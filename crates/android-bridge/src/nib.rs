//! NIBArchive parsing: the compiled `.nib` format ibtool
//! emits (magic `NIBArchive`, interned string table, value
//! table, object table), plus the storyboard scene-graph
//! subset this runtime loads.
//!
//! Format subset (documented in docs/ARCHITECTURE.md):
//! header of magic + minor/major + table counts/offsets;
//! LEB128 varints; value types int8/16/32/64, bool, f32,
//! f64, data, nil, object reference. Class names intern in
//! the same string table as keys. NSString objects carry
//! `NS.string` data, NSArray objects repeat `NS.object`
//! references, UIColor carries `NSRGB` (4 f32), UIFont
//! carries `UIFontName`/`UIFontSize`. Connections are
//! `IBConnectionRecord` objects wrapping
//! `IBOutletConnection`/`IBActionConnection`. Top-level
//! objects are those no other object references (connection
//! records and proxies excluded).

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub enum NibValue {
    Int(i64),
    Bool(bool),
    Double(f64),
    Data(Vec<u8>),
    Nil,
    Ref(usize),
}

#[derive(Debug, Clone)]
pub struct NibObject {
    pub class: String,
    pub values: Vec<(String, NibValue)>,
}

impl NibObject {
    pub fn get(&self, key: &str) -> Option<&NibValue> {
        self.values.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

#[derive(Debug, Clone)]
pub enum Connection {
    Outlet {
        label: String,
        source: usize,
        destination: usize,
    },
    Action {
        label: String,
        source: usize,
        destination: usize,
        event_mask: u64,
    },
}

#[derive(Debug, Clone)]
pub struct NibGraph {
    pub objects: Vec<NibObject>,
    /// Index of the IBFilesOwner proxy object, when present.
    pub owner: Option<usize>,
    pub connections: Vec<Connection>,
    /// Top-level object indices in table order.
    pub roots: Vec<usize>,
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *bytes
            .get(*pos)
            .ok_or_else(|| "nib archive truncated in varint".to_string())?;
        *pos += 1;
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err("nib archive varint too long".to_string());
        }
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| "nib archive truncated in header".to_string())?;
    Ok(u32::from_le_bytes(slice.try_into().unwrap()))
}

/// Parse a compiled nib (NIBArchive) into an object graph.
pub fn parse_nib_archive(bytes: &[u8]) -> Result<NibGraph, String> {
    if !bytes.starts_with(b"NIBArchive") {
        return Err("not a NIBArchive nib".to_string());
    }
    let _minor = read_u32(bytes, 10)?;
    let _major = read_u32(bytes, 14)?;
    let object_count = read_u32(bytes, 18)? as usize;
    let object_offset = read_u32(bytes, 22)? as usize;
    let key_count = read_u32(bytes, 26)? as usize;
    let key_offset = read_u32(bytes, 30)? as usize;
    let value_count = read_u32(bytes, 34)? as usize;
    let value_offset = read_u32(bytes, 38)? as usize;

    // String table (keys and class names).
    let mut keys: Vec<String> = Vec::with_capacity(key_count);
    let mut pos = key_offset;
    for _ in 0..key_count {
        let len = read_varint(bytes, &mut pos)? as usize;
        let end = pos
            .checked_add(len)
            .ok_or_else(|| "nib key length overflow".to_string())?;
        let raw = bytes
            .get(pos..end)
            .ok_or_else(|| "nib archive truncated in key table".to_string())?;
        keys.push(String::from_utf8_lossy(raw).into_owned());
        pos = end;
    }
    let key_at = |index: u64| -> Result<String, String> {
        keys.get(index as usize)
            .cloned()
            .ok_or_else(|| format!("nib key index {index} out of range"))
    };

    // Value table.
    let mut values: Vec<(String, NibValue)> = Vec::with_capacity(value_count);
    let mut pos = value_offset;
    for _ in 0..value_count {
        let key = key_at(read_varint(bytes, &mut pos)?)?;
        let ty = *bytes
            .get(pos)
            .ok_or_else(|| "nib archive truncated in value table".to_string())?;
        pos += 1;
        let value = match ty {
            0 => {
                let v = *bytes.get(pos).ok_or("nib int8 truncated")? as i8;
                pos += 1;
                NibValue::Int(v as i64)
            }
            1 => {
                let s = bytes.get(pos..pos + 2).ok_or("nib int16 truncated")?;
                pos += 2;
                NibValue::Int(i16::from_le_bytes(s.try_into().unwrap()) as i64)
            }
            2 => {
                let s = bytes.get(pos..pos + 4).ok_or("nib int32 truncated")?;
                pos += 4;
                NibValue::Int(i32::from_le_bytes(s.try_into().unwrap()) as i64)
            }
            3 => {
                let s = bytes.get(pos..pos + 8).ok_or("nib int64 truncated")?;
                pos += 8;
                NibValue::Int(i64::from_le_bytes(s.try_into().unwrap()))
            }
            4 => NibValue::Bool(true),
            5 => NibValue::Bool(false),
            6 => {
                let s = bytes.get(pos..pos + 4).ok_or("nib float truncated")?;
                pos += 4;
                NibValue::Double(f32::from_le_bytes(s.try_into().unwrap()) as f64)
            }
            7 => {
                let s = bytes.get(pos..pos + 8).ok_or("nib double truncated")?;
                pos += 8;
                NibValue::Double(f64::from_le_bytes(s.try_into().unwrap()))
            }
            8 => {
                let len = read_varint(bytes, &mut pos)? as usize;
                let end = pos.checked_add(len).ok_or("nib data overflow")?;
                let raw = bytes.get(pos..end).ok_or("nib data truncated")?;
                pos = end;
                NibValue::Data(raw.to_vec())
            }
            9 => NibValue::Nil,
            10 => NibValue::Ref(read_varint(bytes, &mut pos)? as usize),
            other => return Err(format!("nib value type {other} unsupported")),
        };
        values.push((key, value));
    }

    // Object table.
    let mut objects: Vec<NibObject> = Vec::with_capacity(object_count);
    let mut pos = object_offset;
    for _ in 0..object_count {
        let class = key_at(read_varint(bytes, &mut pos)?)?;
        let first = read_varint(bytes, &mut pos)? as usize;
        let count = read_varint(bytes, &mut pos)? as usize;
        let end = first
            .checked_add(count)
            .ok_or_else(|| "nib object value range overflow".to_string())?;
        let slice = values
            .get(first..end)
            .ok_or_else(|| "nib object value range out of bounds".to_string())?;
        objects.push(NibObject {
            class,
            values: slice.to_vec(),
        });
    }

    // Owner proxy, connections, referenced set, roots.
    let mut owner = None;
    let mut connections = Vec::new();
    let mut referenced: HashSet<usize> = HashSet::new();
    for (index, object) in objects.iter().enumerate() {
        for (_, value) in &object.values {
            if let NibValue::Ref(target) = value {
                referenced.insert(*target);
            }
        }
        if object.class == "IBProxyObject" {
            if let Some(NibValue::Ref(id_ref)) = object.get("IBProxiedObjectIdentifier") {
                if string_value(&objects, *id_ref).as_deref() == Some("IBFilesOwner") {
                    owner = Some(index);
                }
            }
        }
        if object.class == "IBConnectionRecord" {
            if let Some(NibValue::Ref(conn_index)) = object.get("connection") {
                if let Some(conn) = objects.get(*conn_index) {
                    let label = match conn.get("label") {
                        Some(NibValue::Ref(r)) => string_value(&objects, *r).unwrap_or_default(),
                        _ => String::new(),
                    };
                    let source = match conn.get("source") {
                        Some(NibValue::Ref(r)) => Some(*r),
                        _ => None,
                    };
                    let destination = match conn.get("destination") {
                        Some(NibValue::Ref(r)) => Some(*r),
                        _ => None,
                    };
                    if let (Some(source), Some(destination)) = (source, destination) {
                        match conn.class.as_str() {
                            "IBOutletConnection" => connections.push(Connection::Outlet {
                                label,
                                source,
                                destination,
                            }),
                            "IBActionConnection" => {
                                let event_mask = match conn.get("eventMask") {
                                    Some(NibValue::Int(v)) => *v as u64,
                                    _ => 64,
                                };
                                connections.push(Connection::Action {
                                    label,
                                    source,
                                    destination,
                                    event_mask,
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    let mut roots = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        if referenced.contains(&index) {
            continue;
        }
        match object.class.as_str() {
            "IBConnectionRecord" | "IBProxyObject" | "IBOutletConnection"
            | "IBActionConnection" => continue,
            _ => roots.push(index),
        }
    }

    Ok(NibGraph {
        objects,
        owner,
        connections,
        roots,
    })
}

/// The UTF-8 string an NSString object carries, when the
/// referenced object is one.
pub fn string_value(objects: &[NibObject], index: usize) -> Option<String> {
    let object = objects.get(index)?;
    if object.class != "NSString" && object.class != "NSMutableString" {
        return None;
    }
    match object.get("NS.string") {
        Some(NibValue::Data(bytes)) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }
}

/// Parse a rect string "{{x, y}, {w, h}}" (also accepts the
/// "{x, y}, {w, h}" shape).
pub fn parse_rect(text: &str) -> Option<(f64, f64, f64, f64)> {
    let numbers: Vec<f64> = text
        .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .filter(|part| !part.is_empty() && *part != "-" && *part != ".")
        .filter_map(|part| part.parse::<f64>().ok())
        .collect();
    if numbers.len() == 4 {
        Some((numbers[0], numbers[1], numbers[2], numbers[3]))
    } else {
        None
    }
}

/// One storyboard scene.
#[derive(Debug, Clone)]
pub struct Scene {
    pub class: String,
    pub nib: Option<String>,
    /// Root scene id for container scenes (navigation).
    pub root_scene: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Segue {
    pub from: String,
    pub identifier: String,
    pub destination: String,
    pub kind: String,
}

#[derive(Debug, Clone)]
pub struct Storyboard {
    pub initial_scene: String,
    pub scenes: HashMap<String, Scene>,
    pub segues: Vec<Segue>,
}

impl Storyboard {
    pub fn segue(&self, from: &str, identifier: &str) -> Option<&Segue> {
        self.segues
            .iter()
            .find(|s| s.from == from && s.identifier == identifier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(out: &mut Vec<u8>, mut value: u64) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }

    /// Minimal NIBArchive writer mirroring the documented
    /// subset, used to prove the parser round-trips.
    fn build_archive(objects: &[(&str, Vec<(&str, NibValue)>)]) -> Vec<u8> {
        let mut keys: Vec<String> = Vec::new();
        let mut key_index = |keys: &mut Vec<String>, key: &str| -> u64 {
            if let Some(i) = keys.iter().position(|k| k == key) {
                i as u64
            } else {
                keys.push(key.to_string());
                (keys.len() - 1) as u64
            }
        };
        let mut flat_values: Vec<(String, NibValue)> = Vec::new();
        let mut object_rows: Vec<(u64, u64, u64)> = Vec::new();
        for (class, values) in objects {
            let class_index = key_index(&mut keys, class);
            let first = flat_values.len() as u64;
            for (key, value) in values {
                key_index(&mut keys, key);
                flat_values.push((key.to_string(), value.clone()));
            }
            object_rows.push((class_index, first, values.len() as u64));
        }
        let mut key_table = Vec::new();
        for key in &keys {
            varint(&mut key_table, key.len() as u64);
            key_table.extend_from_slice(key.as_bytes());
        }
        let mut value_table = Vec::new();
        for (key, value) in &flat_values {
            let index = keys.iter().position(|k| k == key).unwrap() as u64;
            varint(&mut value_table, index);
            match value {
                NibValue::Int(v) => {
                    value_table.push(3);
                    value_table.extend_from_slice(&v.to_le_bytes());
                }
                NibValue::Bool(true) => value_table.push(4),
                NibValue::Bool(false) => value_table.push(5),
                NibValue::Double(v) => {
                    value_table.push(7);
                    value_table.extend_from_slice(&v.to_le_bytes());
                }
                NibValue::Data(bytes) => {
                    value_table.push(8);
                    varint(&mut value_table, bytes.len() as u64);
                    value_table.extend_from_slice(bytes);
                }
                NibValue::Nil => value_table.push(9),
                NibValue::Ref(r) => {
                    value_table.push(10);
                    varint(&mut value_table, *r as u64);
                }
            }
        }
        let mut object_table = Vec::new();
        for (class_index, first, count) in &object_rows {
            varint(&mut object_table, *class_index);
            varint(&mut object_table, *first);
            varint(&mut object_table, *count);
        }
        let header_len = 42usize;
        let key_offset = header_len;
        let value_offset = key_offset + key_table.len();
        let object_offset = value_offset + value_table.len();
        let mut out = Vec::new();
        out.extend_from_slice(b"NIBArchive");
        for field in [
            1u32,
            0,
            objects.len() as u32,
            object_offset as u32,
            keys.len() as u32,
            key_offset as u32,
            flat_values.len() as u32,
            value_offset as u32,
        ] {
            out.extend_from_slice(&field.to_le_bytes());
        }
        out.extend_from_slice(&key_table);
        out.extend_from_slice(&value_table);
        out.extend_from_slice(&object_table);
        out
    }

    #[test]
    fn parses_graph_connections_and_roots() {
        let bytes = build_archive(&[
            // 0: owner proxy
            (
                "IBProxyObject",
                vec![("IBProxiedObjectIdentifier", NibValue::Ref(1))],
            ),
            // 1: identifier string
            (
                "NSString",
                vec![("NS.string", NibValue::Data(b"IBFilesOwner".to_vec()))],
            ),
            // 2: root view
            (
                "UIView",
                vec![
                    ("frame", NibValue::Ref(3)),
                    ("subviews", NibValue::Ref(4)),
                ],
            ),
            // 3: frame string
            (
                "NSString",
                vec![(
                    "NS.string",
                    NibValue::Data(b"{{0, 0}, {390, 844}}".to_vec()),
                )],
            ),
            // 4: subviews array
            ("NSArray", vec![("NS.object", NibValue::Ref(5))]),
            // 5: label
            ("UILabel", vec![("text", NibValue::Ref(6))]),
            // 6: label text
            (
                "NSString",
                vec![("NS.string", NibValue::Data(b"Hello".to_vec()))],
            ),
            // 7: outlet connection
            (
                "IBOutletConnection",
                vec![
                    ("label", NibValue::Ref(8)),
                    ("source", NibValue::Ref(0)),
                    ("destination", NibValue::Ref(5)),
                ],
            ),
            // 8: outlet label
            (
                "NSString",
                vec![("NS.string", NibValue::Data(b"label".to_vec()))],
            ),
            // 9: connection record
            ("IBConnectionRecord", vec![("connection", NibValue::Ref(7))]),
        ]);
        let graph = parse_nib_archive(&bytes).expect("parse");
        assert_eq!(graph.owner, Some(0));
        assert_eq!(graph.roots, vec![2]);
        assert_eq!(graph.connections.len(), 1);
        match &graph.connections[0] {
            Connection::Outlet {
                label,
                source,
                destination,
            } => {
                assert_eq!(label, "label");
                assert_eq!(*source, 0);
                assert_eq!(*destination, 5);
            }
            other => panic!("expected outlet, got {other:?}"),
        }
        assert_eq!(string_value(&graph.objects, 6).as_deref(), Some("Hello"));
        assert_eq!(
            parse_rect("{{0, 0}, {390, 844}}"),
            Some((0.0, 0.0, 390.0, 844.0))
        );
    }

    #[test]
    fn rejects_non_nib_bytes() {
        assert!(parse_nib_archive(b"bplist00junk").is_err());
        assert!(parse_nib_archive(b"NIBArchive").is_err());
    }
}
