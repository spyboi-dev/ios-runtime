//! Static IPA audit: what an app references, extracted from the
//! Mach-O files without executing anything.
//!
//! For each image (main executable plus embedded frameworks)
//! the audit lists undefined imports grouped by library, the
//! Objective-C classes the image imports and defines, and every
//! selector in its `__objc_selrefs`. Coverage classification
//! (which of these the runtime implements) lives in the
//! android-bridge audit module; this module only extracts.

use std::collections::BTreeSet;

use macho_parser::MachOImage;

use crate::ParsedIpa;

/// One undefined external symbol and the library it binds from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndefinedSymbol {
    pub name: String,
    pub library: String,
    /// Weak import (`N_WEAK_REF`): dyld binds it to 0 when the
    /// library lacks it.
    pub weak: bool,
}

/// A class defined in the image (`__objc_classlist`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinedClass {
    pub name: String,
    /// Superclass name when the superclass pointer targets
    /// another class defined in this image. Imported
    /// superclasses are bind slots in the file, so they are not
    /// named here; the import list carries them.
    pub superclass: Option<String>,
    pub instance_methods: Vec<String>,
    pub class_methods: Vec<String>,
}

/// Everything one Mach-O image references.
#[derive(Debug, Clone, Default)]
pub struct ImageAudit {
    /// Executable name, or the framework bundle name.
    pub image_name: String,
    pub dependencies: Vec<String>,
    pub undefined: Vec<UndefinedSymbol>,
    /// Imported classes from `_OBJC_CLASS_$_*` /
    /// `_OBJC_METACLASS_$_*` symbols, deduplicated and sorted.
    pub imported_classes: Vec<String>,
    pub defined_classes: Vec<DefinedClass>,
    /// Selector strings from `__objc_selrefs`, deduplicated
    /// and sorted.
    pub selectors: Vec<String>,
    /// Entries in `__objc_classrefs`.
    pub classref_count: usize,
    /// Entries in `__objc_catlist`.
    pub category_count: usize,
    /// True when the image uses chained fixups (pointer fields
    /// are encoded; the audit decodes rebase targets).
    pub chained_fixups: bool,
}

/// Audit of a whole IPA: one entry per image.
#[derive(Debug, Clone)]
pub struct IpaAudit {
    pub bundle_id: String,
    pub bundle_name: String,
    pub version: String,
    pub images: Vec<ImageAudit>,
}

/// Audit every image in a parsed IPA.
pub fn audit_ipa(parsed: &ParsedIpa) -> IpaAudit {
    let mut images = vec![audit_image(
        &parsed.executable_name,
        &parsed.executable_parsed,
        &parsed.executable,
    )];
    for framework in &parsed.frameworks {
        if let Some(bytes) = parsed.framework_files.get(&framework.path) {
            if let Ok(image) = macho_parser::parse(bytes) {
                images.push(audit_image(&framework.name, &image, bytes));
            }
        }
    }
    IpaAudit {
        bundle_id: parsed.bundle_id.clone(),
        bundle_name: parsed.bundle_name.clone(),
        version: parsed.version.clone(),
        images,
    }
}

/// Audit one Mach-O image from its file bytes.
pub fn audit_image(name: &str, image: &MachOImage, bytes: &[u8]) -> ImageAudit {
    let undefined = undefined_symbols(image, bytes);
    let mut imported: BTreeSet<String> = BTreeSet::new();
    for symbol in &undefined {
        if let Some(class) = symbol
            .name
            .strip_prefix("_OBJC_CLASS_$_")
            .or_else(|| symbol.name.strip_prefix("_OBJC_METACLASS_$_"))
        {
            imported.insert(class.to_string());
        }
    }
    let reader = FileReader {
        image,
        bytes,
        chained: image.chained_fixups.is_some(),
    };
    ImageAudit {
        image_name: name.to_string(),
        dependencies: image.dependencies.iter().map(|d| d.name.clone()).collect(),
        undefined,
        imported_classes: imported.into_iter().collect(),
        defined_classes: reader.defined_classes(),
        selectors: reader.selectors(),
        classref_count: reader.section_entries("__objc_classrefs"),
        category_count: reader.section_entries("__objc_catlist"),
        chained_fixups: image.chained_fixups.is_some(),
    }
}

