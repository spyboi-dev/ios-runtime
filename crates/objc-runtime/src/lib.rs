//! Objective-C runtime: metadata parsing, class and selector
//! registration, method lookup, and message dispatch.
//!
//! Milestone 4: the metadata parser reads real `__objc_classlist`,
//! `__objc_selrefs`, and `__objc_msgrefs` sections from a Mach-O
//! image. Class structs, `class_ro_t`, and method lists follow the
//! objc4 layout: class is isa/superclass/cache/bits, `bits & !7`
//! points at the `class_ro_t`, whose name is at offset 24 and whose
//! method list pointer is at offset 32; a method list is
//! `entsizeAndFlags`/`count` followed by 24-byte methods
//! (name, types, imp). Dispatch runs the method implementation
//! through the native ARM64 trampoline. No UIKit, no Foundation:
//! this is the dispatch core only. All reads are bounds-checked
//! against the file; pointers from the file are preferred vmaddrs
//! and gain the loader slide when they become runtime addresses.

pub mod associated;
pub mod autorelease;
pub mod blocks;
pub mod bridge;
pub mod bridging;
pub mod direct;
pub mod distributed;
pub mod exceptions;
pub mod forwarding;
pub mod introspection;
pub mod memory;
pub mod proxy;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod weak;

use macho_parser::{MachOImage, Section};
use native_executor::{enter_guest, ExecutorError, GuestState};
use std::collections::HashMap;
use std::fmt;

#[derive(Debug)]
pub enum ObjCError {
    Truncated { field: &'static str, offset: usize },
    InvalidClass { addr: u64 },
    InvalidMethodList { addr: u64 },
    UnknownClass(String),
    UnknownSelector(String),
    UnknownProtocol(String),
    UnknownObject(u64),
    NoMethod { class: String, selector: String },
    UnresolvedImp(u64),
    UnsupportedHost,
    Executor(ExecutorError),
}

impl fmt::Display for ObjCError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { field, offset } => {
                write!(f, "{field} is truncated at offset {offset}")
            }
            Self::InvalidClass { addr } => write!(f, "invalid class at 0x{addr:x}"),
            Self::InvalidMethodList { addr } => {
                write!(f, "invalid method list at 0x{addr:x}")
            }
            Self::UnknownClass(n) => write!(f, "unknown class {n}"),
            Self::UnknownSelector(n) => write!(f, "unknown selector {n}"),
            Self::UnknownProtocol(n) => write!(f, "unknown protocol {n}"),
            Self::UnknownObject(a) => write!(f, "unknown object at 0x{a:x}"),
            Self::NoMethod { class, selector } => {
                write!(f, "class {class} has no method {selector}")
            }
            Self::UnresolvedImp(a) => write!(f, "method imp 0x{a:x} has no host address"),
            Self::UnsupportedHost => {
                write!(f, "message dispatch needs an ARM64 host")
            }
            Self::Executor(e) => write!(f, "guest execution failed: {e}"),
        }
    }
}

impl std::error::Error for ObjCError {}

impl From<ExecutorError> for ObjCError {
    fn from(e: ExecutorError) -> Self {
        match e {
            ExecutorError::UnsupportedHost { .. } => ObjCError::UnsupportedHost,
            other => ObjCError::Executor(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClassId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SelectorId(pub u32);

/// One method: name, type encoding, implementation address
/// (runtime guest address, preferred vmaddr + slide), and the
/// runtime guest address of the selector string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjCMethod {
    pub name: String,
    pub types: String,
    pub imp: u64,
    pub sel_ptr: u64,
}

/// One registered class.
#[derive(Debug, Clone)]
pub struct ObjCClass {
    pub id: ClassId,
    pub name: String,
    pub superclass: Option<String>,
    pub class_vmaddr: u64,
    pub methods: Vec<ObjCMethod>,
    pub ivars: Vec<introspection::ObjCIvar>,
    pub properties: Vec<introspection::ObjCProperty>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProtocolId(pub u32);

/// A protocol: name, required and optional method names.
#[derive(Debug, Clone)]
pub struct ObjCProtocol {
    pub id: ProtocolId,
    pub name: String,
    pub required: Vec<String>,
    pub optional: Vec<String>,
}

/// A KVO-observed value.
#[derive(Debug, Clone, PartialEq)]
pub enum KvoValue {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
}

/// One KVO notification: object, key path, old and new values,
/// and the observer it fired for.
#[derive(Debug, Clone, PartialEq)]
pub struct KvoNotification {
    pub object: u64,
    pub key_path: String,
    pub old: Option<KvoValue>,
    pub new: KvoValue,
    pub observer: u32,
}

fn find_section<'a>(image: &'a MachOImage, name: &str) -> Option<&'a Section> {
    image
        .segments
        .iter()
        .flat_map(|s| s.sections.iter())
        .find(|s| s.name == name)
}

/// Translate a preferred vmaddr to a file offset through the image's
/// segments, then read `len` bytes. Bounds-checked.
fn file_bytes_at<'a>(
    image: &MachOImage,
    file: &'a [u8],
    vmaddr: u64,
    len: usize,
) -> Result<&'a [u8], ObjCError> {
    for seg in &image.segments {
        if vmaddr >= seg.vmaddr && vmaddr < seg.vmaddr.saturating_add(seg.filesize) {
            let off = seg.fileoff.saturating_add(vmaddr - seg.vmaddr) as usize;
            let end = off.checked_add(len).ok_or(ObjCError::Truncated {
                field: "vmaddr read",
                offset: off,
            })?;
            return file.get(off..end).ok_or(ObjCError::Truncated {
                field: "vmaddr read",
                offset: off,
            });
        }
    }
    Err(ObjCError::Truncated {
        field: "vmaddr outside segments",
        offset: vmaddr as usize,
    })
}

