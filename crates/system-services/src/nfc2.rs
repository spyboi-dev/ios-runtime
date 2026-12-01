//! CoreNFC tag types: ISO 7816, FeliCa, and MiFare tags.
//!
//! Milestone 45. These are the tag objects an
//! `NFCTagReaderSession` hands back once a tag is detected; the
//! session itself lives in `nfc.rs`. Each tag answers commands
//! from canned data: ISO 7816 returns a fixed payload plus the
//! success status words `90 00`, FeliCa reads and writes 16-byte
//! blocks, MiFare echoes a command with its status byte. There
//! is no real NFC radio here.

use crate::ServiceError;

/// An ISO 7816 smart card tag: an identifier, the selected
/// application id, and the bytes a command returns before the
/// status words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NFCISO7816Tag {
    pub identifier: Vec<u8>,
    pub initial_selected_aid: String,
    pub application_data: Vec<u8>,
}

impl NFCISO7816Tag {
    pub fn new(identifier: &[u8], initial_selected_aid: &str, application_data: Vec<u8>) -> Self {
        Self {
            identifier: identifier.to_vec(),
            initial_selected_aid: initial_selected_aid.to_string(),
            application_data,
        }
    }

    /// Send a command APDU. The APDU needs at least a 4-byte
    /// header (CLA, INS, P1, P2); the answer is the application
    /// data followed by the success status words `90 00`.
    pub fn send_command_apdu(&self, apdu: &[u8]) -> Result<Vec<u8>, ServiceError> {
        if apdu.len() < 4 {
            return Err(ServiceError::Invalid(format!(
                "APDU needs a 4-byte header, got {} bytes",
                apdu.len()
            )));
        }
        let mut answer = self.application_data.clone();
        answer.extend_from_slice(&[0x90, 0x00]);
        Ok(answer)
    }
}

/// A FeliCa tag: an 8-byte IDm, a system code, and 16-byte
/// blocks the host can read and write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NFCFeliCaTag {
    pub idm: [u8; 8],
    pub system_code: u16,
    blocks: Vec<[u8; 16]>,
}

impl NFCFeliCaTag {
    pub fn new(idm: [u8; 8], system_code: u16, block_count: usize) -> Self {
        Self {
            idm,
            system_code,
            blocks: vec![[0u8; 16]; block_count],
        }
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// Read blocks without encryption. Every block number must
    /// exist.
    pub fn read_without_encryption(&self, blocks: &[u8]) -> Result<Vec<[u8; 16]>, ServiceError> {
        let mut out = Vec::with_capacity(blocks.len());
        for &block in blocks {
            let data = self.blocks.get(block as usize).ok_or_else(|| {
                ServiceError::NotFound(format!("FeliCa block {block} does not exist"))
            })?;
            out.push(*data);
        }
        Ok(out)
    }

    /// Write blocks without encryption. Block numbers and data
    /// must line up, and every block must exist.
    pub fn write_without_encryption(
        &mut self,
        blocks: &[u8],
        data: &[[u8; 16]],
    ) -> Result<(), ServiceError> {
        if blocks.len() != data.len() {
            return Err(ServiceError::Invalid(format!(
                "{} blocks but {} data blocks",
                blocks.len(),
                data.len()
            )));
        }
        for (&block, bytes) in blocks.iter().zip(data.iter()) {
            let slot = self.blocks.get_mut(block as usize).ok_or_else(|| {
                ServiceError::NotFound(format!("FeliCa block {block} does not exist"))
            })?;
            *slot = *bytes;
        }
        Ok(())
    }
}

/// The MiFare family a tag belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MifareFamily {
    Ultralight,
    Classic,
    Plus,
    Desfire,
}

/// A MiFare tag: an identifier, its family, and a historical
/// byte string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NFCMiFareTag {
    pub identifier: Vec<u8>,
    pub family: MifareFamily,
    pub historical_bytes: Vec<u8>,
}

impl NFCMiFareTag {
    pub fn new(identifier: &[u8], family: MifareFamily, historical_bytes: Vec<u8>) -> Self {
        Self {
            identifier: identifier.to_vec(),
            family,
            historical_bytes,
        }
    }

    /// Send a raw MiFare command. The answer is the command
    /// echoed back with a `0x00` status byte; an empty command
    /// is invalid.
    pub fn send_mifare_command(&self, command: &[u8]) -> Result<Vec<u8>, ServiceError> {
        if command.is_empty() {
            return Err(ServiceError::Invalid(
                "MiFare command must not be empty".to_string(),
            ));
        }
        let mut answer = command.to_vec();
        answer.push(0x00);
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso7816_apdu_returns_data_and_status() {
        let tag = NFCISO7816Tag::new(&[0x04, 0xA2], "A0000002471001", vec![0x01, 0x02]);
        assert_eq!(tag.initial_selected_aid, "A0000002471001");
        assert_eq!(
            tag.send_command_apdu(&[0x00, 0xA4, 0x04, 0x00]).unwrap(),
            vec![0x01, 0x02, 0x90, 0x00]
        );
        assert!(matches!(
            tag.send_command_apdu(&[0x00, 0xA4]),
            Err(ServiceError::Invalid(_))
        ));
    }

    #[test]
    fn felica_blocks_round_trip() {
        let mut tag = NFCFeliCaTag::new([1, 2, 3, 4, 5, 6, 7, 8], 0xFE00, 4);
        assert_eq!(tag.block_count(), 4);
        let block = [0x21u8; 16];
        tag.write_without_encryption(&[2], &[block]).unwrap();
        assert_eq!(
            tag.read_without_encryption(&[2]).unwrap(),
            vec![block]
        );
        assert!(matches!(
            tag.read_without_encryption(&[9]),
            Err(ServiceError::NotFound(_))
        ));
        assert!(matches!(
            tag.write_without_encryption(&[0, 1], &[block]),
            Err(ServiceError::Invalid(_))
        ));
    }

    #[test]
    fn mifare_command_echoes_with_status() {
        let tag = NFCMiFareTag::new(&[0x04, 0x11], MifareFamily::Ultralight, vec![0x00]);
        assert_eq!(
            tag.send_mifare_command(&[0x30, 0x04]).unwrap(),
            vec![0x30, 0x04, 0x00]
        );
        assert!(matches!(
            tag.send_mifare_command(&[]),
            Err(ServiceError::Invalid(_))
        ));
    }
}