/// Undefined external symbols (`N_UNDF | N_EXT`) with the
/// library each binds from, via the symbol's library ordinal.
pub fn undefined_symbols(image: &MachOImage, bytes: &[u8]) -> Vec<UndefinedSymbol> {
    let Some(symtab) = &image.symtab else {
        return Vec::new();
    };
    let libs: Vec<&str> = image.dependencies.iter().map(|d| d.name.as_str()).collect();
    let mut out = Vec::new();
    for i in 0..symtab.symbol_count as usize {
        let off = symtab.symbol_offset as usize + i * 16;
        if off + 16 > bytes.len() {
            break;
        }
        let n_strx = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        let n_type = bytes[off + 4];
        let n_desc = u16::from_le_bytes(bytes[off + 6..off + 8].try_into().unwrap());
        if n_type & 0x0e != 0 || n_type & 0x01 == 0 {
            continue;
        }
        let str_off = symtab.string_offset as usize + n_strx as usize;
        if str_off >= bytes.len() {
            continue;
        }
        let end = bytes[str_off..]
            .iter()
            .position(|&b| b == 0)
            .map(|p| str_off + p)
            .unwrap_or(bytes.len());
        let name = String::from_utf8_lossy(&bytes[str_off..end]).into_owned();
        let lib_ord = (n_desc >> 8) as usize;
        let library = if lib_ord >= 1 && lib_ord <= libs.len() {
            libs[lib_ord - 1].to_string()
        } else {
            format!("ordinal {lib_ord}")
        };
        out.push(UndefinedSymbol {
            name,
            library,
            weak: n_desc & 0x0040 != 0,
        });
    }
    out
}

/// Reads pointer fields and strings out of the file image,
/// decoding chained-fixup rebases when the image uses them.
struct FileReader<'a> {
    image: &'a MachOImage,
    bytes: &'a [u8],
    chained: bool,
}

