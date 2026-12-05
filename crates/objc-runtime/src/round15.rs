//! Round 15: property synthesis and accessors, key-value
//! observing, notification center removal, and block copy and
//! dispose helpers.
//!
//! Synthesis computes non-fragile ivar offsets from the
//! superclass instance size, so a superclass growth shifts every
//! subclass ivar by the same delta. Accessors honor ownership:
//! retain keeps the value alive, copy snapshots it, assign can
//! dangle, weak zeroes. KVO delivers prior notifications before
//! did-change notifications, dependent keys after their source,
//! and changes raised inside a notification queue behind it
//! instead of recursing. Block copies move byref captures into
//! shared heap cells exactly once and dispose captures in
//! reverse order at refcount zero.

use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjC15Error {
    DuplicateProperty { name: String },
    IvarCollision { name: String },
    CustomSetterOnReadonly { name: String },
    InvalidAlignment { align: usize },
    UnknownProperty { name: String },
    ReadonlyProperty { name: String },
    DynamicNoAccessor { name: String },
    TypeMismatch { name: String },
    DanglingAssign { name: String },
    UnknownObject { id: u64 },
    DuplicateObserver,
    UnknownObserver,
    DidWithoutWill { key_path: String },
    UnknownBlock { id: u64 },
    DisposedBlock { id: u64 },
    ArgCountMismatch { expected: usize, got: usize },
    UnknownCapture { name: String },
}

impl std::fmt::Display for ObjC15Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ObjC15Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyKind15 {
    Bool,
    Int32,
    Int64,
    Double,
    Object,
    Struct { size: usize, align: usize },
}

impl PropertyKind15 {
    fn size_align(self) -> Result<(usize, usize), ObjC15Error> {
        match self {
            Self::Bool => Ok((1, 1)),
            Self::Int32 => Ok((4, 4)),
            Self::Int64 | Self::Double | Self::Object => Ok((8, 8)),
            Self::Struct { size, align } => {
                if align == 0 || align > 16 || !align.is_power_of_two() {
                    return Err(ObjC15Error::InvalidAlignment { align });
                }
                Ok((size, align))
            }
        }
    }

