//! Encrypted binaries: detect and refuse them.
//!
//! App Store binaries carry LC_ENCRYPTION_INFO_64 with a nonzero
//! `cryptid`; their __TEXT is encrypted on disk and only the
//! kernel (FairPlay) decrypts it at load time. This runtime has
//! no FairPlay key and never decrypts anything, so the check is a
//! gate: an encrypted image is a typed error before any code
//! from it is mapped or run. Unencrypted test binaries pass
//! through untouched.

use crate::DarwinError;
use macho_parser::MachOImage;

/// Refuse an encrypted image. Returns Ok for an unencrypted
/// image and for an image with no encryption command at all.
pub fn check_not_encrypted(image: &MachOImage) -> Result<(), DarwinError> {
    match image.encryption_info {
        Some(info) if info.is_encrypted() => Err(DarwinError::EncryptedBinary {
            cryptoff: info.cryptoff,
            cryptsize: info.cryptsize,
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_parser::EncryptionInfo64;

    fn image_with(info: Option<EncryptionInfo64>) -> MachOImage {
        MachOImage {
            architecture: macho_parser::Architecture::Arm64,
            file_type: macho_parser::FileType::Execute,
            flags: 0,
            segments: Vec::new(),
            dependencies: Vec::new(),
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: None,
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: info,
            load_command_kinds: Vec::new(),
        }
    }

    #[test]
    fn unencrypted_image_passes_the_gate() {
        let image = image_with(Some(EncryptionInfo64 {
            cryptoff: 0x1000,
            cryptsize: 0x2000,
            cryptid: 0,
        }));
        assert!(check_not_encrypted(&image).is_ok());
    }

    #[test]
    fn image_without_encryption_command_passes_the_gate() {
        let image = image_with(None);
        assert!(check_not_encrypted(&image).is_ok());
    }

    #[test]
    fn encrypted_image_is_refused_with_its_range() {
        let image = image_with(Some(EncryptionInfo64 {
            cryptoff: 0x1000,
            cryptsize: 0x2000,
            cryptid: 1,
        }));
        assert_eq!(
            check_not_encrypted(&image),
            Err(DarwinError::EncryptedBinary {
                cryptoff: 0x1000,
                cryptsize: 0x2000,
            })
        );
    }
}
