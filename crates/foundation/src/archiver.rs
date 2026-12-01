//! NSKeyedArchiver / NSKeyedUnarchiver: an object graph to
//! bytes and back.
//!
//! Milestone 32. The format is a small length-prefixed binary
//! encoding with the magic `NSKA` and a version byte: tag, then
//! the value. Objects carry a class name and named fields, so
//! the decoded graph has the same shape as the encoded one.
//! There is no reference sharing: a value used twice encodes
//! twice. Cycles are rejected by construction, since values
//! are owned trees.

use std::fmt;

/// What can go wrong decoding an archive.
#[derive(Debug)]
pub enum ArchiveError {
    BadMagic,
    Truncated,
    InvalidTag(u8),
    TrailingBytes(usize),
    InvalidUtf8,
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "not a keyed archive"),
            Self::Truncated => write!(f, "archive ends mid-value"),
            Self::InvalidTag(t) => write!(f, "unknown archive tag {t}"),
            Self::TrailingBytes(n) => write!(f, "archive has {n} trailing bytes"),
            Self::InvalidUtf8 => write!(f, "archive string is not valid UTF-8"),
        }
    }
}

impl std::error::Error for ArchiveError {}

/// One value in an archived object graph.
#[derive(Debug, Clone, PartialEq)]
pub enum ArchivedValue {
    Null,
    Bool(bool),
    Int(i64),
    Double(f64),
    String(String),
    Data(Vec<u8>),
    Array(Vec<ArchivedValue>),
    Dict(Vec<(String, ArchivedValue)>),
    Object {
        class: String,
        fields: Vec<(String, ArchivedValue)>,
    },
}

impl ArchivedValue {
    /// Build an object value from a class name and fields.
    pub fn object(class: &str, fields: Vec<(String, ArchivedValue)>) -> Self {
        Self::Object {
            class: class.to_string(),
            fields,
        }
    }

    /// Look up a field of an object value by name.
    pub fn field(&self, name: &str) -> Option<&ArchivedValue> {
        match self {
            Self::Object { fields, .. } => fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v),
            _ => None,
        }
    }
}

const MAGIC: &[u8; 4] = b"NSKA";
const VERSION: u8 = 1;

/// NSKeyedArchiver: encode a value tree to bytes.
pub struct NSKeyedArchiver;

impl NSKeyedArchiver {
    pub fn archive(value: &ArchivedValue) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        encode(value, &mut out);
        out
    }
}