impl FileReader<'_> {
    fn vmaddr_to_offset(&self, vmaddr: u64) -> Option<usize> {
        for segment in &self.image.segments {
            if vmaddr >= segment.vmaddr && vmaddr < segment.vmaddr + segment.filesize {
                return Some((segment.fileoff + (vmaddr - segment.vmaddr)) as usize);
            }
        }
        None
    }

    fn read_u64_at_offset(&self, offset: usize) -> Option<u64> {
        let slice = self.bytes.get(offset..offset + 8)?;
        Some(u64::from_le_bytes(slice.try_into().ok()?))
    }

    fn read_u64(&self, vmaddr: u64) -> Option<u64> {
        self.read_u64_at_offset(self.vmaddr_to_offset(vmaddr)?)
    }

    /// A pointer field's target vmaddr. Chained-fixup binds
    /// (bit 62) point at imports and have no in-file target.
    fn read_pointer(&self, vmaddr: u64) -> Option<u64> {
        let raw = self.read_u64(vmaddr)?;
        if self.chained {
            if raw >> 62 & 1 == 1 {
                return None;
            }
            Some(raw & ((1u64 << 43) - 1))
        } else if raw == 0 {
            None
        } else {
            Some(raw)
        }
    }

    fn read_cstr(&self, vmaddr: u64) -> Option<String> {
        let offset = self.vmaddr_to_offset(vmaddr)?;
        let slice = self.bytes.get(offset..)?;
        let end = slice.iter().position(|&b| b == 0)?;
        Some(String::from_utf8_lossy(&slice[..end]).into_owned())
    }

    fn section_entries(&self, name: &str) -> usize {
        self.image
            .segments
            .iter()
            .flat_map(|s| &s.sections)
            .filter(|s| s.name == name)
            .map(|s| (s.size / 8) as usize)
            .sum()
    }

    fn selectors(&self) -> Vec<String> {
        let mut out: BTreeSet<String> = BTreeSet::new();
        for segment in &self.image.segments {
            for section in &segment.sections {
                if section.name != "__objc_selrefs" {
                    continue;
                }
                for i in 0..section.size / 8 {
                    if let Some(sel) = self
                        .read_pointer(section.addr + i * 8)
                        .and_then(|addr| self.read_cstr(addr))
                    {
                        out.insert(sel);
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    fn class_name_at(&self, class_addr: u64) -> Option<String> {
        let data = self.read_pointer(class_addr + 32)?;
        let ro = data & !7;
        let name_addr = self.read_pointer(ro + 24)?;
        self.read_cstr(name_addr)
    }

    fn method_names(&self, class_addr: u64) -> Vec<String> {
        let mut out = Vec::new();
        let Some(data) = self.read_pointer(class_addr + 32) else {
            return out;
        };
        let ro = data & !7;
        let Some(methods) = self.read_pointer(ro + 32) else {
            return out;
        };
        let Some(header) = self.read_u64(methods) else {
            return out;
        };
        let entsize_and_flags = (header & 0xffff_ffff) as u32;
        let count = (header >> 32) as u32;
        let relative = entsize_and_flags & 3 == 1;
        for i in 0..count as u64 {
            let entry = methods + 8 + i * 24;
            let name = if relative {
                let Some(name_off) = self.read_u64(entry) else {
                    continue;
                };
                let selref = (entry as i64 + name_off as u32 as i32 as i64) as u64;
                self.read_pointer(selref)
                    .and_then(|addr| self.read_cstr(addr))
            } else {
                self.read_pointer(entry)
                    .and_then(|addr| self.read_cstr(addr))
            };
            if let Some(name) = name {
                out.push(name);
            }
        }
        out
    }

    fn defined_classes(&self) -> Vec<DefinedClass> {
        let mut class_addrs: Vec<u64> = Vec::new();
        for segment in &self.image.segments {
            for section in &segment.sections {
                if section.name != "__objc_classlist" {
                    continue;
                }
                for i in 0..section.size / 8 {
                    if let Some(addr) = self.read_pointer(section.addr + i * 8) {
                        class_addrs.push(addr);
                    }
                }
            }
        }
        let names: Vec<Option<String>> =
            class_addrs.iter().map(|&a| self.class_name_at(a)).collect();
        let mut out = Vec::new();
        for (i, &class_addr) in class_addrs.iter().enumerate() {
            let Some(name) = names[i].clone() else {
                continue;
            };
            let superclass = self
                .read_pointer(class_addr + 8)
                .and_then(|addr| {
                    class_addrs
                        .iter()
                        .position(|&a| a == addr)
                        .and_then(|j| names[j].clone())
                });
            let instance_methods = self.method_names(class_addr);
            let class_methods = self
                .read_pointer(class_addr)
                .map(|meta| self.method_names(meta))
                .unwrap_or_default();
            out.push(DefinedClass {
                name,
                superclass,
                instance_methods,
                class_methods,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_IPA: &[u8] = include_bytes!("../../../tests/fixtures/audit-app.ipa");

    #[test]
    fn audit_extracts_test_app_references() {
        let parsed = crate::parse_ipa(TEST_IPA).expect("test ipa parses");
        let audit = audit_ipa(&parsed);
        assert_eq!(audit.bundle_id, "com.spyboy.auditapp");
        // Main executable plus the embedded TestKit framework.
        assert_eq!(audit.images.len(), 2);
        let main = &audit.images[0];
        assert!(
            main.imported_classes.iter().any(|c| c == "UILabel"),
            "imported: {:?}",
            main.imported_classes
        );
        assert!(
            main.selectors.iter().any(|s| s == "setText:"),
            "selectors: {:?}",
            main.selectors
        );
        assert!(main.classref_count > 0, "classrefs are counted");
        assert!(
            main.undefined
                .iter()
                .any(|s| s.name == "_testkit_answer"),
            "undefined: {:?}",
            main.undefined
        );
        assert!(
            main.defined_classes.iter().any(|c| c.name == "AuditThing"),
            "defined: {:?}",
            main.defined_classes
        );
        let testkit = &audit.images[1];
        assert_eq!(testkit.image_name, "TestKit.framework");
        assert!(
            testkit
                .defined_classes
                .iter()
                .any(|c| c.name == "TestKitGreeter"),
            "testkit defined: {:?}",
            testkit.defined_classes
        );
    }

    #[test]
    fn undefined_symbols_carry_libraries() {
        let parsed = crate::parse_ipa(TEST_IPA).expect("test ipa parses");
        let undef = undefined_symbols(&parsed.executable_parsed, &parsed.executable);
        let answer = undef
            .iter()
            .find(|s| s.name == "_testkit_answer")
            .expect("testkit import present");
        assert!(
            answer.library.contains("TestKit"),
            "library: {}",
            answer.library
        );
    }
}