    fn is_object(self) -> bool {
        matches!(self, Self::Object)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership15 {
    Assign,
    Retain,
    Copy,
    Weak,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyDescriptor15 {
    pub name: String,
    pub kind: PropertyKind15,
    pub atomic: bool,
    pub ownership: Ownership15,
    pub readonly: bool,
    pub custom_getter: Option<String>,
    pub custom_setter: Option<String>,
    pub ivar_name: Option<String>,
    pub dynamic: bool,
}

impl PropertyDescriptor15 {
    pub fn new15(name: &str, kind: PropertyKind15) -> Self {
        Self {
            name: name.to_string(),
            kind,
            atomic: true,
            ownership: Ownership15::Assign,
            readonly: false,
            custom_getter: None,
            custom_setter: None,
            ivar_name: None,
            dynamic: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedProperty15 {
    pub descriptor: PropertyDescriptor15,
    pub ivar_name: Option<String>,
    pub ivar_offset: Option<usize>,
    pub getter: Option<String>,
    pub setter: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassLayout15 {
    pub class_name: String,
    pub super_size: usize,
    pub instance_size: usize,
    pub properties: Vec<SynthesizedProperty15>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IvarShift15 {
    pub ivar_name: String,
    pub old_offset: usize,
    pub new_offset: usize,
}

fn align_up15(value: usize, align: usize) -> usize {
    value.div_ceil(align) * align
}

fn setter_name15(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => format!("set{}{}:", first.to_uppercase(), chars.as_str()),
        None => "set:".to_string(),
    }
}

pub struct PropertySynthesis15;

impl PropertySynthesis15 {
    pub fn synthesize15(
        class_name: &str,
        super_size: usize,
        descriptors: Vec<PropertyDescriptor15>,
    ) -> Result<ClassLayout15, ObjC15Error> {
        let mut properties = Vec::new();
        let mut ivar_names: HashSet<String> = HashSet::new();
        let mut cursor = super_size;
        for descriptor in descriptors {
            if properties
                .iter()
                .any(|p: &SynthesizedProperty15| p.descriptor.name == descriptor.name)
            {
                return Err(ObjC15Error::DuplicateProperty {
                    name: descriptor.name.clone(),
                });
            }
            if descriptor.readonly && descriptor.custom_setter.is_some() {
                return Err(ObjC15Error::CustomSetterOnReadonly {
                    name: descriptor.name.clone(),
                });
            }
            let (ivar_name, ivar_offset, getter, setter) = if descriptor.dynamic {
                (
                    None,
                    None,
                    descriptor.custom_getter.clone(),
                    descriptor.custom_setter.clone(),
                )
            } else {
                let ivar_name = descriptor
                    .ivar_name
                    .clone()
                    .unwrap_or_else(|| format!("_{}", descriptor.name));
                if !ivar_names.insert(ivar_name.clone()) {
                    return Err(ObjC15Error::IvarCollision { name: ivar_name });
                }
                let (size, align) = descriptor.kind.size_align()?;
                let offset = align_up15(cursor, align);
                cursor = offset + size;
                let getter = descriptor
                    .custom_getter
                    .clone()
                    .unwrap_or_else(|| descriptor.name.clone());
                let setter = if descriptor.readonly {
                    None
                } else {
                    Some(
                        descriptor
                            .custom_setter
                            .clone()
                            .unwrap_or_else(|| setter_name15(&descriptor.name)),
                    )
                };
                (Some(ivar_name), Some(offset), Some(getter), setter)
            };
            properties.push(SynthesizedProperty15 {
                descriptor,
                ivar_name,
                ivar_offset,
                getter,
                setter,
            });
        }
        Ok(ClassLayout15 {
            class_name: class_name.to_string(),
            super_size,
            instance_size: align_up15(cursor, 8),
            properties,
        })
    }

    pub fn relayout15(layout: &mut ClassLayout15, new_super_size: usize) -> Vec<IvarShift15> {
        let mut cursor = new_super_size;
        let mut shifts = Vec::new();
        for property in &mut layout.properties {
            if property.descriptor.dynamic {
                continue;
            }
            let (size, align) = property
                .descriptor
                .kind
                .size_align()
                .expect("validated at synthesis");
            let new_offset = align_up15(cursor, align);
            cursor = new_offset + size;
            if let (Some(old), Some(name)) = (property.ivar_offset, property.ivar_name.clone()) {
                if old != new_offset {
                    shifts.push(IvarShift15 {
                        ivar_name: name,
                        old_offset: old,
                        new_offset,
                    });
                }
            }
            property.ivar_offset = Some(new_offset);
        }
        layout.super_size = new_super_size;
        layout.instance_size = align_up15(cursor, 8);
        shifts
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredValue15 {
    Scalar(i64),
    Object { id: u64 },
}

#[derive(Debug, Clone)]
struct ObjectRecord15 {
    payload: String,
    external: usize,
}

#[derive(Debug)]
pub struct PropertyInstance15 {
    layout: ClassLayout15,
    values: HashMap<String, StoredValue15>,
    objects: HashMap<u64, ObjectRecord15>,
    property_retains: HashMap<u64, usize>,
    next_copy_id: u64,
    atomic_locks: usize,
}

impl PropertyInstance15 {
    pub fn new15(layout: ClassLayout15) -> Self {
        Self {
            layout,
            values: HashMap::new(),
            objects: HashMap::new(),
            property_retains: HashMap::new(),
            next_copy_id: 1_000_000,
            atomic_locks: 0,
        }
    }

    pub fn declare_object15(&mut self, id: u64, payload: &str) {
        self.objects.insert(
            id,
            ObjectRecord15 {
                payload: payload.to_string(),
                external: 1,
            },
        );
    }

    pub fn mutate_object15(&mut self, id: u64, payload: &str) -> Result<(), ObjC15Error> {
        let record = self
            .objects
            .get_mut(&id)
            .ok_or(ObjC15Error::UnknownObject { id })?;
        record.payload = payload.to_string();
        Ok(())
    }

    pub fn release_external15(&mut self, id: u64) -> Result<(), ObjC15Error> {
        let record = self
            .objects
            .get_mut(&id)
            .ok_or(ObjC15Error::UnknownObject { id })?;
        record.external = record.external.saturating_sub(1);
        Ok(())
    }

    pub fn retain_count15(&self, id: u64) -> usize {
        let external = self.objects.get(&id).map(|r| r.external).unwrap_or(0);
        external + self.property_retains.get(&id).copied().unwrap_or(0)
    }

    pub fn alive15(&self, id: u64) -> bool {
        self.retain_count15(id) > 0
    }

    pub fn object_payload15(&self, id: u64) -> Option<&str> {
        if self.alive15(id) {
            self.objects.get(&id).map(|r| r.payload.as_str())
        } else {
            None
        }
    }

    pub fn atomic_locks15(&self) -> usize {
        self.atomic_locks
    }

    fn property(&self, name: &str) -> Result<&SynthesizedProperty15, ObjC15Error> {
        self.layout
            .properties
            .iter()
            .find(|p| p.descriptor.name == name)
            .ok_or_else(|| ObjC15Error::UnknownProperty {
                name: name.to_string(),
            })
    }

    fn release_retained(&mut self, id: u64) {
        if let Some(count) = self.property_retains.get_mut(&id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.property_retains.remove(&id);
            }
        }
    }

    pub fn setter15(&mut self, name: &str, value: StoredValue15) -> Result<(), ObjC15Error> {
        let property = self.property(name)?.clone();
        let descriptor = &property.descriptor;
        if descriptor.readonly {
            return Err(ObjC15Error::ReadonlyProperty {
                name: name.to_string(),
            });
        }
        if descriptor.dynamic && descriptor.custom_setter.is_none() {
            return Err(ObjC15Error::DynamicNoAccessor {
                name: name.to_string(),
            });
        }
        let type_ok = match (&value, descriptor.kind.is_object()) {
            (StoredValue15::Object { .. }, true) => true,
            (StoredValue15::Scalar(_), false) => true,
            _ => false,
        };
        if !type_ok {
            return Err(ObjC15Error::TypeMismatch {
                name: name.to_string(),
            });
        }
        if descriptor.atomic {
            self.atomic_locks += 1;
        }
        if let Some(StoredValue15::Object { id }) = self.values.get(name).cloned() {
            if matches!(descriptor.ownership, Ownership15::Retain | Ownership15::Copy) {
                self.release_retained(id);
            }
        }
        let stored = match (descriptor.ownership, value) {
            (Ownership15::Retain, StoredValue15::Object { id }) => {
                if !self.objects.contains_key(&id) {
                    return Err(ObjC15Error::UnknownObject { id });
                }
                *self.property_retains.entry(id).or_insert(0) += 1;
                StoredValue15::Object { id }
            }
            (Ownership15::Copy, StoredValue15::Object { id }) => {
                let payload = self
                    .objects
                    .get(&id)
                    .map(|r| r.payload.clone())
                    .ok_or(ObjC15Error::UnknownObject { id })?;
                self.next_copy_id += 1;
                let copy_id = self.next_copy_id;
                self.objects.insert(
                    copy_id,
                    ObjectRecord15 {
                        payload,
                        external: 0,
                    },
                );
                *self.property_retains.entry(copy_id).or_insert(0) += 1;
                StoredValue15::Object { id: copy_id }
            }
            (_, value) => value,
        };
        self.values.insert(name.to_string(), stored);
        Ok(())
    }

    pub fn getter15(&mut self, name: &str) -> Result<Option<StoredValue15>, ObjC15Error> {
        let property = self.property(name)?.clone();
        let descriptor = &property.descriptor;
        if descriptor.dynamic && descriptor.custom_getter.is_none() {
            return Err(ObjC15Error::DynamicNoAccessor {
                name: name.to_string(),
            });
        }
        if descriptor.atomic {
            self.atomic_locks += 1;
        }
        match self.values.get(name).cloned() {
            None => Ok(None),
            Some(StoredValue15::Scalar(v)) => Ok(Some(StoredValue15::Scalar(v))),
            Some(StoredValue15::Object { id }) => {
                if self.alive15(id) {
                    Ok(Some(StoredValue15::Object { id }))
                } else {
                    match descriptor.ownership {
                        Ownership15::Weak => Ok(None),
                        Ownership15::Assign => Err(ObjC15Error::DanglingAssign {
                            name: name.to_string(),
                        }),
                        Ownership15::Retain | Ownership15::Copy => {
                            Ok(Some(StoredValue15::Object { id }))
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KvoOptions15 {
    pub new: bool,
    pub old: bool,
    pub initial: bool,
    pub prior: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvoKind15 {
    Initial,
    Prior,
    Did,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KvoChange15 {
    pub observer: u64,
    pub object: u64,
    pub key_path: String,
    pub kind: KvoKind15,
    pub old: Option<i64>,
    pub new: Option<i64>,
    pub context: u64,
}

#[derive(Debug, Clone)]
struct KvoObserver15 {
    observer: u64,
    object: u64,
    key_path: String,
    options: KvoOptions15,
    context: u64,
}

#[derive(Debug, Default)]
pub struct Kvo15 {
    observers: Vec<KvoObserver15>,
    values: HashMap<(u64, String), i64>,
    dependents: Vec<(u64, String, String)>,
    manual_counts: HashMap<(u64, String), usize>,
    manual_old: HashMap<(u64, String), Option<i64>>,
    queue: VecDeque<KvoChange15>,
    notifying: bool,
}

impl Kvo15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn value15(&self, object: u64, key_path: &str) -> Option<i64> {
        self.values.get(&(object, key_path.to_string())).copied()
    }

    pub fn add_observer15(
        &mut self,
        observer: u64,
        object: u64,
        key_path: &str,
        options: KvoOptions15,
        context: u64,
    ) -> Result<Vec<KvoChange15>, ObjC15Error> {
        if self.observers.iter().any(|o| {
            o.observer == observer
                && o.object == object
                && o.key_path == key_path
                && o.context == context
        }) {
            return Err(ObjC15Error::DuplicateObserver);
        }
        self.observers.push(KvoObserver15 {
            observer,
            object,
            key_path: key_path.to_string(),
            options,
            context,
        });
        if options.initial {
            return Ok(vec![KvoChange15 {
                observer,
                object,
                key_path: key_path.to_string(),
                kind: KvoKind15::Initial,
                old: None,
                new: self.value15(object, key_path),
                context,
            }]);
        }
        Ok(Vec::new())
    }

    pub fn remove_observer15(
        &mut self,
        observer: u64,
        object: u64,
        key_path: &str,
        context: Option<u64>,
    ) -> Result<usize, ObjC15Error> {
        let before = self.observers.len();
        self.observers.retain(|o| {
            !(o.observer == observer
                && o.object == object
                && o.key_path == key_path
                && context.map(|c| c == o.context).unwrap_or(true))
        });
        let removed = before - self.observers.len();
        if removed == 0 {
            return Err(ObjC15Error::UnknownObserver);
        }
        Ok(removed)
    }

    pub fn remove_all_for_observer15(&mut self, observer: u64) -> usize {
        let before = self.observers.len();
        self.observers.retain(|o| o.observer != observer);
        before - self.observers.len()
    }

    pub fn observer_count15(&self) -> usize {
        self.observers.len()
    }

    pub fn add_dependent15(&mut self, object: u64, dependent_key: &str, source_key: &str) {
        self.dependents.push((
            object,
            dependent_key.to_string(),
            source_key.to_string(),
        ));
    }

    fn changes_for(
        &self,
        object: u64,
        key_path: &str,
        old: Option<i64>,
        new: Option<i64>,
    ) -> Vec<KvoChange15> {
        let mut changes = Vec::new();
        for observer in &self.observers {
            if observer.object == object && observer.key_path == key_path && observer.options.prior {
                changes.push(KvoChange15 {
                    observer: observer.observer,
                    object,
                    key_path: key_path.to_string(),
                    kind: KvoKind15::Prior,
                    old: if observer.options.old { old } else { None },
                    new: None,
                    context: observer.context,
                });
            }
        }
        for observer in &self.observers {
            if observer.object == object && observer.key_path == key_path {
                changes.push(KvoChange15 {
                    observer: observer.observer,
                    object,
                    key_path: key_path.to_string(),
                    kind: KvoKind15::Did,
                    old: if observer.options.old { old } else { None },
                    new: if observer.options.new { new } else { None },
                    context: observer.context,
                });
            }
        }
        changes
    }

    fn enqueue_change(&mut self, object: u64, key_path: &str, old: Option<i64>, new: Option<i64>) {
        for change in self.changes_for(object, key_path, old, new) {
            self.queue.push_back(change);
        }
        let dependents: Vec<String> = self
            .dependents
            .iter()
            .filter(|(o, _, source)| *o == object && source == key_path)
            .map(|(_, dependent, _)| dependent.clone())
            .collect();
        for dependent in dependents {
            let dep_old = self.value15(object, &dependent);
            if let Some(new) = new {
                self.values.insert((object, dependent.clone()), new);
            }
            for change in self.changes_for(object, &dependent, dep_old, new) {
                self.queue.push_back(change);
            }
        }
    }

    fn deliver(
        &mut self,
        hook: &mut dyn FnMut(&KvoChange15, &mut Kvo15),
    ) -> Vec<KvoChange15> {
        let mut delivered = Vec::new();
        while let Some(change) = self.queue.pop_front() {
            self.notifying = true;
            hook(&change, self);
            self.notifying = false;
            delivered.push(change);
        }
        delivered
    }

    pub fn set_value15(&mut self, object: u64, key_path: &str, value: i64) -> Vec<KvoChange15> {
        self.set_value_with_hook15(object, key_path, value, &mut |_, _| {})
    }

    pub fn set_value_with_hook15(
        &mut self,
        object: u64,
        key_path: &str,
        value: i64,
        hook: &mut dyn FnMut(&KvoChange15, &mut Kvo15),
    ) -> Vec<KvoChange15> {
        let key = (object, key_path.to_string());
        let old = self.values.get(&key).copied();
        self.values.insert(key.clone(), value);
        if self.manual_counts.get(&key).copied().unwrap_or(0) > 0 {
            return Vec::new();
        }
        self.enqueue_change(object, key_path, old, Some(value));
        if self.notifying {
            return Vec::new();
        }
        self.deliver(hook)
    }

    pub fn will_change15(&mut self, object: u64, key_path: &str) {
        let key = (object, key_path.to_string());
        let count = self.manual_counts.entry(key.clone()).or_insert(0);
        if *count == 0 {
            self.manual_old.insert(key.clone(), self.values.get(&key).copied());
        }
        *count += 1;
    }

    pub fn did_change15(
        &mut self,
        object: u64,
        key_path: &str,
    ) -> Result<Vec<KvoChange15>, ObjC15Error> {
        let key = (object, key_path.to_string());
        let count = self.manual_counts.get(&key).copied().unwrap_or(0);
        if count == 0 {
            return Err(ObjC15Error::DidWithoutWill {
                key_path: key_path.to_string(),
            });
        }
        if count > 1 {
            self.manual_counts.insert(key, count - 1);
            return Ok(Vec::new());
        }
        self.manual_counts.remove(&key);
        let old = self.manual_old.remove(&key).flatten();
        let new = self.values.get(&key).copied();
        self.enqueue_change(object, key_path, old, new);
        Ok(self.deliver(&mut |_, _| {}))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NcNotification15 {
    pub token: u64,
    pub observer: u64,
    pub name: String,
    pub object: Option<u64>,
    pub user_info: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NcPostStyle15 {
    Now,
    Asap,
    Idle,
}

pub const NC_COALESCE_ON_NAME15: u32 = 1;
pub const NC_COALESCE_ON_SENDER15: u32 = 2;

#[derive(Debug, Clone)]
struct NcObserver15 {
    token: u64,
    observer: u64,
    name: Option<String>,
    object: Option<u64>,
    alive: bool,
}

#[derive(Debug, Clone)]
struct PendingNc15 {
    name: String,
    object: Option<u64>,
    user_info: Vec<(String, String)>,
    style: NcPostStyle15,
}

#[derive(Debug, Default)]
pub struct NotificationCenter15 {
    observers: Vec<NcObserver15>,
    pending: Vec<PendingNc15>,
    next_token: u64,
}

impl NotificationCenter15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn add_observer15(
        &mut self,
        observer: u64,
        name: Option<&str>,
        object: Option<u64>,
    ) -> u64 {
        self.next_token += 1;
        let token = self.next_token;
        self.observers.push(NcObserver15 {
            token,
            observer,
            name: name.map(|n| n.to_string()),
            object,
            alive: true,
        });
        token
    }

    pub fn observer_count15(&self) -> usize {
        self.observers.iter().filter(|o| o.alive).count()
    }

    pub fn pending_count15(&self) -> usize {
        self.pending.len()
    }

    fn matching(&self, name: &str, object: Option<u64>) -> Vec<NcObserver15> {
        self.observers
            .iter()
            .filter(|o| {
                o.alive
                    && o.name.as_deref().map(|n| n == name).unwrap_or(true)
                    && o.object.map(|ob| Some(ob) == object).unwrap_or(true)
            })
            .cloned()
            .collect()
    }

    pub fn post15(
        &mut self,
        name: &str,
        object: Option<u64>,
        user_info: Vec<(String, String)>,
    ) -> Vec<NcNotification15> {
        self.post_with_hook15(name, object, user_info, &mut |_, _| {})
    }

    pub fn post_with_hook15(
        &mut self,
        name: &str,
        object: Option<u64>,
        user_info: Vec<(String, String)>,
        hook: &mut dyn FnMut(&NcNotification15, &mut NotificationCenter15),
    ) -> Vec<NcNotification15> {
        let snapshot = self.matching(name, object);
        let mut delivered = Vec::new();
        for observer in snapshot {
            let notification = NcNotification15 {
                token: observer.token,
                observer: observer.observer,
                name: name.to_string(),
                object,
                user_info: user_info.clone(),
            };
            hook(&notification, self);
            delivered.push(notification);
        }
        delivered
    }

    pub fn enqueue15(
        &mut self,
        name: &str,
        object: Option<u64>,
        user_info: Vec<(String, String)>,
        style: NcPostStyle15,
        coalesce_mask: u32,
    ) -> Vec<NcNotification15> {
        if style == NcPostStyle15::Now {
            return self.post15(name, object, user_info);
        }
        if coalesce_mask != 0 {
            self.pending.retain(|p| {
                let name_match = coalesce_mask & NC_COALESCE_ON_NAME15 == 0 || p.name == name;
                let sender_match =
                    coalesce_mask & NC_COALESCE_ON_SENDER15 == 0 || p.object == object;
                !(name_match && sender_match)
            });
        }
        self.pending.push(PendingNc15 {
            name: name.to_string(),
            object,
            user_info,
            style,
        });
        Vec::new()
    }

    pub fn pump15(&mut self, style: NcPostStyle15) -> Vec<NcNotification15> {
        let mut ready = Vec::new();
        let mut rest = Vec::new();
        for entry in self.pending.drain(..) {
            let due = match style {
                NcPostStyle15::Now => entry.style == NcPostStyle15::Now,
                NcPostStyle15::Asap => entry.style == NcPostStyle15::Asap,
                NcPostStyle15::Idle => true,
            };
            if due {
                ready.push(entry);
            } else {
                rest.push(entry);
            }
        }
        self.pending = rest;
        let mut delivered = Vec::new();
        for entry in ready {
            delivered.extend(self.post15(&entry.name, entry.object, entry.user_info));
        }
        delivered
    }

    pub fn remove_token15(&mut self, token: u64) -> bool {
        let before = self.observers.len();
        self.observers.retain(|o| o.token != token);
        self.observers.len() != before
    }

    pub fn remove_observer15(
        &mut self,
        observer: u64,
        name: Option<&str>,
        object: Option<u64>,
    ) -> usize {
        let before = self.observers.len();
        self.observers.retain(|o| {
            let name_match = name.map(|n| o.name.as_deref() == Some(n)).unwrap_or(true);
            let object_match = object.map(|ob| o.object == Some(ob)).unwrap_or(true);
            !(o.observer == observer && name_match && object_match)
        });
        before - self.observers.len()
    }

    pub fn observer_deallocated15(&mut self, observer: u64) -> usize {
        let mut count = 0;
        for entry in &mut self.observers {
            if entry.observer == observer && entry.alive {
                entry.alive = false;
                count += 1;
            }
        }
        count
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind15 {
    Value,
    ByRef,
    Weak,
}

#[derive(Debug, Clone)]
struct Capture15 {
    name: String,
    kind: CaptureKind15,
    value: i64,
    cell: Option<u64>,
    object: Option<u64>,
}

#[derive(Debug, Clone)]
struct ByRefCell15 {
    value: i64,
    heap: bool,
    refcount: usize,
}

#[derive(Debug, Clone)]
struct Block15 {
    captures: Vec<Capture15>,
    heap: bool,
    refcount: usize,
    disposed: bool,
    arg_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockInvoke15 {
    pub values: Vec<(String, i64)>,
    pub arg_sum: i64,
}

#[derive(Debug, Default)]
pub struct BlockRuntime15 {
    blocks: HashMap<u64, Block15>,
    cells: HashMap<u64, ByRefCell15>,
    live_objects: HashSet<u64>,
    next_block: u64,
    next_cell: u64,
    dispose_log: Vec<String>,
}

impl BlockRuntime15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn declare_object15(&mut self, id: u64) {
        self.live_objects.insert(id);
    }

    pub fn kill_object15(&mut self, id: u64) {
        self.live_objects.remove(&id);
    }

    pub fn make_stack_block15(
        &mut self,
        arg_count: usize,
        captures: Vec<(String, CaptureKind15, i64)>,
    ) -> u64 {
        let mut built = Vec::new();
        for (name, kind, value) in captures {
            let capture = match kind {
                CaptureKind15::Value => Capture15 {
                    name,
                    kind,
                    value,
                    cell: None,
                    object: None,
                },
                CaptureKind15::ByRef => {
                    self.next_cell += 1;
                    let cell = self.next_cell;
                    self.cells.insert(
                        cell,
                        ByRefCell15 {
                            value,
                            heap: false,
                            refcount: 1,
                        },
                    );
                    Capture15 {
                        name,
                        kind,
                        value: 0,
                        cell: Some(cell),
                        object: None,
                    }
                }
                CaptureKind15::Weak => Capture15 {
                    name,
                    kind,
                    value: 0,
                    cell: None,
                    object: Some(value as u64),
                },
            };
            built.push(capture);
        }
        self.next_block += 1;
        let id = self.next_block;
        self.blocks.insert(
            id,
            Block15 {
                captures: built,
                heap: false,
                refcount: 1,
                disposed: false,
                arg_count,
            },
        );
        id
    }

    pub fn copy_block15(&mut self, id: u64) -> Result<u64, ObjC15Error> {
        let block = self
            .blocks
            .get(&id)
            .ok_or(ObjC15Error::UnknownBlock { id })?
            .clone();
        if block.disposed {
            return Err(ObjC15Error::DisposedBlock { id });
        }
        if block.heap {
            self.blocks.get_mut(&id).expect("checked").refcount += 1;
            return Ok(id);
        }
        let mut captures = block.captures.clone();
        for capture in &mut captures {
            if let Some(cell_id) = capture.cell {
                let cell = self.cells.get_mut(&cell_id).expect("cell exists");
                if !cell.heap {
                    cell.heap = true;
                } else {
                    cell.refcount += 1;
                }
            }
        }
        self.next_block += 1;
        let new_id = self.next_block;
        self.blocks.insert(
            new_id,
            Block15 {
                captures,
                heap: true,
                refcount: 1,
                disposed: false,
                arg_count: block.arg_count,
            },
        );
        Ok(new_id)
    }

    pub fn release_block15(&mut self, id: u64) -> Result<(), ObjC15Error> {
        let block = self
            .blocks
            .get(&id)
            .ok_or(ObjC15Error::UnknownBlock { id })?
            .clone();
        if block.disposed {
            return Err(ObjC15Error::DisposedBlock { id });
        }
        if !block.heap {
            return Ok(());
        }
        let entry = self.blocks.get_mut(&id).expect("checked");
        entry.refcount -= 1;
        if entry.refcount > 0 {
            return Ok(());
        }
        entry.disposed = true;
        for capture in block.captures.iter().rev() {
            self.dispose_log.push(capture.name.clone());
            if let Some(cell_id) = capture.cell {
                if let Some(cell) = self.cells.get_mut(&cell_id) {
                    cell.refcount = cell.refcount.saturating_sub(1);
                }
            }
        }
        Ok(())
    }

    pub fn block_refcount15(&self, id: u64) -> Option<usize> {
        self.blocks.get(&id).map(|b| b.refcount)
    }

    pub fn is_heap_block15(&self, id: u64) -> bool {
        self.blocks.get(&id).map(|b| b.heap).unwrap_or(false)
    }

    pub fn dispose_log15(&self) -> &[String] {
        &self.dispose_log
    }

    pub fn set_byref15(
        &mut self,
        block: u64,
        capture_name: &str,
        value: i64,
    ) -> Result<(), ObjC15Error> {
        let cell_id = self
            .blocks
            .get(&block)
            .ok_or(ObjC15Error::UnknownBlock { id: block })?
            .captures
            .iter()
            .find(|c| c.name == capture_name)
            .and_then(|c| c.cell)
            .ok_or_else(|| ObjC15Error::UnknownCapture {
                name: capture_name.to_string(),
            })?;
        self.cells.get_mut(&cell_id).expect("cell exists").value = value;
        Ok(())
    }

    pub fn invoke15(&self, id: u64, args: &[i64]) -> Result<BlockInvoke15, ObjC15Error> {
        let block = self
            .blocks
            .get(&id)
            .ok_or(ObjC15Error::UnknownBlock { id })?;
        if block.disposed {
            return Err(ObjC15Error::DisposedBlock { id });
        }
        if args.len() != block.arg_count {
            return Err(ObjC15Error::ArgCountMismatch {
                expected: block.arg_count,
                got: args.len(),
            });
        }
        let values = block
            .captures
            .iter()
            .map(|capture| {
                let value = match capture.kind {
                    CaptureKind15::Value => capture.value,
                    CaptureKind15::ByRef => capture
                        .cell
                        .and_then(|cell| self.cells.get(&cell))
                        .map(|cell| cell.value)
                        .unwrap_or(0),
                    CaptureKind15::Weak => capture
                        .object
                        .filter(|object| self.live_objects.contains(object))
                        .map(|object| object as i64)
                        .unwrap_or(0),
                };
                (capture.name.clone(), value)
            })
            .collect();
        Ok(BlockInvoke15 {
            values,
            arg_sum: args.iter().sum(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object_property(name: &str, ownership: Ownership15) -> PropertyDescriptor15 {
        let mut descriptor = PropertyDescriptor15::new15(name, PropertyKind15::Object);
        descriptor.ownership = ownership;
        descriptor
    }

    #[test]
    fn synthesis_computes_aligned_ivar_offsets() {
        let layout = PropertySynthesis15::synthesize15(
            "Widget",
            16,
            vec![
                PropertyDescriptor15::new15("enabled", PropertyKind15::Bool),
                PropertyDescriptor15::new15("count", PropertyKind15::Int64),
                PropertyDescriptor15::new15("ratio", PropertyKind15::Double),
                PropertyDescriptor15::new15("tag", PropertyKind15::Int32),
            ],
        )
        .unwrap();
        let offsets: Vec<usize> = layout
            .properties
            .iter()
            .map(|p| p.ivar_offset.unwrap())
            .collect();
        assert_eq!(offsets, vec![16, 24, 32, 40]);
        assert_eq!(layout.instance_size, 48);
        assert_eq!(layout.properties[1].getter.as_deref(), Some("count"));
        assert_eq!(layout.properties[1].setter.as_deref(), Some("setCount:"));
        assert_eq!(layout.properties[1].ivar_name.as_deref(), Some("_count"));
    }

    #[test]
    fn synthesis_readonly_dynamic_and_custom_accessors() {
        let mut readonly = PropertyDescriptor15::new15("name", PropertyKind15::Object);
        readonly.readonly = true;
        let mut dynamic = PropertyDescriptor15::new15("computed", PropertyKind15::Int64);
        dynamic.dynamic = true;
        let mut custom = PropertyDescriptor15::new15("title", PropertyKind15::Object);
        custom.custom_getter = Some("displayTitle".to_string());
        custom.custom_setter = Some("applyTitle:".to_string());
        custom.ivar_name = Some("_titleStorage".to_string());
        let layout = PropertySynthesis15::synthesize15("Doc", 8, vec![readonly, dynamic, custom]).unwrap();
        assert_eq!(layout.properties[0].setter, None);
        assert_eq!(layout.properties[1].ivar_offset, None);
        assert_eq!(layout.properties[1].getter, None);
        assert_eq!(layout.properties[2].getter.as_deref(), Some("displayTitle"));
        assert_eq!(layout.properties[2].setter.as_deref(), Some("applyTitle:"));
        assert_eq!(layout.properties[2].ivar_name.as_deref(), Some("_titleStorage"));
    }

    #[test]
    fn synthesis_rejects_duplicates_collisions_and_bad_setters() {
        let dup = PropertySynthesis15::synthesize15(
            "A",
            0,
            vec![
                PropertyDescriptor15::new15("x", PropertyKind15::Int64),
                PropertyDescriptor15::new15("x", PropertyKind15::Int64),
            ],
        );
        assert_eq!(dup, Err(ObjC15Error::DuplicateProperty { name: "x".to_string() }));
        let mut a = PropertyDescriptor15::new15("a", PropertyKind15::Int64);
        a.ivar_name = Some("_shared".to_string());
        let mut b = PropertyDescriptor15::new15("b", PropertyKind15::Int64);
        b.ivar_name = Some("_shared".to_string());
        assert_eq!(
            PropertySynthesis15::synthesize15("A", 0, vec![a, b]),
            Err(ObjC15Error::IvarCollision { name: "_shared".to_string() })
        );
        let mut ro = PropertyDescriptor15::new15("r", PropertyKind15::Int64);
        ro.readonly = true;
        ro.custom_setter = Some("setR:".to_string());
        assert_eq!(
            PropertySynthesis15::synthesize15("A", 0, vec![ro]),
            Err(ObjC15Error::CustomSetterOnReadonly { name: "r".to_string() })
        );
    }

    #[test]
    fn relayout_shifts_ivars_when_superclass_grows() {
        let mut layout = PropertySynthesis15::synthesize15(
            "Sub",
            16,
            vec![
                PropertyDescriptor15::new15("flag", PropertyKind15::Bool),
                PropertyDescriptor15::new15("value", PropertyKind15::Int64),
            ],
        )
        .unwrap();
        let shifts = PropertySynthesis15::relayout15(&mut layout, 24);
        assert_eq!(
            shifts,
            vec![
                IvarShift15 { ivar_name: "_flag".to_string(), old_offset: 16, new_offset: 24 },
                IvarShift15 { ivar_name: "_value".to_string(), old_offset: 24, new_offset: 32 },
            ]
        );
        assert_eq!(layout.instance_size, 40);
    }

    fn instance_with(ownership: Ownership15) -> PropertyInstance15 {
        let layout = PropertySynthesis15::synthesize15(
            "Holder",
            8,
            vec![object_property("item", ownership)],
        )
        .unwrap();
        PropertyInstance15::new15(layout)
    }

    #[test]
    fn retain_setter_keeps_value_alive_after_external_release() {
        let mut instance = instance_with(Ownership15::Retain);
        instance.declare_object15(7, "payload");
        instance.setter15("item", StoredValue15::Object { id: 7 }).unwrap();
        assert_eq!(instance.retain_count15(7), 2);
        instance.release_external15(7).unwrap();
        assert!(instance.alive15(7));
        assert_eq!(instance.getter15("item").unwrap(), Some(StoredValue15::Object { id: 7 }));
        instance.setter15("item", StoredValue15::Object { id: 7 }).unwrap();
        assert_eq!(instance.retain_count15(7), 1);
    }

    #[test]
    fn copy_setter_snapshots_payload() {
        let mut instance = instance_with(Ownership15::Copy);
        instance.declare_object15(7, "original");
        instance.setter15("item", StoredValue15::Object { id: 7 }).unwrap();
        let stored = instance.getter15("item").unwrap().unwrap();
        let StoredValue15::Object { id: copy_id } = stored else {
            panic!("expected object");
        };
        assert_ne!(copy_id, 7);
        instance.mutate_object15(7, "changed").unwrap();
        assert_eq!(instance.object_payload15(copy_id), Some("original"));
        instance.release_external15(7).unwrap();
        assert_eq!(instance.object_payload15(copy_id), Some("original"));
    }

    #[test]
    fn weak_zeroes_and_assign_dangles_after_death() {
        let mut weak = instance_with(Ownership15::Weak);
        weak.declare_object15(7, "p");
        weak.setter15("item", StoredValue15::Object { id: 7 }).unwrap();
        weak.release_external15(7).unwrap();
        assert_eq!(weak.getter15("item").unwrap(), None);

        let mut assign = instance_with(Ownership15::Assign);
        assign.declare_object15(7, "p");
        assign.setter15("item", StoredValue15::Object { id: 7 }).unwrap();
        assign.release_external15(7).unwrap();
        assert_eq!(
            assign.getter15("item"),
            Err(ObjC15Error::DanglingAssign { name: "item".to_string() })
        );
    }

    #[test]
    fn accessors_enforce_readonly_dynamic_and_types() {
        let mut readonly = PropertyDescriptor15::new15("name", PropertyKind15::Object);
        readonly.readonly = true;
        let mut dynamic = PropertyDescriptor15::new15("computed", PropertyKind15::Int64);
        dynamic.dynamic = true;
        let layout = PropertySynthesis15::synthesize15(
            "Doc",
            8,
            vec![
                readonly,
                dynamic,
                PropertyDescriptor15::new15("count", PropertyKind15::Int64),
            ],
        )
        .unwrap();
        let mut instance = PropertyInstance15::new15(layout);
        assert_eq!(
            instance.setter15("name", StoredValue15::Object { id: 1 }),
            Err(ObjC15Error::ReadonlyProperty { name: "name".to_string() })
        );
        assert_eq!(
            instance.getter15("computed"),
            Err(ObjC15Error::DynamicNoAccessor { name: "computed".to_string() })
        );
        assert_eq!(
            instance.setter15("count", StoredValue15::Object { id: 1 }),
            Err(ObjC15Error::TypeMismatch { name: "count".to_string() })
        );
        assert_eq!(
            instance.getter15("missing"),
            Err(ObjC15Error::UnknownProperty { name: "missing".to_string() })
        );
        instance.setter15("count", StoredValue15::Scalar(41)).unwrap();
        assert_eq!(instance.getter15("count").unwrap(), Some(StoredValue15::Scalar(41)));
    }

    #[test]
    fn atomic_accessors_count_lock_acquisitions() {
        let mut atomic = PropertyDescriptor15::new15("a", PropertyKind15::Int64);
        atomic.atomic = true;
        let mut nonatomic = PropertyDescriptor15::new15("b", PropertyKind15::Int64);
        nonatomic.atomic = false;
        let layout = PropertySynthesis15::synthesize15("Locks", 8, vec![atomic, nonatomic]).unwrap();
        let mut instance = PropertyInstance15::new15(layout);
        instance.setter15("a", StoredValue15::Scalar(1)).unwrap();
        instance.getter15("a").unwrap();
        instance.setter15("b", StoredValue15::Scalar(2)).unwrap();
        instance.getter15("b").unwrap();
        assert_eq!(instance.atomic_locks15(), 2);
    }

    fn kvo_with_observer(options: KvoOptions15) -> Kvo15 {
        let mut kvo = Kvo15::new15();
        kvo.add_observer15(1, 10, "count", options, 42).unwrap();
        kvo
    }

    #[test]
    fn kvo_did_change_carries_old_and_new_per_options() {
        let mut kvo = kvo_with_observer(KvoOptions15 { new: true, old: true, initial: false, prior: false });
        kvo.set_value15(10, "count", 5);
        let changes = kvo.set_value15(10, "count", 9);
        assert_eq!(changes.len(), 1);
        assert_eq!(
            (changes[0].kind, changes[0].old, changes[0].new, changes[0].context),
            (KvoKind15::Did, Some(5), Some(9), 42)
        );
        let mut kvo = kvo_with_observer(KvoOptions15 { new: true, old: false, initial: false, prior: false });
        let changes = kvo.set_value15(10, "count", 3);
        assert_eq!((changes[0].old, changes[0].new), (None, Some(3)));
    }

    #[test]
    fn kvo_prior_notification_precedes_did_change() {
        let mut kvo = kvo_with_observer(KvoOptions15 { new: true, old: true, initial: false, prior: true });
        kvo.set_value15(10, "count", 1);
        let changes = kvo.set_value15(10, "count", 2);
        assert_eq!(changes.len(), 2);
        assert_eq!((changes[0].kind, changes[0].old, changes[0].new), (KvoKind15::Prior, Some(1), None));
        assert_eq!(changes[1].kind, KvoKind15::Did);
    }

    #[test]
    fn kvo_initial_notification_fires_on_registration() {
        let mut kvo = Kvo15::new15();
        kvo.set_value15(10, "count", 77);
        let changes = kvo
            .add_observer15(1, 10, "count", KvoOptions15 { new: true, old: false, initial: true, prior: false }, 0)
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!((changes[0].kind, changes[0].new), (KvoKind15::Initial, Some(77)));
    }

    #[test]
    fn kvo_dependent_keys_notify_after_their_source() {
        let mut kvo = Kvo15::new15();
        let options = KvoOptions15 { new: true, old: true, initial: false, prior: false };
        kvo.add_observer15(1, 10, "first", options, 0).unwrap();
        kvo.add_observer15(2, 10, "full", options, 0).unwrap();
        kvo.add_dependent15(10, "full", "first");
        let changes = kvo.set_value15(10, "first", 5);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].key_path, "first");
        assert_eq!((changes[1].key_path.as_str(), changes[1].new), ("full", Some(5)));
        assert_eq!(kvo.value15(10, "full"), Some(5));
    }

    #[test]
    fn kvo_manual_will_did_brackets_one_notification() {
        let mut kvo = kvo_with_observer(KvoOptions15 { new: true, old: true, initial: false, prior: false });
        kvo.set_value15(10, "count", 1);
        kvo.will_change15(10, "count");
        kvo.will_change15(10, "count");
        assert!(kvo.set_value15(10, "count", 4).is_empty());
        assert!(kvo.did_change15(10, "count").unwrap().is_empty());
        let changes = kvo.did_change15(10, "count").unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!((changes[0].old, changes[0].new), (Some(1), Some(4)));
        assert_eq!(
            kvo.did_change15(10, "count"),
            Err(ObjC15Error::DidWithoutWill { key_path: "count".to_string() })
        );
    }

    #[test]
    fn kvo_changes_raised_inside_notification_queue_behind_it() {
        let mut kvo = Kvo15::new15();
        let options = KvoOptions15 { new: true, old: false, initial: false, prior: false };
        kvo.add_observer15(1, 10, "a", options, 0).unwrap();
        kvo.add_observer15(2, 10, "b", options, 0).unwrap();
        let mut fired = false;
        let changes = kvo.set_value_with_hook15(10, "a", 1, &mut |change, kvo| {
            if change.key_path == "a" && !fired {
                fired = true;
                let inner = kvo.set_value15(10, "b", 2);
                assert!(inner.is_empty());
            }
        });
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].key_path, "a");
        assert_eq!(changes[1].key_path, "b");
    }

    #[test]
    fn kvo_removal_by_context_and_by_observer() {
        let mut kvo = Kvo15::new15();
        let options = KvoOptions15 { new: true, old: false, initial: false, prior: false };
        kvo.add_observer15(1, 10, "count", options, 1).unwrap();
        kvo.add_observer15(1, 10, "count", options, 2).unwrap();
        assert_eq!(kvo.add_observer15(1, 10, "count", options, 1), Err(ObjC15Error::DuplicateObserver));
        assert_eq!(kvo.remove_observer15(1, 10, "count", Some(1)).unwrap(), 1);
        assert_eq!(kvo.remove_observer15(1, 10, "count", Some(9)), Err(ObjC15Error::UnknownObserver));
        let changes = kvo.set_value15(10, "count", 3);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].context, 2);
        assert_eq!(kvo.remove_all_for_observer15(1), 1);
        assert_eq!(kvo.observer_count15(), 0);
    }

    #[test]
    fn notification_center_filters_by_name_and_object() {
        let mut center = NotificationCenter15::new15();
        center.add_observer15(1, Some("Saved"), Some(10));
        center.add_observer15(2, Some("Saved"), None);
        center.add_observer15(3, None, None);
        center.add_observer15(4, Some("Loaded"), None);
        let delivered = center.post15("Saved", Some(10), vec![("id".to_string(), "9".to_string())]);
        let observers: Vec<u64> = delivered.iter().map(|n| n.observer).collect();
        assert_eq!(observers, vec![1, 2, 3]);
        assert_eq!(delivered[0].user_info, vec![("id".to_string(), "9".to_string())]);
        let delivered = center.post15("Saved", Some(11), Vec::new());
        let observers: Vec<u64> = delivered.iter().map(|n| n.observer).collect();
        assert_eq!(observers, vec![2, 3]);
    }

    #[test]
    fn notification_center_duplicate_registrations_deliver_twice() {
        let mut center = NotificationCenter15::new15();
        let a = center.add_observer15(1, Some("Ping"), None);
        let b = center.add_observer15(1, Some("Ping"), None);
        assert_ne!(a, b);
        let delivered = center.post15("Ping", None, Vec::new());
        assert_eq!(delivered.len(), 2);
        assert!(center.remove_token15(a));
        assert_eq!(center.post15("Ping", None, Vec::new()).len(), 1);
        assert!(!center.remove_token15(a));
    }

    #[test]
    fn notification_center_post_uses_a_snapshot() {
        let mut center = NotificationCenter15::new15();
        center.add_observer15(1, Some("Tick"), None);
        let second = center.add_observer15(2, Some("Tick"), None);
        let delivered = center.post_with_hook15("Tick", None, Vec::new(), &mut |n, center| {
            if n.observer == 1 {
                center.remove_token15(second);
            }
        });
        assert_eq!(delivered.len(), 2);
        assert_eq!(center.post15("Tick", None, Vec::new()).len(), 1);
    }

    #[test]
    fn notification_center_removal_filters_and_deallocation() {
        let mut center = NotificationCenter15::new15();
        center.add_observer15(1, Some("A"), Some(10));
        center.add_observer15(1, Some("B"), Some(10));
        center.add_observer15(1, Some("A"), Some(11));
        center.add_observer15(2, Some("A"), None);
        assert_eq!(center.remove_observer15(1, Some("A"), Some(10)), 1);
        assert_eq!(center.remove_observer15(1, None, None), 2);
        assert_eq!(center.observer_deallocated15(2), 1);
        assert_eq!(center.observer_count15(), 0);
        assert!(center.post15("A", Some(10), Vec::new()).is_empty());
    }

    #[test]
    fn notification_queue_coalesces_and_pumps_by_style() {
        let mut center = NotificationCenter15::new15();
        center.add_observer15(1, Some("Sync"), None);
        center.add_observer15(2, Some("Flush"), None);
        center.enqueue15("Sync", Some(1), vec![("v".to_string(), "1".to_string())], NcPostStyle15::Asap, NC_COALESCE_ON_NAME15);
        center.enqueue15("Sync", Some(2), vec![("v".to_string(), "2".to_string())], NcPostStyle15::Asap, NC_COALESCE_ON_NAME15);
        center.enqueue15("Flush", None, Vec::new(), NcPostStyle15::Idle, 0);
        assert_eq!(center.pending_count15(), 2);
        let delivered = center.pump15(NcPostStyle15::Asap);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].user_info, vec![("v".to_string(), "2".to_string())]);
        assert_eq!(delivered[0].object, Some(2));
        let delivered = center.pump15(NcPostStyle15::Idle);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].name, "Flush");
    }

    #[test]
    fn notification_queue_drops_removed_observers_at_delivery() {
        let mut center = NotificationCenter15::new15();
        let token = center.add_observer15(1, Some("Later"), None);
        center.enqueue15("Later", None, Vec::new(), NcPostStyle15::Asap, 0);
        center.remove_token15(token);
        assert!(center.pump15(NcPostStyle15::Asap).is_empty());
        let delivered = center.enqueue15("Later", None, Vec::new(), NcPostStyle15::Now, 0);
        assert!(delivered.is_empty());
    }

    #[test]
    fn block_copy_moves_byref_into_a_shared_heap_cell() {
        let mut runtime = BlockRuntime15::new15();
        let stack = runtime.make_stack_block15(
            1,
            vec![
                ("counter".to_string(), CaptureKind15::ByRef, 10),
                ("factor".to_string(), CaptureKind15::Value, 3),
            ],
        );
        let heap = runtime.copy_block15(stack).unwrap();
        assert!(runtime.is_heap_block15(heap));
        runtime.set_byref15(heap, "counter", 42).unwrap();
        let invoked = runtime.invoke15(stack, &[5]).unwrap();
        assert_eq!(invoked.values, vec![("counter".to_string(), 42), ("factor".to_string(), 3)]);
        assert_eq!(invoked.arg_sum, 5);
        let heap2 = runtime.copy_block15(stack).unwrap();
        runtime.set_byref15(heap2, "counter", 7).unwrap();
        let invoked = runtime.invoke15(heap, &[0]).unwrap();
        assert_eq!(invoked.values[0].1, 7);
    }

    #[test]
    fn block_heap_copy_and_release_balance_refcounts() {
        let mut runtime = BlockRuntime15::new15();
        let stack = runtime.make_stack_block15(0, vec![("x".to_string(), CaptureKind15::Value, 1)]);
        let heap = runtime.copy_block15(stack).unwrap();
        assert_eq!(runtime.copy_block15(heap).unwrap(), heap);
        assert_eq!(runtime.block_refcount15(heap), Some(2));
        runtime.release_block15(heap).unwrap();
        assert_eq!(runtime.block_refcount15(heap), Some(1));
        runtime.invoke15(heap, &[]).unwrap();
        runtime.release_block15(heap).unwrap();
        assert_eq!(runtime.invoke15(heap, &[]), Err(ObjC15Error::DisposedBlock { id: heap }));
        assert_eq!(runtime.release_block15(heap), Err(ObjC15Error::DisposedBlock { id: heap }));
    }

    #[test]
    fn block_dispose_runs_captures_in_reverse_order() {
        let mut runtime = BlockRuntime15::new15();
        let stack = runtime.make_stack_block15(
            0,
            vec![
                ("first".to_string(), CaptureKind15::Value, 1),
                ("second".to_string(), CaptureKind15::ByRef, 2),
                ("third".to_string(), CaptureKind15::Value, 3),
            ],
        );
        let heap = runtime.copy_block15(stack).unwrap();
        runtime.release_block15(heap).unwrap();
        assert_eq!(runtime.dispose_log15(), ["third", "second", "first"]);
    }

    #[test]
    fn block_weak_capture_zeroes_and_stack_release_is_a_noop() {
        let mut runtime = BlockRuntime15::new15();
        runtime.declare_object15(9);
        let stack = runtime.make_stack_block15(0, vec![("owner".to_string(), CaptureKind15::Weak, 9)]);
        runtime.release_block15(stack).unwrap();
        let invoked = runtime.invoke15(stack, &[]).unwrap();
        assert_eq!(invoked.values, vec![("owner".to_string(), 9)]);
        runtime.kill_object15(9);
        let invoked = runtime.invoke15(stack, &[]).unwrap();
        assert_eq!(invoked.values, vec![("owner".to_string(), 0)]);
    }

    #[test]
    fn block_invoke_validates_argument_count() {
        let mut runtime = BlockRuntime15::new15();
        let stack = runtime.make_stack_block15(2, Vec::new());
        assert_eq!(
            runtime.invoke15(stack, &[1]),
            Err(ObjC15Error::ArgCountMismatch { expected: 2, got: 1 })
        );
        assert_eq!(runtime.invoke15(stack, &[1, 2]).unwrap().arg_sum, 3);
        assert_eq!(runtime.copy_block15(999), Err(ObjC15Error::UnknownBlock { id: 999 }));
        assert_eq!(
            runtime.set_byref15(stack, "nope", 1),
            Err(ObjC15Error::UnknownCapture { name: "nope".to_string() })
        );
    }
}