fn encode(value: &ArchivedValue, out: &mut Vec<u8>) {
    match value {
        ArchivedValue::Null => out.push(0),
        ArchivedValue::Bool(b) => {
            out.push(1);
            out.push(*b as u8);
        }
        ArchivedValue::Int(i) => {
            out.push(2);
            out.extend_from_slice(&i.to_le_bytes());
        }
        ArchivedValue::Double(d) => {
            out.push(3);
            out.extend_from_slice(&d.to_le_bytes());
        }
        ArchivedValue::String(s) => {
            out.push(4);
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        ArchivedValue::Data(bytes) => {
            out.push(5);
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(bytes);
        }
        ArchivedValue::Array(items) => {
            out.push(6);
            out.extend_from_slice(&(items.len() as u32).to_le_bytes());
            for item in items {
                encode(item, out);
            }
        }
        ArchivedValue::Dict(entries) => {
            out.push(7);
            out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for (key, value) in entries {
                out.extend_from_slice(&(key.len() as u32).to_le_bytes());
                out.extend_from_slice(key.as_bytes());
                encode(value, out);
            }
        }
        ArchivedValue::Object { class, fields } => {
            out.push(8);
            out.extend_from_slice(&(class.len() as u32).to_le_bytes());
            out.extend_from_slice(class.as_bytes());
            out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            for (name, value) in fields {
                out.extend_from_slice(&(name.len() as u32).to_le_bytes());
                out.extend_from_slice(name.as_bytes());
                encode(value, out);
            }
        }
    }
}

/// NSKeyedUnarchiver: decode bytes back to a value tree.
pub struct NSKeyedUnarchiver;

impl NSKeyedUnarchiver {
    pub fn unarchive(bytes: &[u8]) -> Result<ArchivedValue, ArchiveError> {
        if bytes.len() < 5 || &bytes[..4] != MAGIC || bytes[4] != VERSION {
            return Err(ArchiveError::BadMagic);
        }
        let mut reader = Reader { bytes, pos: 5 };
        let value = reader.decode()?;
        if reader.pos != bytes.len() {
            return Err(ArchiveError::TrailingBytes(bytes.len() - reader.pos));
        }
        Ok(value)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, count: usize) -> Result<&[u8], ArchiveError> {
        if self.pos + count > self.bytes.len() {
            return Err(ArchiveError::Truncated);
        }
        let slice = &self.bytes[self.pos..self.pos + count];
        self.pos += count;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ArchiveError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, ArchiveError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn string(&mut self) -> Result<String, ArchiveError> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| ArchiveError::InvalidUtf8)
    }

    fn decode(&mut self) -> Result<ArchivedValue, ArchiveError> {
        match self.u8()? {
            0 => Ok(ArchivedValue::Null),
            1 => Ok(ArchivedValue::Bool(self.u8()? != 0)),
            2 => Ok(ArchivedValue::Int(i64::from_le_bytes(
                self.take(8)?.try_into().unwrap(),
            ))),
            3 => Ok(ArchivedValue::Double(f64::from_le_bytes(
                self.take(8)?.try_into().unwrap(),
            ))),
            4 => Ok(ArchivedValue::String(self.string()?)),
            5 => {
                let len = self.u32()? as usize;
                Ok(ArchivedValue::Data(self.take(len)?.to_vec()))
            }
            6 => {
                let count = self.u32()? as usize;
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push(self.decode()?);
                }
                Ok(ArchivedValue::Array(items))
            }
            7 => {
                let count = self.u32()? as usize;
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    let key = self.string()?;
                    let value = self.decode()?;
                    entries.push((key, value));
                }
                Ok(ArchivedValue::Dict(entries))
            }
            8 => {
                let class = self.string()?;
                let count = self.u32()? as usize;
                let mut fields = Vec::with_capacity(count);
                for _ in 0..count {
                    let name = self.string()?;
                    let value = self.decode()?;
                    fields.push((name, value));
                }
                Ok(ArchivedValue::Object { class, fields })
            }
            other => Err(ArchiveError::InvalidTag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> ArchivedValue {
        ArchivedValue::object(
            "Person",
            vec![
                ("name".to_string(), ArchivedValue::String("Ada".to_string())),
                ("age".to_string(), ArchivedValue::Int(36)),
                (
                    "scores".to_string(),
                    ArchivedValue::Array(vec![
                        ArchivedValue::Int(21),
                        ArchivedValue::Double(4.5),
                        ArchivedValue::Bool(true),
                    ]),
                ),
                (
                    "address".to_string(),
                    ArchivedValue::object(
                        "Address",
                        vec![
                            ("city".to_string(), ArchivedValue::String("London".to_string())),
                            ("zip".to_string(), ArchivedValue::String("E1".to_string())),
                        ],
                    ),
                ),
                ("photo".to_string(), ArchivedValue::Data(vec![1, 2, 3])),
                ("note".to_string(), ArchivedValue::Null),
            ],
        )
    }

    #[test]
    fn an_object_graph_round_trips_exactly() {
        let value = graph();
        let bytes = NSKeyedArchiver::archive(&value);
        assert_eq!(&bytes[..4], b"NSKA");
        let back = NSKeyedUnarchiver::unarchive(&bytes).unwrap();
        assert_eq!(back, value);
        assert_eq!(back.field("name"), Some(&ArchivedValue::String("Ada".to_string())));
        assert_eq!(back.field("age"), Some(&ArchivedValue::Int(36)));
        let address = back.field("address").unwrap();
        assert_eq!(
            address.field("city"),
            Some(&ArchivedValue::String("London".to_string()))
        );
    }

    #[test]
    fn a_dict_round_trips_with_keys_in_order() {
        let value = ArchivedValue::Dict(vec![
            ("a".to_string(), ArchivedValue::Int(1)),
            ("b".to_string(), ArchivedValue::String("two".to_string())),
        ]);
        let bytes = NSKeyedArchiver::archive(&value);
        assert_eq!(NSKeyedUnarchiver::unarchive(&bytes).unwrap(), value);
    }

    #[test]
    fn bad_archives_are_typed_errors() {
        assert!(matches!(
            NSKeyedUnarchiver::unarchive(b""),
            Err(ArchiveError::BadMagic)
        ));
        assert!(matches!(
            NSKeyedUnarchiver::unarchive(b"XXXX\x01"),
            Err(ArchiveError::BadMagic)
        ));
        let mut bytes = NSKeyedArchiver::archive(&ArchivedValue::Int(42));
        bytes.truncate(bytes.len() - 3);
        assert!(matches!(
            NSKeyedUnarchiver::unarchive(&bytes),
            Err(ArchiveError::Truncated)
        ));
        let mut bytes = NSKeyedArchiver::archive(&ArchivedValue::Int(42));
        bytes.push(0);
        assert!(matches!(
            NSKeyedUnarchiver::unarchive(&bytes),
            Err(ArchiveError::TrailingBytes(1))
        ));
        let mut bytes = NSKeyedArchiver::archive(&ArchivedValue::Int(42));
        bytes[5] = 99;
        assert!(matches!(
            NSKeyedUnarchiver::unarchive(&bytes),
            Err(ArchiveError::InvalidTag(99))
        ));
    }
}
