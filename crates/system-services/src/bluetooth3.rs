//! CoreBluetooth round 2: `CBDescriptor`.
//!
//! Milestone 54. A descriptor is one attribute on a
//! characteristic: a UUID and the bytes a read returns. The
//! characteristic gains a descriptor list and a subscribed
//! centrals list in `bluetooth2.rs`; this module holds the
//! descriptor type itself.

/// One GATT descriptor: a UUID and its value bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CBDescriptor {
    pub uuid: String,
    pub value: Vec<u8>,
}

impl CBDescriptor {
    pub fn new(uuid: &str, value: Vec<u8>) -> Self {
        Self {
            uuid: uuid.to_string(),
            value,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_carries_uuid_and_value() {
        let d = CBDescriptor::new("2902", vec![0x01, 0x00]);
        assert_eq!(d.uuid, "2902");
        assert_eq!(d.value, vec![0x01, 0x00]);
    }
}