fn read_u64_at_file(image: &MachOImage, file: &[u8], vmaddr: u64) -> Result<u64, ObjCError> {
    let bytes = file_bytes_at(image, file, vmaddr, 8)?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_u32_at_file(image: &MachOImage, file: &[u8], vmaddr: u64) -> Result<u32, ObjCError> {
    let bytes = file_bytes_at(image, file, vmaddr, 4)?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

/// Read a NUL-terminated string at a preferred vmaddr. The string
/// must terminate within 256 bytes and inside the file.
fn read_cstr_at_file(image: &MachOImage, file: &[u8], vmaddr: u64) -> Result<String, ObjCError> {
    for seg in &image.segments {
        if vmaddr >= seg.vmaddr && vmaddr < seg.vmaddr.saturating_add(seg.filesize) {
            let off = seg.fileoff.saturating_add(vmaddr - seg.vmaddr) as usize;
            let probe = file
                .get(off..off.saturating_add(256).min(file.len()))
                .ok_or(ObjCError::Truncated {
                    field: "selector string",
                    offset: off,
                })?;
            let end = probe.iter().position(|b| *b == 0).ok_or(ObjCError::Truncated {
                field: "unterminated string",
                offset: off,
            })?;
            let text = std::str::from_utf8(&probe[..end]).map_err(|_| ObjCError::Truncated {
                field: "non-UTF8 string",
                offset: off,
            })?;
            return Ok(text.to_string());
        }
    }
    Err(ObjCError::Truncated {
        field: "string outside segments",
        offset: vmaddr as usize,
    })
}

/// Read a class name through one class struct pointer: bits -> ro -> name.
fn class_name_at(
    image: &MachOImage,
    file: &[u8],
    class_vmaddr: u64,
) -> Result<String, ObjCError> {
    let bits = read_u64_at_file(image, file, class_vmaddr + 24)?;
    let ro = bits & !7;
    if ro == 0 {
        return Err(ObjCError::InvalidClass { addr: class_vmaddr });
    }
    let name_ptr = read_u64_at_file(image, file, ro + 24)?;
    read_cstr_at_file(image, file, name_ptr)
}

#[derive(Debug, Default)]
pub struct ObjCRuntime {
    pub classes: Vec<ObjCClass>,
    /// Lazily built name/id indexes over `classes`, rebuilt
    /// when the class count changes. Dispatch walks class
    /// chains constantly; linear scans made guest launches
    /// quadratic under emulation.
    class_index: std::cell::RefCell<Option<(usize, std::collections::HashMap<String, ClassId>, std::collections::HashMap<ClassId, usize>)>>,
    pub selectors: HashMap<String, SelectorId>,
    /// Selector names by id (index = id - 1).
    selector_names: Vec<String>,
    /// (selector, imp runtime address) from `__objc_msgrefs`.
    pub msgrefs: Vec<(SelectorId, u64)>,
    pub protocols: Vec<ObjCProtocol>,
    /// Class id -> protocols the class adopts.
    pub conformances: HashMap<ClassId, Vec<ProtocolId>>,
    /// (object, key path) -> current observed value.
    kvo_values: HashMap<(u64, String), KvoValue>,
    /// (object, key path) -> observer ids.
    kvo_observers: HashMap<(u64, String), Vec<u32>>,
    /// Notifications fired, in order; drained by `take_notifications`.
    kvo_notifications: Vec<KvoNotification>,
    next_class: u32,
    next_selector: u32,
    next_protocol: u32,
}

impl ObjCRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern a selector name, returning the same id for the same name.
    pub fn register_selector(&mut self, name: &str) -> SelectorId {
        if let Some(id) = self.selectors.get(name) {
            return *id;
        }
        self.next_selector += 1;
        let id = SelectorId(self.next_selector);
        self.selectors.insert(name.to_string(), id);
        self.selector_names.push(name.to_string());
        id
    }

    pub fn selector_id(&self, name: &str) -> Option<SelectorId> {
        self.selectors.get(name).copied()
    }

    fn ensure_class_index(&self) {
        let mut slot = self.class_index.borrow_mut();
        let stale = match &*slot {
            Some((count, _, _)) => *count != self.classes.len(),
            None => true,
        };
        if stale {
            let mut by_name = std::collections::HashMap::with_capacity(self.classes.len());
            let mut by_id = std::collections::HashMap::with_capacity(self.classes.len());
            for (index, class) in self.classes.iter().enumerate() {
                by_name.entry(class.name.clone()).or_insert(class.id);
                by_id.insert(class.id, index);
            }
            *slot = Some((self.classes.len(), by_name, by_id));
        }
    }

    pub fn class_id(&self, name: &str) -> Option<ClassId> {
        self.ensure_class_index();
        self.class_index
            .borrow()
            .as_ref()
            .and_then(|(_, by_name, _)| by_name.get(name).copied())
    }

    pub fn class(&self, id: ClassId) -> Option<&ObjCClass> {
        self.ensure_class_index();
        let index = self
            .class_index
            .borrow()
            .as_ref()
            .and_then(|(_, _, by_id)| by_id.get(&id).copied())?;
        self.classes.get(index)
    }

    /// Look a method up on a class by selector id.
    pub fn lookup_method(&self, class: ClassId, selector: SelectorId) -> Option<&ObjCMethod> {
        let class = self.class(class)?;
        // Resolve the selector name once (ids are sequential
        // from register_selector), then compare names: hashing
        // every method name per lookup made dispatch quadratic
        // under emulation.
        let name = self.selector_name(selector)?;
        class.methods.iter().find(|m| m.name == name)
    }

    /// Selector name by id.
    pub fn selector_name(&self, selector: SelectorId) -> Option<&str> {
        self.selector_names
            .get((selector.0 as usize).checked_sub(1)?)
            .map(|s| s.as_str())
    }

    /// Register a synthetic class (no file backing, vmaddr 0).
    /// Returns the existing id when the name is already registered.
    pub fn register_class(&mut self, name: &str, superclass: Option<&str>) -> ClassId {
        if let Some(id) = self.class_id(name) {
            return id;
        }
        // Framework runtimes seed `classes` directly with
        // sequential ids, bypassing this counter. Never reuse
        // an id already present: id collisions make class()
        // and add_category resolve to different classes.
        let max_existing = self.classes.iter().map(|c| c.id.0).max().unwrap_or(0);
        self.next_class = self.next_class.max(max_existing) + 1;
        let id = ClassId(self.next_class);
        self.classes.push(ObjCClass {
            id,
            name: name.to_string(),
            superclass: superclass.map(|s| s.to_string()),
            class_vmaddr: 0,
            methods: Vec::new(),
            ivars: Vec::new(),
            properties: Vec::new(),
        });
        id
    }

    /// Add a method to a class at runtime, replacing a method
    /// with the same name. Used by `+resolveInstanceMethod:`
    /// handlers. Returns an error for an unknown class.
    pub fn add_method(
        &mut self,
        class_name: &str,
        method: ObjCMethod,
    ) -> Result<(), ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        self.register_selector(&method.name);
        let target = self
            .classes
            .iter_mut()
            .find(|c| c.id == class)
            .expect("class id just resolved");
        if let Some(pos) = target.methods.iter().position(|m| m.name == method.name) {
            target.methods[pos] = method;
        } else {
            target.methods.push(method);
        }
        Ok(())
    }

    /// Add a category's methods to a class. A category method with
    /// the same name as an existing method replaces it, as in
    /// Objective-C, where the last-loaded method wins.
    pub fn add_category(
        &mut self,
        class_name: &str,
        methods: Vec<ObjCMethod>,
    ) -> Result<(), ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        let target = self.class(class).unwrap();
        let mut merged = target.methods.clone();
        for method in methods {
            self.register_selector(&method.name);
            if let Some(pos) = merged.iter().position(|m| m.name == method.name) {
                merged[pos] = method;
            } else {
                merged.push(method);
            }
        }
        let target = self
            .classes
            .iter_mut()
            .find(|c| c.id == class)
            .expect("class id just resolved");
        target.methods = merged;
        Ok(())
    }

    /// Register a protocol. Returns the existing id when the name
    /// is already registered.
    pub fn register_protocol(
        &mut self,
        name: &str,
        required: &[&str],
        optional: &[&str],
    ) -> ProtocolId {
        if let Some(p) = self.protocols.iter().find(|p| p.name == name) {
            return p.id;
        }
        self.next_protocol += 1;
        let id = ProtocolId(self.next_protocol);
        self.protocols.push(ObjCProtocol {
            id,
            name: name.to_string(),
            required: required.iter().map(|s| s.to_string()).collect(),
            optional: optional.iter().map(|s| s.to_string()).collect(),
        });
        id
    }

    pub fn protocol_id(&self, name: &str) -> Option<ProtocolId> {
        self.protocols.iter().find(|p| p.name == name).map(|p| p.id)
    }

    /// Record that a class adopts a protocol.
    pub fn adopt_protocol(
        &mut self,
        class_name: &str,
        protocol_name: &str,
    ) -> Result<(), ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        let protocol = self
            .protocol_id(protocol_name)
            .ok_or_else(|| ObjCError::UnknownProtocol(protocol_name.to_string()))?;
        let list = self.conformances.entry(class).or_default();
        if !list.contains(&protocol) {
            list.push(protocol);
        }
        Ok(())
    }

    /// Does the class, or any superclass, adopt the protocol?
    pub fn conforms_to_protocol(&self, class_name: &str, protocol_name: &str) -> bool {
        let Some(protocol) = self.protocol_id(protocol_name) else {
            return false;
        };
        let mut current = self.class_id(class_name);
        while let Some(id) = current {
            if let Some(list) = self.conformances.get(&id) {
                if list.contains(&protocol) {
                    return true;
                }
            }
            current = self
                .class(id)
                .and_then(|c| c.superclass.as_deref())
                .and_then(|name| self.class_id(name));
        }
        false
    }

    /// Exchange the implementations of two methods on a class.
    /// Swapping twice restores the original implementations.
    pub fn exchange_implementations(
        &mut self,
        class_name: &str,
        selector_a: &str,
        selector_b: &str,
    ) -> Result<(), ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        let sel_a = self
            .selector_id(selector_a)
            .ok_or_else(|| ObjCError::UnknownSelector(selector_a.to_string()))?;
        let sel_b = self
            .selector_id(selector_b)
            .ok_or_else(|| ObjCError::UnknownSelector(selector_b.to_string()))?;
        let target = self
            .classes
            .iter_mut()
            .find(|c| c.id == class)
            .expect("class id just resolved");
        let pos_a = target
            .methods
            .iter()
            .position(|m| self.selectors.get(&m.name) == Some(&sel_a))
            .ok_or_else(|| ObjCError::NoMethod {
                class: class_name.to_string(),
                selector: selector_a.to_string(),
            })?;
        let pos_b = target
            .methods
            .iter()
            .position(|m| self.selectors.get(&m.name) == Some(&sel_b))
            .ok_or_else(|| ObjCError::NoMethod {
                class: class_name.to_string(),
                selector: selector_b.to_string(),
            })?;
        let imp_a = target.methods[pos_a].imp;
        let imp_b = target.methods[pos_b].imp;
        target.methods[pos_a].imp = imp_b;
        target.methods[pos_b].imp = imp_a;
        Ok(())
    }

    // ------------------------------------------------ KVO

    /// Register an observer for a key path on an object.
    /// Registering the same observer twice is a no-op.
    pub fn add_observer(&mut self, object: u64, key_path: &str, observer: u32) {
        let list = self
            .kvo_observers
            .entry((object, key_path.to_string()))
            .or_default();
        if !list.contains(&observer) {
            list.push(observer);
        }
    }

    /// Remove an observer. Returns true when one was registered.
    pub fn remove_observer(&mut self, object: u64, key_path: &str, observer: u32) -> bool {
        let key = (object, key_path.to_string());
        let Some(list) = self.kvo_observers.get_mut(&key) else {
            return false;
        };
        let before = list.len();
        list.retain(|o| *o != observer);
        before != list.len()
    }

    /// Set an observed value. Every registered observer gets
    /// exactly one notification, with the old value when one was
    /// stored before. Setting the same value still notifies.
    pub fn set_observed_value(&mut self, object: u64, key_path: &str, value: KvoValue) {
        let key = (object, key_path.to_string());
        let old = self.kvo_values.insert(key.clone(), value.clone());
        let observers = self.kvo_observers.get(&key).cloned().unwrap_or_default();
        for observer in observers {
            self.kvo_notifications.push(KvoNotification {
                object,
                key_path: key_path.to_string(),
                old: old.clone(),
                new: value.clone(),
                observer,
            });
        }
    }

    pub fn observed_value(&self, object: u64, key_path: &str) -> Option<&KvoValue> {
        self.kvo_values.get(&(object, key_path.to_string()))
    }

    /// Drain the fired notifications, in order.
    pub fn take_notifications(&mut self) -> Vec<KvoNotification> {
        std::mem::take(&mut self.kvo_notifications)
    }

    /// Parse the Objective-C metadata sections of `image` and
    /// register every class, selector, and msgref found. Pointers in
    /// the file are preferred vmaddrs; stored imp and class addresses
    /// gain `slide`.
    pub fn load(image: &MachOImage, file: &[u8], slide: u64) -> Result<Self, ObjCError> {
        let mut runtime = Self::new();
        if let Some(section) = find_section(image, "__objc_classlist") {
            if section.size % 8 != 0 {
                return Err(ObjCError::InvalidClass {
                    addr: section.addr,
                });
            }
            let count = section.size / 8;
            for i in 0..count {
                let off = section.offset as usize + (i as usize) * 8;
                let bytes = file.get(off..off + 8).ok_or(ObjCError::Truncated {
                    field: "classlist entry",
                    offset: off,
                })?;
                let class_ptr = u64::from_le_bytes(bytes.try_into().unwrap());
                runtime.register_class_from_file(image, file, class_ptr, slide)?;
            }
        }
        if let Some(section) = find_section(image, "__objc_selrefs") {
            if section.size % 8 != 0 {
                return Err(ObjCError::Truncated {
                    field: "selrefs size",
                    offset: section.size as usize,
                });
            }
            let count = section.size / 8;
            for i in 0..count {
                let off = section.offset as usize + (i as usize) * 8;
                let bytes = file.get(off..off + 8).ok_or(ObjCError::Truncated {
                    field: "selrefs entry",
                    offset: off,
                })?;
                let sel_ptr = u64::from_le_bytes(bytes.try_into().unwrap());
                let name = read_cstr_at_file(image, file, sel_ptr)?;
                runtime.register_selector(&name);
            }
        }
        if let Some(section) = find_section(image, "__objc_msgrefs") {
            if section.size % 16 != 0 {
                return Err(ObjCError::Truncated {
                    field: "msgrefs size",
                    offset: section.size as usize,
                });
            }
            let count = section.size / 16;
            for i in 0..count {
                let off = section.offset as usize + (i as usize) * 16;
                let bytes = file.get(off..off + 16).ok_or(ObjCError::Truncated {
                    field: "msgrefs entry",
                    offset: off,
                })?;
                let imp = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
                let sel_ptr = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
                let name = read_cstr_at_file(image, file, sel_ptr)?;
                let sel = runtime.register_selector(&name);
                let imp_runtime = imp.checked_add(slide).ok_or(ObjCError::InvalidClass {
                    addr: imp,
                })?;
                runtime.msgrefs.push((sel, imp_runtime));
            }
        }
        Ok(runtime)
    }

    fn register_class_from_file(
        &mut self,
        image: &MachOImage,
        file: &[u8],
        class_ptr: u64,
        slide: u64,
    ) -> Result<ClassId, ObjCError> {
        let name = class_name_at(image, file, class_ptr)?;
        if let Some(id) = self.class_id(&name) {
            return Ok(id);
        }
        let bits = read_u64_at_file(image, file, class_ptr + 24)?;
        let ro = bits & !7;
        if ro == 0 {
            return Err(ObjCError::InvalidClass { addr: class_ptr });
        }
        let superclass_ptr = read_u64_at_file(image, file, class_ptr + 8)?;
        let superclass = if superclass_ptr == 0 {
            None
        } else {
            Some(class_name_at(image, file, superclass_ptr)?)
        };
        let base_methods = read_u64_at_file(image, file, ro + 32)?;
        let mut methods = Vec::new();
        if base_methods != 0 {
            let entsize_and_flags = read_u32_at_file(image, file, base_methods)?;
            let count = read_u32_at_file(image, file, base_methods + 4)?;
            let entsize = (entsize_and_flags & 0xffff) as u64;
            if entsize != 24 {
                return Err(ObjCError::InvalidMethodList { addr: base_methods });
            }
            if count > 1_000_000 {
                return Err(ObjCError::InvalidMethodList { addr: base_methods });
            }
            for i in 0..count {
                let entry = base_methods
                    .checked_add(8)
                    .and_then(|b| b.checked_add(i as u64 * 24))
                    .ok_or(ObjCError::InvalidMethodList { addr: base_methods })?;
                let name_ptr = read_u64_at_file(image, file, entry)?;
                let types_ptr = read_u64_at_file(image, file, entry + 8)?;
                let imp_ptr = read_u64_at_file(image, file, entry + 16)?;
                let method_name = read_cstr_at_file(image, file, name_ptr)?;
                let types = if types_ptr == 0 {
                    String::new()
                } else {
                    read_cstr_at_file(image, file, types_ptr)?
                };
                let imp = imp_ptr.checked_add(slide).ok_or(ObjCError::InvalidClass {
                    addr: imp_ptr,
                })?;
                let sel_runtime =
                    name_ptr.checked_add(slide).ok_or(ObjCError::InvalidClass {
                        addr: name_ptr,
                    })?;
                self.register_selector(&method_name);
                methods.push(ObjCMethod {
                    name: method_name,
                    types,
                    imp,
                    sel_ptr: sel_runtime,
                });
            }
        }
        self.next_class += 1;
        let id = ClassId(self.next_class);
        let class_vmaddr = class_ptr.checked_add(slide).ok_or(ObjCError::InvalidClass {
            addr: class_ptr,
        })?;
        self.classes.push(ObjCClass {
            id,
            name,
            superclass,
            class_vmaddr,
            methods,
            ivars: Vec::new(),
            properties: Vec::new(),
        });
        Ok(id)
    }

    /// Dispatch a message: look the method up, resolve its imp to a
    /// host address through `resolve`, then enter the guest with
    /// x0 = receiver (host address), x1 = selector string (host
    /// address, 0 when it cannot be resolved). Returns the guest x0.
    /// AArch64 only; other hosts return `UnsupportedHost`.
    pub fn send_message(
        &self,
        class: ClassId,
        selector: SelectorId,
        receiver_host: u64,
        stack_top: u64,
        resolve: &dyn Fn(u64) -> Option<u64>,
    ) -> Result<u64, ObjCError> {
        let class_name = self
            .class(class)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let selector_name = self
            .selectors
            .iter()
            .find(|(_, id)| **id == selector)
            .map(|(n, _)| n.clone())
            .unwrap_or_default();
        let method = self.lookup_method(class, selector).ok_or(ObjCError::NoMethod {
            class: class_name,
            selector: selector_name,
        })?;
        let host_imp = resolve(method.imp).ok_or(ObjCError::UnresolvedImp(method.imp))?;
        let sel_host = resolve(method.sel_ptr).unwrap_or(0);
        let mut state = GuestState {
            regs: [0; 31],
            sp: stack_top,
            pc: host_imp,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(0, receiver_host);
        state.set_x(1, sel_host);
        state.validate_entry()?;
        let ret = enter_guest(&mut state)?;
        Ok(ret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_parser::{MachOParser, Parser};

    fn load_fixture() -> (ObjCRuntime, test_fixtures::ObjCFixture) {
        let fx = test_fixtures::objc_fixture();
        let image = Parser::parse(&fx.file).expect("fixture parses");
        let runtime = ObjCRuntime::load(&image, &fx.file, 0).expect("fixture loads");
        (runtime, fx)
    }

    #[test]
    fn parses_class_and_method_from_sections() {
        let (runtime, fx) = load_fixture();
        assert_eq!(runtime.classes.len(), 1);
        let class = &runtime.classes[0];
        assert_eq!(class.name, "Answerer");
        assert_eq!(class.superclass, None);
        assert_eq!(class.class_vmaddr, fx.class_vmaddr);
        assert_eq!(class.methods.len(), 1);
        let method = &class.methods[0];
        assert_eq!(method.name, "answer");
        assert_eq!(method.types, "i@:");
        assert_eq!(method.imp, fx.method_impl_vmaddr);
        assert_eq!(method.sel_ptr, fx.sel_string_vmaddr);
    }

    #[test]
    fn selector_interning_is_stable_and_distinct() {
        let (mut runtime, _) = load_fixture();
        let a = runtime.register_selector("answer");
        let b = runtime.register_selector("answer");
        assert_eq!(a, b);
        let c = runtime.register_selector("other");
        assert_ne!(a, c);
        assert_eq!(runtime.selector_id("answer"), Some(a));
        assert_eq!(runtime.selector_id("missing"), None);
    }

    #[test]
    fn method_lookup_finds_and_misses() {
        let (mut runtime, _) = load_fixture();
        let class = runtime.class_id("Answerer").unwrap();
        let sel = runtime.selector_id("answer").unwrap();
        let method = runtime.lookup_method(class, sel).unwrap();
        assert_eq!(method.name, "answer");
        let other = runtime.register_selector("other");
        assert!(runtime.lookup_method(class, other).is_none());
        assert!(runtime.class_id("Missing").is_none());
    }

    #[test]
    fn msgrefs_record_imp_and_selector() {
        let (runtime, fx) = load_fixture();
        assert_eq!(runtime.msgrefs.len(), 1);
        let sel = runtime.selector_id("answer").unwrap();
        assert_eq!(runtime.msgrefs[0].0, sel);
        assert_eq!(runtime.msgrefs[0].1, fx.method_impl_vmaddr);
    }

    #[test]
    fn slide_shifts_runtime_addresses() {
        let fx = test_fixtures::objc_fixture();
        let image = Parser::parse(&fx.file).expect("fixture parses");
        let runtime = ObjCRuntime::load(&image, &fx.file, 0x4000).expect("fixture loads");
        let class = runtime.class_id("Answerer").unwrap();
        let sel = runtime.selector_id("answer").unwrap();
        let method = runtime.lookup_method(class, sel).unwrap();
        assert_eq!(method.imp, fx.method_impl_vmaddr + 0x4000);
        assert_eq!(runtime.classes[0].class_vmaddr, fx.class_vmaddr + 0x4000);
    }

    fn category_method(name: &str, imp: u64) -> ObjCMethod {
        ObjCMethod {
            name: name.to_string(),
            types: "v@:".to_string(),
            imp,
            sel_ptr: 0,
        }
    }

    #[test]
    fn category_methods_dispatch_and_override() {
        let (mut runtime, fx) = load_fixture();
        let class = runtime.class_id("Answerer").unwrap();
        let sel = runtime.selector_id("answer").unwrap();
        assert_eq!(
            runtime.lookup_method(class, sel).unwrap().imp,
            fx.method_impl_vmaddr
        );
        // Category adds a new method.
        runtime
            .add_category("Answerer", vec![category_method("answerTwice", 0x5000)])
            .unwrap();
        let twice = runtime.register_selector("answerTwice");
        assert_eq!(
            runtime.lookup_method(class, twice).unwrap().imp,
            0x5000
        );
        // A category method with an existing name replaces it.
        runtime
            .add_category("Answerer", vec![category_method("answer", 0x6000)])
            .unwrap();
        assert_eq!(runtime.lookup_method(class, sel).unwrap().imp, 0x6000);
        assert_eq!(runtime.class(class).unwrap().methods.len(), 2);
        assert!(runtime
            .add_category("Missing", vec![category_method("x", 1)])
            .is_err());
    }

    #[test]
    fn protocol_registration_and_conformance() {
        let (mut runtime, _) = load_fixture();
        runtime.register_protocol("Answerable", &["answer"], &["answerTwice"]);
        assert_eq!(
            runtime.register_protocol("Answerable", &["answer"], &[]),
            runtime.protocol_id("Answerable").unwrap()
        );
        assert!(!runtime.conforms_to_protocol("Answerer", "Answerable"));
        runtime.adopt_protocol("Answerer", "Answerable").unwrap();
        assert!(runtime.conforms_to_protocol("Answerer", "Answerable"));
        assert!(!runtime.conforms_to_protocol("Answerer", "Missing"));
        assert!(runtime
            .adopt_protocol("Answerer", "Missing")
            .is_err());
        assert!(runtime.adopt_protocol("Missing", "Answerable").is_err());
        // A subclass inherits the conformance.
        let child = runtime.register_class("ChildAnswerer", Some("Answerer"));
        assert_eq!(runtime.class(child).unwrap().superclass.as_deref(), Some("Answerer"));
        assert!(runtime.conforms_to_protocol("ChildAnswerer", "Answerable"));
        assert!(runtime.register_class("Answerer", None) == runtime.class_id("Answerer").unwrap());
    }

    #[test]
    fn swizzling_swaps_implementations_both_ways() {
        let (mut runtime, _) = load_fixture();
        runtime
            .add_category(
                "Answerer",
                vec![category_method("answerTwice", 0x5000)],
            )
            .unwrap();
        let class = runtime.class_id("Answerer").unwrap();
        let sel_a = runtime.selector_id("answer").unwrap();
        let sel_b = runtime.selector_id("answerTwice").unwrap();
        let imp_a = runtime.lookup_method(class, sel_a).unwrap().imp;
        runtime
            .exchange_implementations("Answerer", "answer", "answerTwice")
            .unwrap();
        assert_eq!(runtime.lookup_method(class, sel_a).unwrap().imp, 0x5000);
        assert_eq!(runtime.lookup_method(class, sel_b).unwrap().imp, imp_a);
        // Swapping again restores the originals.
        runtime
            .exchange_implementations("Answerer", "answer", "answerTwice")
            .unwrap();
        assert_eq!(runtime.lookup_method(class, sel_a).unwrap().imp, imp_a);
        assert_eq!(runtime.lookup_method(class, sel_b).unwrap().imp, 0x5000);
        assert!(runtime
            .exchange_implementations("Answerer", "answer", "missing")
            .is_err());
        assert!(runtime
            .exchange_implementations("Missing", "answer", "answerTwice")
            .is_err());
    }

    #[test]
    fn kvo_notifies_each_observer_once_per_change() {
        let mut runtime = ObjCRuntime::new();
        let object = 0xdead_u64;
        runtime.add_observer(object, "count", 1);
        runtime.add_observer(object, "count", 2);
        runtime.add_observer(object, "count", 1);
        runtime.set_observed_value(object, "count", KvoValue::Int(21));
        let notes = runtime.take_notifications();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].observer, 1);
        assert_eq!(notes[0].old, None);
        assert_eq!(notes[0].new, KvoValue::Int(21));
        assert_eq!(notes[1].observer, 2);
        // The second change carries the old value.
        runtime.set_observed_value(object, "count", KvoValue::Int(42));
        let notes = runtime.take_notifications();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].old, Some(KvoValue::Int(21)));
        assert_eq!(notes[0].new, KvoValue::Int(42));
        assert_eq!(runtime.observed_value(object, "count"), Some(&KvoValue::Int(42)));
        // After removal, only the remaining observer fires.
        assert!(runtime.remove_observer(object, "count", 1));
        assert!(!runtime.remove_observer(object, "count", 1));
        runtime.set_observed_value(object, "count", KvoValue::Int(43));
        let notes = runtime.take_notifications();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].observer, 2);
        // A key with no observers stores silently.
        runtime.set_observed_value(object, "name", KvoValue::Text("x".to_string()));
        assert!(runtime.take_notifications().is_empty());
        assert_eq!(
            runtime.observed_value(object, "name"),
            Some(&KvoValue::Text("x".to_string()))
        );
    }

    #[test]
    fn malformed_classlist_size_is_rejected() {
        let fx = test_fixtures::objc_fixture();
        let mut image = Parser::parse(&fx.file).expect("fixture parses");
        for seg in image.segments.iter_mut() {
            for section in seg.sections.iter_mut() {
                if section.name == "__objc_classlist" {
                    section.size = 7;
                }
            }
        }
        assert!(matches!(
            ObjCRuntime::load(&image, &fx.file, 0),
            Err(ObjCError::InvalidClass { .. })
        ));
    }

    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn send_message_refuses_on_x86_64_host() {
        let (runtime, _) = load_fixture();
        let class = runtime.class_id("Answerer").unwrap();
        let sel = runtime.selector_id("answer").unwrap();
        assert!(matches!(
            runtime.send_message(class, sel, 0, 0x1000, &|_| None),
            Err(ObjCError::UnresolvedImp(_))
        ));
        // With a resolver that maps the imp, the host refusal is next.
        assert!(matches!(
            runtime.send_message(class, sel, 0, 0x1000, &|_| Some(0x2000)),
            Err(ObjCError::UnsupportedHost)
        ));
    }

    /// Guest dispatch proof. AArch64 only.
    #[cfg(target_arch = "aarch64")]
    mod guest_dispatch {
        use super::*;
        use guest_memory::{RealMapping, PAGE_SIZE, PROT_READ, PROT_WRITE};
        use macho_loader::{materialize, ImageLoader, MachOLoader};

        #[test]
        fn dispatch_answer_returns_42_through_trampoline() {
            let fx = test_fixtures::objc_fixture();
            let image = Parser::parse(&fx.file).expect("fixture parses");
            let mut loader = MachOLoader::with_slide(0x4000).unwrap();
            let loaded = loader.map_image(&image, &fx.file).expect("fixture maps");
            let real = materialize(&loaded, &loader.memory).expect("fixture materializes");
            let runtime = ObjCRuntime::load(&image, &fx.file, 0x4000).expect("fixture loads");
            let class = runtime.class_id("Answerer").unwrap();
            let sel = runtime.selector_id("answer").unwrap();
            let method = runtime.lookup_method(class, sel).unwrap();
            assert_eq!(method.imp, fx.method_impl_vmaddr + 0x4000);
            // The imp bytes are the method body: mov x0, #42; ret.
            let imp_host = real.host_addr(method.imp).unwrap();
            let code = unsafe { std::slice::from_raw_parts(imp_host, 8) };
            assert_eq!(
                code,
                [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6]
            );
            // A fake receiver object: 16 writable bytes holding the
            // class address as its isa.
            let mut object = RealMapping::new_with_prot(
                &[0u8; 16],
                PROT_READ | PROT_WRITE,
            )
            .unwrap();
            let class_host = real.host_addr(fx.class_vmaddr + 0x4000).unwrap() as u64;
            object.as_mut_slice()[0..8].copy_from_slice(&class_host.to_le_bytes());
            let receiver = object.as_ptr() as u64;
            let stack = RealMapping::new_stack(64 * 1024).unwrap();
            let top = stack.as_ptr() as u64 + stack.len() as u64;
            assert_eq!(top % 16, 0);
            let resolve = |guest: u64| real.host_addr(guest).map(|p| p as u64);
            let ret = runtime
                .send_message(class, sel, receiver, top, &resolve)
                .expect("dispatch runs");
            assert_eq!(ret, 42);
            drop(object);
            drop(stack);
            drop(real);
            let _ = PAGE_SIZE;
        }
    }
}
