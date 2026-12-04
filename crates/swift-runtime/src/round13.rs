//! Round 13: existential storage and projection, nested generic metadata
//! instantiation, resilient class field offsets, async frame layout.

use std::collections::HashMap;

// ---------- Existential storage and projection ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolConstraint13 {
    /// `any P`: 3-word value buffer, metadata, one witness word per protocol.
    Opaque,
    /// `any P` where P is class-constrained: one reference word, no buffer.
    ClassConstrained,
    /// `any Error`: a boxed error reference.
    Error,
}

#[derive(Debug, Clone)]
pub struct ValueDesc13 {
    pub name: String,
    pub size: usize,
    pub alignment: usize,
    pub is_class_ref: bool,
}

impl ValueDesc13 {
    pub fn new13(name: &str, size: usize, alignment: usize) -> Self {
        Self {
            name: name.to_string(),
            size,
            alignment,
            is_class_ref: false,
        }
    }

    pub fn class_ref13(name: &str) -> Self {
        Self {
            name: name.to_string(),
            size: 8,
            alignment: 8,
            is_class_ref: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageDecision13 {
    Inline,
    Boxed,
    ClassRef,
    ErrorBox,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerLayout13 {
    pub storage: StorageDecision13,
    pub buffer_words: usize,
    pub witness_words: usize,
    pub total_size: usize,
    pub alignment: usize,
    /// Byte offset of the value (or box pointer) inside the container.
    pub value_offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExistentialError13 {
    NotClassRef(String),
    BadAlignment(usize),
}

pub const EXISTENTIAL_BUFFER_WORDS_13: usize = 3;
pub const EXISTENTIAL_BUFFER_BYTES_13: usize = EXISTENTIAL_BUFFER_WORDS_13 * 8;

/// Decide how a value lives inside an existential container and lay the
/// container out. Opaque existentials store small, suitably aligned
/// values inline in the 3-word buffer and box the rest; class-constrained
/// existentials hold the reference directly; `any Error` holds a box.
pub fn container_layout13(
    constraint: ProtocolConstraint13,
    protocols: &[&str],
    value: &ValueDesc13,
) -> Result<ContainerLayout13, ExistentialError13> {
    if value.alignment == 0 || !value.alignment.is_power_of_two() {
        return Err(ExistentialError13::BadAlignment(value.alignment));
    }
    let witness_words = protocols.len();
    let (storage, buffer_words) = match constraint {
        ProtocolConstraint13::ClassConstrained => {
            if !value.is_class_ref {
                return Err(ExistentialError13::NotClassRef(value.name.clone()));
            }
            (StorageDecision13::ClassRef, 1)
        }
        ProtocolConstraint13::Error => (StorageDecision13::ErrorBox, 1),
        ProtocolConstraint13::Opaque => {
            if value.size <= EXISTENTIAL_BUFFER_BYTES_13 && value.alignment <= 8 {
                (StorageDecision13::Inline, EXISTENTIAL_BUFFER_WORDS_13)
            } else {
                (StorageDecision13::Boxed, EXISTENTIAL_BUFFER_WORDS_13)
            }
        }
    };
    let total_size = (buffer_words + 1 + witness_words) * 8;
    Ok(ContainerLayout13 {
        storage,
        buffer_words,
        witness_words,
        total_size,
        alignment: 8,
        value_offset: 0,
    })
}

/// A projection opened on a container: valid only while the container's
/// generation stands. Assignment and destruction bump the generation,
/// which is how the runtime keeps a projected address from outliving the
/// value it points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Projection13 {
    pub generation: u64,
    pub storage: StorageDecision13,
    pub offset: usize,
    pub stable_across_copy: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContainerStats13 {
    pub witness_copies: u64,
    pub box_retains: u64,
    pub promotions: u64,
    pub demotions: u64,
    pub destroys: u64,
}

#[derive(Debug, Clone)]
pub struct ExistentialContainer13 {
    pub constraint: ProtocolConstraint13,
    pub protocols: Vec<String>,
    pub value: ValueDesc13,
    pub layout: ContainerLayout13,
    pub box_id: Option<u64>,
    generation: u64,
    alive: bool,
    pub stats: ContainerStats13,
}

impl ExistentialContainer13 {
    pub fn new13(
        constraint: ProtocolConstraint13,
        protocols: &[&str],
        value: ValueDesc13,
        box_id: u64,
    ) -> Result<Self, ExistentialError13> {
        let layout = container_layout13(constraint, protocols, &value)?;
        let box_id = match layout.storage {
            StorageDecision13::Boxed | StorageDecision13::ErrorBox => Some(box_id),
            _ => None,
        };
        Ok(Self {
            constraint,
            protocols: protocols.iter().map(|p| p.to_string()).collect(),
            value,
            layout,
            box_id,
            generation: 1,
            alive: true,
            stats: ContainerStats13::default(),
        })
    }

    pub fn storage13(&self) -> StorageDecision13 {
        self.layout.storage
    }

    pub fn open13(&self) -> Projection13 {
        Projection13 {
            generation: self.generation,
            storage: self.layout.storage,
            offset: self.layout.value_offset,
            stable_across_copy: matches!(
                self.layout.storage,
                StorageDecision13::Boxed | StorageDecision13::ErrorBox
            ),
        }
    }

    pub fn projection_valid13(&self, projection: &Projection13) -> bool {
        self.alive && projection.generation == self.generation
    }

    /// Assign a new value: the old value is destroyed, outstanding
    /// projections die with the generation bump, and storage transitions
    /// (inline to boxed promotion, boxed to inline demotion) are counted.
    pub fn assign13(
        &mut self,
        value: ValueDesc13,
        box_id: u64,
    ) -> Result<StorageDecision13, ExistentialError13> {
        let protocols: Vec<&str> = self.protocols.iter().map(|p| p.as_str()).collect();
        let layout = container_layout13(self.constraint, &protocols, &value)?;
        match (self.layout.storage, layout.storage) {
            (StorageDecision13::Inline, StorageDecision13::Boxed) => {
                self.stats.promotions += 1;
            }
            (StorageDecision13::Boxed, StorageDecision13::Inline) => {
                self.stats.demotions += 1;
            }
            _ => {}
        }
        self.stats.destroys += 1;
        self.box_id = match layout.storage {
            StorageDecision13::Boxed | StorageDecision13::ErrorBox => Some(box_id),
            _ => None,
        };
        self.value = value;
        self.layout = layout;
        self.generation += 1;
        self.alive = true;
        Ok(self.layout.storage)
    }

    /// Copy the container: inline values copy through the witness table,
    /// boxed values retain the shared box.
    pub fn copy13(&mut self) -> ExistentialContainer13 {
        match self.layout.storage {
            StorageDecision13::Inline => self.stats.witness_copies += 1,
            StorageDecision13::Boxed | StorageDecision13::ErrorBox => {
                self.stats.box_retains += 1;
            }
            StorageDecision13::ClassRef => self.stats.box_retains += 1,
        }
        self.clone()
    }

    pub fn destroy13(&mut self) {
        if self.alive {
            self.stats.destroys += 1;
        }
        self.alive = false;
        self.generation += 1;
    }
}

// ---------- Nested generic metadata instantiation ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr13 {
    Nominal { name: String, args: Vec<TypeExpr13> },
    Tuple(Vec<TypeExpr13>),
    Optional(Box<TypeExpr13>),
    Array(Box<TypeExpr13>),
    Dictionary(Box<TypeExpr13>, Box<TypeExpr13>),
    Function { args: Vec<TypeExpr13>, ret: Box<TypeExpr13> },
    Param(String),
}

impl TypeExpr13 {
    pub fn nominal13(name: &str, args: Vec<TypeExpr13>) -> Self {
        TypeExpr13::Nominal {
            name: name.to_string(),
            args,
        }
    }

    pub fn plain13(name: &str) -> Self {
        Self::nominal13(name, Vec::new())
    }
}

/// Canonical key for a type expression, shaped like a mangled name.
pub fn canonical13(expr: &TypeExpr13) -> String {
    match expr {
        TypeExpr13::Nominal { name, args } => {
            if args.is_empty() {
                name.clone()
            } else {
                let inner: Vec<String> = args.iter().map(canonical13).collect();
                format!("{name}<{}>", inner.join(","))
            }
        }
        TypeExpr13::Tuple(items) => {
            let inner: Vec<String> = items.iter().map(canonical13).collect();
            format!("({})", inner.join(","))
        }
        TypeExpr13::Optional(inner) => format!("{}?", canonical13(inner)),
        TypeExpr13::Array(inner) => format!("[{}]", canonical13(inner)),
        TypeExpr13::Dictionary(key, value) => {
            format!("[{}:{}]", canonical13(key), canonical13(value))
        }
        TypeExpr13::Function { args, ret } => {
            let inner: Vec<String> = args.iter().map(canonical13).collect();
            format!("({})->{}", inner.join(","), canonical13(ret))
        }
        TypeExpr13::Param(name) => name.clone(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout13 {
    pub size: usize,
    pub stride: usize,
    pub alignment: usize,
    pub extra_inhabitants: u64,
}

#[derive(Debug, Clone)]
pub struct GenericField13 {
    pub name: String,
    pub ty: TypeExpr13,
}

#[derive(Debug, Clone)]
pub struct GenericDef13 {
    pub name: String,
    pub params: Vec<String>,
    pub fields: Vec<GenericField13>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata13 {
    pub id: u64,
    pub canonical: String,
    pub layout: Layout13,
    pub arg_ids: Vec<u64>,
    /// Canonical keys in the order they were instantiated (args first).
    pub instantiation_order: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenericError13 {
    UnknownType(String),
    ArgCount { name: String, expected: usize, got: usize },
    UnboundParam(String),
    RecursiveLayout(Vec<String>),
    DepthLimit,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstantiationStats13 {
    pub instantiations: u64,
    pub cache_hits: u64,
}

fn align_up13(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

fn builtin_layout13(name: &str) -> Option<Layout13> {
    let layout = |size, alignment, extra_inhabitants| Layout13 {
        size,
        stride: align_up13(size.max(1), alignment),
        alignment,
        extra_inhabitants,
    };
    Some(match name {
        "Int" | "UInt" | "Double" | "Int64" | "UInt64" => layout(8, 8, 0),
        "Int32" | "UInt32" | "Float" => layout(4, 4, 0),
        "Int16" | "UInt16" => layout(2, 2, 0),
        "Int8" | "UInt8" => layout(1, 1, 0),
        "Bool" => layout(1, 1, 254),
        "String" | "Character" => layout(16, 8, 0),
        "Void" => Layout13 { size: 0, stride: 1, alignment: 1, extra_inhabitants: 0 },
        _ => return None,
    })
}

fn reference_layout13() -> Layout13 {
    Layout13 {
        size: 8,
        stride: 8,
        alignment: 8,
        extra_inhabitants: 1 << 16,
    }
}

/// Instantiates generic metadata recursively: arguments instantiate before
/// their parent, structurally equal subexpressions share one metadata
/// identity through the canonical cache, and layouts are computed from
/// instantiated field layouts. Directly recursive value layouts (a struct
/// containing itself, even through Optional) are refused with the cycle
/// named; recursion through Array/Dictionary/Function is fine because
/// those layouts are reference-sized.
#[derive(Debug, Default)]
pub struct Instantiator13 {
    defs: HashMap<String, GenericDef13>,
    cache: HashMap<String, Metadata13>,
    reserved_ids: HashMap<String, u64>,
    placeholder_count: u64,
    next_id: u64,
    pub stats: InstantiationStats13,
}

/// Instantiation stack frames: a nominal cycle is only a layout error
/// when no reference container (Array/Dictionary/Function) sits between
/// the two occurrences.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StackFrame13 {
    Nominal(String),
    Reference,
}

impl Instantiator13 {
    pub fn new13() -> Self {
        Self::default()
    }

    pub fn define13(&mut self, def: GenericDef13) {
        self.defs.insert(def.name.clone(), def);
    }

    pub fn instantiate13(&mut self, expr: &TypeExpr13) -> Result<Metadata13, GenericError13> {
        let subst: HashMap<String, TypeExpr13> = HashMap::new();
        let mut stack: Vec<StackFrame13> = Vec::new();
        self.instantiate_inner13(expr, &subst, &mut stack, 0)
    }

    fn reserve_id13(&mut self, key: &str) -> u64 {
        if let Some(id) = self.reserved_ids.get(key) {
            return *id;
        }
        self.next_id += 1;
        self.reserved_ids.insert(key.to_string(), self.next_id);
        self.next_id
    }

    fn substitute13(
        expr: &TypeExpr13,
        subst: &HashMap<String, TypeExpr13>,
    ) -> Result<TypeExpr13, GenericError13> {
        Ok(match expr {
            TypeExpr13::Param(name) => subst
                .get(name)
                .cloned()
                .ok_or_else(|| GenericError13::UnboundParam(name.clone()))?,
            TypeExpr13::Nominal { name, args } => TypeExpr13::Nominal {
                name: name.clone(),
                args: args
                    .iter()
                    .map(|arg| Self::substitute13(arg, subst))
                    .collect::<Result<Vec<_>, _>>()?,
            },
            TypeExpr13::Tuple(items) => TypeExpr13::Tuple(
                items
                    .iter()
                    .map(|item| Self::substitute13(item, subst))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            TypeExpr13::Optional(inner) => {
                TypeExpr13::Optional(Box::new(Self::substitute13(inner, subst)?))
            }
            TypeExpr13::Array(inner) => {
                TypeExpr13::Array(Box::new(Self::substitute13(inner, subst)?))
            }
            TypeExpr13::Dictionary(key, value) => TypeExpr13::Dictionary(
                Box::new(Self::substitute13(key, subst)?),
                Box::new(Self::substitute13(value, subst)?),
            ),
            TypeExpr13::Function { args, ret } => TypeExpr13::Function {
                args: args
                    .iter()
                    .map(|arg| Self::substitute13(arg, subst))
                    .collect::<Result<Vec<_>, _>>()?,
                ret: Box::new(Self::substitute13(ret, subst)?),
            },
        })
    }

    fn instantiate_inner13(
        &mut self,
        expr: &TypeExpr13,
        subst: &HashMap<String, TypeExpr13>,
        stack: &mut Vec<StackFrame13>,
        depth: usize,
    ) -> Result<Metadata13, GenericError13> {
        if depth > 64 {
            return Err(GenericError13::DepthLimit);
        }
        let expr = Self::substitute13(expr, subst)?;
        let key = canonical13(&expr);
        if let Some(cached) = self.cache.get(&key) {
            self.stats.cache_hits += 1;
            return Ok(cached.clone());
        }
        if let TypeExpr13::Nominal { name, args } = &expr {
            let is_builtin = args.is_empty() && builtin_layout13(name).is_some();
            if !is_builtin {
                if let Some(position) = stack
                    .iter()
                    .position(|frame| frame == &StackFrame13::Nominal(key.clone()))
                {
                    let guarded = stack[position..]
                        .iter()
                        .any(|frame| frame == &StackFrame13::Reference);
                    if guarded {
                        self.placeholder_count += 1;
                        return Ok(Metadata13 {
                            id: self.reserve_id13(&key),
                            canonical: key.clone(),
                            layout: Layout13 {
                                size: 0,
                                stride: 1,
                                alignment: 1,
                                extra_inhabitants: 0,
                            },
                            arg_ids: Vec::new(),
                            instantiation_order: vec![key],
                        });
                    }
                    let mut cycle: Vec<String> = stack
                        .iter()
                        .filter_map(|frame| match frame {
                            StackFrame13::Nominal(name) => Some(name.clone()),
                            StackFrame13::Reference => None,
                        })
                        .collect();
                    cycle.push(key);
                    return Err(GenericError13::RecursiveLayout(cycle));
                }
            }
        }
        let placeholders_before = self.placeholder_count;
        let mut order: Vec<String> = Vec::new();
        let mut arg_ids: Vec<u64> = Vec::new();
        let layout = match &expr {
            TypeExpr13::Param(name) => {
                return Err(GenericError13::UnboundParam(name.clone()));
            }
            TypeExpr13::Nominal { name, args } => {
                if args.is_empty() {
                    if let Some(layout) = builtin_layout13(name) {
                        layout
                    } else {
                        self.nominal_layout13(name, args, stack, depth, &mut order, &mut arg_ids)?
                    }
                } else {
                    self.nominal_layout13(name, args, stack, depth, &mut order, &mut arg_ids)?
                }
            }
            TypeExpr13::Tuple(items) => {
                let mut layouts = Vec::new();
                for item in items {
                    let metadata = self.instantiate_inner13(item, subst, stack, depth + 1)?;
                    order.extend(metadata.instantiation_order.clone());
                    order.push(metadata.canonical.clone());
                    arg_ids.push(metadata.id);
                    layouts.push(metadata.layout);
                }
                Self::aggregate_layout13(&layouts)
            }
            TypeExpr13::Optional(inner) => {
                let metadata = self.instantiate_inner13(inner, subst, stack, depth + 1)?;
                order.extend(metadata.instantiation_order.clone());
                order.push(metadata.canonical.clone());
                arg_ids.push(metadata.id);
                let payload = metadata.layout;
                if payload.extra_inhabitants > 0 {
                    Layout13 {
                        size: payload.size,
                        stride: payload.stride,
                        alignment: payload.alignment,
                        extra_inhabitants: payload.extra_inhabitants - 1,
                    }
                } else {
                    let size = payload.stride + 1;
                    Layout13 {
                        size,
                        stride: align_up13(size, payload.alignment),
                        alignment: payload.alignment,
                        extra_inhabitants: 0,
                    }
                }
            }
            TypeExpr13::Array(inner) => {
                stack.push(StackFrame13::Reference);
                let result = self.instantiate_inner13(inner, subst, stack, depth + 1);
                stack.pop();
                let metadata = result?;
                order.extend(metadata.instantiation_order.clone());
                order.push(metadata.canonical.clone());
                arg_ids.push(metadata.id);
                reference_layout13()
            }
            TypeExpr13::Dictionary(key, value) => {
                for part in [key.as_ref(), value.as_ref()] {
                    stack.push(StackFrame13::Reference);
                    let result = self.instantiate_inner13(part, subst, stack, depth + 1);
                    stack.pop();
                    let metadata = result?;
                    order.extend(metadata.instantiation_order.clone());
                    order.push(metadata.canonical.clone());
                    arg_ids.push(metadata.id);
                }
                reference_layout13()
            }
            TypeExpr13::Function { args, ret } => {
                for part in args.iter().chain(std::iter::once(ret.as_ref())) {
                    stack.push(StackFrame13::Reference);
                    let result = self.instantiate_inner13(part, subst, stack, depth + 1);
                    stack.pop();
                    let metadata = result?;
                    order.extend(metadata.instantiation_order.clone());
                    order.push(metadata.canonical.clone());
                    arg_ids.push(metadata.id);
                }
                Layout13 {
                    size: 16,
                    stride: 16,
                    alignment: 8,
                    extra_inhabitants: 0,
                }
            }
        };
        order.push(key.clone());
        let id = if matches!(expr, TypeExpr13::Nominal { .. }) {
            self.reserve_id13(&key)
        } else {
            self.next_id += 1;
            self.next_id
        };
        let metadata = Metadata13 {
            id,
            canonical: key.clone(),
            layout,
            arg_ids,
            instantiation_order: order,
        };
        // Layouts computed through a recursion placeholder are returned
        // but not cached; a later instantiation recomputes them.
        if self.placeholder_count == placeholders_before {
            self.cache.insert(key, metadata.clone());
        }
        self.stats.instantiations += 1;
        Ok(metadata)
    }

    fn aggregate_layout13(layouts: &[Layout13]) -> Layout13 {
        if layouts.is_empty() {
            return Layout13 { size: 0, stride: 1, alignment: 1, extra_inhabitants: 0 };
        }
        let mut cursor = 0usize;
        let mut alignment = 1usize;
        for layout in layouts {
            alignment = alignment.max(layout.alignment);
            cursor = align_up13(cursor, layout.alignment) + layout.size;
        }
        Layout13 {
            size: cursor,
            stride: align_up13(cursor, alignment),
            alignment,
            extra_inhabitants: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn nominal_layout13(
        &mut self,
        name: &str,
        args: &[TypeExpr13],
        stack: &mut Vec<StackFrame13>,
        depth: usize,
        order: &mut Vec<String>,
        arg_ids: &mut Vec<u64>,
    ) -> Result<Layout13, GenericError13> {
        let def = self
            .defs
            .get(name)
            .cloned()
            .ok_or_else(|| GenericError13::UnknownType(name.to_string()))?;
        if def.params.len() != args.len() {
            return Err(GenericError13::ArgCount {
                name: name.to_string(),
                expected: def.params.len(),
                got: args.len(),
            });
        }
        let key = canonical13(&TypeExpr13::nominal13(name, args.to_vec()));
        let subst: HashMap<String, TypeExpr13> = def
            .params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        stack.push(StackFrame13::Nominal(key));
        let mut layouts = Vec::new();
        for arg in args {
            let metadata = self.instantiate_inner13(arg, &subst, stack, depth + 1)?;
            order.extend(metadata.instantiation_order.clone());
            order.push(metadata.canonical.clone());
            arg_ids.push(metadata.id);
        }
        let mut result = Ok(());
        for field in &def.fields {
            match self.instantiate_inner13(&field.ty, &subst, stack, depth + 1) {
                Ok(metadata) => {
                    order.extend(metadata.instantiation_order.clone());
                    order.push(metadata.canonical.clone());
                    layouts.push(metadata.layout);
                }
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        stack.pop();
        result?;
        Ok(Self::aggregate_layout13(&layouts))
    }
}

// ---------- Resilient class field offsets ----------

#[derive(Debug, Clone)]
pub struct ClassField13 {
    pub name: String,
    pub size: usize,
    pub alignment: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassLayout13 {
    pub name: String,
    pub start_offset: usize,
    pub field_offsets: Vec<(String, usize)>,
    pub instance_size: usize,
    pub instance_alignment: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassLayoutError13 {
    DuplicateField(String),
    BadAlignment { field: String, alignment: usize },
    FragileSizeChanged { expected: usize, got: usize },
}

/// Root class instances start after the isa and refcount words.
pub const ROOT_CLASS_HEADER_13: usize = 16;

/// Compute a class layout: fields start at the superclass's runtime
/// instance size (resilience: the subclass never hard-codes it), each
/// field aligned in declaration order.
pub fn compute_class_layout13(
    name: &str,
    superclass: Option<&ClassLayout13>,
    fields: &[ClassField13],
) -> Result<ClassLayout13, ClassLayoutError13> {
    let start_offset = superclass.map(|s| s.instance_size).unwrap_or(ROOT_CLASS_HEADER_13);
    let mut alignment = superclass.map(|s| s.instance_alignment).unwrap_or(8).max(8);
    let mut cursor = start_offset;
    let mut offsets = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for field in fields {
        if field.alignment == 0 || !field.alignment.is_power_of_two() {
            return Err(ClassLayoutError13::BadAlignment {
                field: field.name.clone(),
                alignment: field.alignment,
            });
        }
        if seen.contains(&field.name.as_str()) {
            return Err(ClassLayoutError13::DuplicateField(field.name.clone()));
        }
        seen.push(&field.name);
        alignment = alignment.max(field.alignment);
        cursor = align_up13(cursor, field.alignment);
        offsets.push((field.name.clone(), cursor));
        cursor += field.size;
    }
    Ok(ClassLayout13 {
        name: name.to_string(),
        start_offset,
        field_offsets: offsets,
        instance_size: align_up13(cursor, alignment),
        instance_alignment: alignment,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassEvolution13 {
    pub layout: ClassLayout13,
    /// (field, old offset, new offset) for fields that moved.
    pub shifted: Vec<(String, usize, usize)>,
    pub size_delta: i64,
}

/// Recompute a subclass layout against a new superclass version and
/// report which field offsets shifted. A fragile superclass pins its
/// size: growth is refused instead of shifting.
pub fn evolve_class13(
    name: &str,
    old_superclass: &ClassLayout13,
    new_superclass: &ClassLayout13,
    fields: &[ClassField13],
    fragile_superclass: bool,
) -> Result<ClassEvolution13, ClassLayoutError13> {
    if fragile_superclass && new_superclass.instance_size != old_superclass.instance_size {
        return Err(ClassLayoutError13::FragileSizeChanged {
            expected: old_superclass.instance_size,
            got: new_superclass.instance_size,
        });
    }
    let old_layout = compute_class_layout13(name, Some(old_superclass), fields)?;
    let layout = compute_class_layout13(name, Some(new_superclass), fields)?;
    let mut shifted = Vec::new();
    for ((field, old_offset), (_, new_offset)) in
        old_layout.field_offsets.iter().zip(layout.field_offsets.iter())
    {
        if old_offset != new_offset {
            shifted.push((field.clone(), *old_offset, *new_offset));
        }
    }
    Ok(ClassEvolution13 {
        size_delta: layout.instance_size as i64 - old_layout.instance_size as i64,
        layout,
        shifted,
    })
}

/// The field-offset-variable writes a layout change requires.
pub fn offset_variable_writes13(evolution: &ClassEvolution13) -> Vec<(String, usize)> {
    evolution
        .shifted
        .iter()
        .map(|(field, _, new_offset)| (field.clone(), *new_offset))
        .collect()
}

// ---------- Async frame layout ----------

pub const ASYNC_FRAME_HEADER_13: usize = 32;

#[derive(Debug, Clone)]
pub struct AsyncLocal13 {
    pub name: String,
    pub size: usize,
    pub alignment: usize,
    /// Live interval over program points: [live_start, live_end).
    pub live_start: usize,
    pub live_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSlot13 {
    pub name: String,
    pub offset: usize,
    pub size: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuspensionPoint13 {
    pub index: usize,
    pub live_locals: Vec<String>,
    pub live_offsets: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsyncFrame13 {
    pub header_size: usize,
    pub slots: Vec<LocalSlot13>,
    pub frame_size: usize,
    pub frame_stride: usize,
    pub suspension_points: Vec<SuspensionPoint13>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsyncFrameError13 {
    DuplicateLocal(String),
    BadAlignment { local: String, alignment: usize },
    BadLiveInterval { local: String, start: usize, end: usize },
    LivePastSuspensions { local: String, end: usize, suspensions: usize },
}

/// Lay out an async function frame: a 32-byte header (parent context,
/// resume function, saved state) followed by local slots assigned by
/// live-range allocation. Locals whose lifetimes are disjoint share a
/// slot; locals live across a suspension point keep stable offsets, and
/// each suspension point records the slots live there.
pub fn layout_async_frame13(
    locals: &[AsyncLocal13],
    suspension_count: usize,
) -> Result<AsyncFrame13, AsyncFrameError13> {
    let mut seen: Vec<&str> = Vec::new();
    for local in locals {
        if seen.contains(&local.name.as_str()) {
            return Err(AsyncFrameError13::DuplicateLocal(local.name.clone()));
        }
        seen.push(&local.name);
        if local.alignment == 0 || !local.alignment.is_power_of_two() || local.alignment > 16 {
            return Err(AsyncFrameError13::BadAlignment {
                local: local.name.clone(),
                alignment: local.alignment,
            });
        }
        if local.live_start >= local.live_end {
            return Err(AsyncFrameError13::BadLiveInterval {
                local: local.name.clone(),
                start: local.live_start,
                end: local.live_end,
            });
        }
        if local.live_end > suspension_count + 1 {
            return Err(AsyncFrameError13::LivePastSuspensions {
                local: local.name.clone(),
                end: local.live_end,
                suspensions: suspension_count,
            });
        }
    }
    let mut ordered: Vec<&AsyncLocal13> = locals.iter().collect();
    ordered.sort_by(|a, b| {
        a.live_start
            .cmp(&b.live_start)
            .then(b.alignment.cmp(&a.alignment))
            .then(a.name.cmp(&b.name))
    });
    struct Slot13 {
        offset: usize,
        size: usize,
        alignment: usize,
        free_at: usize,
    }
    let mut slots: Vec<Slot13> = Vec::new();
    let mut assignments: Vec<LocalSlot13> = Vec::new();
    let mut end = ASYNC_FRAME_HEADER_13;
    for local in ordered {
        let reuse = slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| {
                slot.free_at <= local.live_start
                    && slot.size >= local.size
                    && slot.alignment >= local.alignment
            })
            .min_by_key(|(_, slot)| slot.offset)
            .map(|(index, _)| index);
        let offset = match reuse {
            Some(index) => {
                slots[index].free_at = local.live_end;
                slots[index].offset
            }
            None => {
                let offset = align_up13(end, local.alignment);
                end = offset + local.size;
                slots.push(Slot13 {
                    offset,
                    size: local.size,
                    alignment: local.alignment,
                    free_at: local.live_end,
                });
                offset
            }
        };
        assignments.push(LocalSlot13 {
            name: local.name.clone(),
            offset,
            size: local.size,
        });
    }
    assignments.sort_by(|a, b| a.name.cmp(&b.name));
    let frame_size = end;
    let mut suspension_points = Vec::new();
    for index in 0..suspension_count {
        let mut live_locals = Vec::new();
        let mut live_offsets = Vec::new();
        for local in locals {
            if local.live_start <= index && index < local.live_end {
                live_locals.push(local.name.clone());
                if let Some(slot) = assignments.iter().find(|s| s.name == local.name) {
                    live_offsets.push(slot.offset);
                }
            }
        }
        suspension_points.push(SuspensionPoint13 {
            index,
            live_locals,
            live_offsets,
        });
    }
    Ok(AsyncFrame13 {
        header_size: ASYNC_FRAME_HEADER_13,
        slots: assignments,
        frame_size,
        frame_stride: align_up13(frame_size, 16),
        suspension_points,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existential_opaque_inline_layout13() {
        let layout = container_layout13(
            ProtocolConstraint13::Opaque,
            &["Drawable", "Sized"],
            &ValueDesc13::new13("Point", 16, 8),
        )
        .unwrap();
        assert_eq!(layout.storage, StorageDecision13::Inline);
        assert_eq!(layout.buffer_words, 3);
        assert_eq!(layout.witness_words, 2);
        assert_eq!(layout.total_size, 48);
    }

    #[test]
    fn existential_large_or_overaligned_boxes13() {
        let large = container_layout13(
            ProtocolConstraint13::Opaque,
            &["P"],
            &ValueDesc13::new13("Big", 32, 8),
        )
        .unwrap();
        assert_eq!(large.storage, StorageDecision13::Boxed);
        let aligned = container_layout13(
            ProtocolConstraint13::Opaque,
            &["P"],
            &ValueDesc13::new13("Vec", 16, 16),
        )
        .unwrap();
        assert_eq!(aligned.storage, StorageDecision13::Boxed);
        assert_eq!(
            container_layout13(
                ProtocolConstraint13::Opaque,
                &["P"],
                &ValueDesc13::new13("Bad", 8, 3),
            ),
            Err(ExistentialError13::BadAlignment(3))
        );
    }

    #[test]
    fn existential_class_constrained_and_error13() {
        let layout = container_layout13(
            ProtocolConstraint13::ClassConstrained,
            &["P"],
            &ValueDesc13::class_ref13("Widget"),
        )
        .unwrap();
        assert_eq!(layout.storage, StorageDecision13::ClassRef);
        assert_eq!(layout.total_size, 24);
        assert_eq!(
            container_layout13(
                ProtocolConstraint13::ClassConstrained,
                &["P"],
                &ValueDesc13::new13("Point", 16, 8),
            ),
            Err(ExistentialError13::NotClassRef("Point".to_string()))
        );
        let error = container_layout13(
            ProtocolConstraint13::Error,
            &[],
            &ValueDesc13::new13("MyError", 8, 8),
        )
        .unwrap();
        assert_eq!(error.storage, StorageDecision13::ErrorBox);
        assert_eq!(error.total_size, 16);
    }

    #[test]
    fn existential_projection_dies_on_assign13() {
        let mut container = ExistentialContainer13::new13(
            ProtocolConstraint13::Opaque,
            &["P"],
            ValueDesc13::new13("Point", 16, 8),
            0,
        )
        .unwrap();
        let projection = container.open13();
        assert!(container.projection_valid13(&projection));
        assert!(!projection.stable_across_copy);
        container.assign13(ValueDesc13::new13("Big", 64, 8), 99).unwrap();
        assert!(!container.projection_valid13(&projection));
        assert_eq!(container.storage13(), StorageDecision13::Boxed);
        assert_eq!(container.box_id, Some(99));
        assert_eq!(container.stats.promotions, 1);
        let boxed_projection = container.open13();
        assert!(boxed_projection.stable_across_copy);
        container.assign13(ValueDesc13::new13("Point", 16, 8), 0).unwrap();
        assert_eq!(container.stats.demotions, 1);
        container.destroy13();
        assert!(!container.projection_valid13(&container.open13()));
    }

    #[test]
    fn existential_copy_counts13() {
        let mut inline = ExistentialContainer13::new13(
            ProtocolConstraint13::Opaque,
            &["P"],
            ValueDesc13::new13("Point", 16, 8),
            0,
        )
        .unwrap();
        let copy = inline.copy13();
        assert_eq!(inline.stats.witness_copies, 1);
        assert_eq!(copy.box_id, None);
        let mut boxed = ExistentialContainer13::new13(
            ProtocolConstraint13::Opaque,
            &["P"],
            ValueDesc13::new13("Big", 64, 8),
            7,
        )
        .unwrap();
        let copy = boxed.copy13();
        assert_eq!(boxed.stats.box_retains, 1);
        assert_eq!(copy.box_id, Some(7));
    }

    fn instantiator13() -> Instantiator13 {
        let mut instantiator = Instantiator13::new13();
        instantiator.define13(GenericDef13 {
            name: "Pair".to_string(),
            params: vec!["A".to_string(), "B".to_string()],
            fields: vec![
                GenericField13 { name: "first".to_string(), ty: TypeExpr13::Param("A".to_string()) },
                GenericField13 { name: "second".to_string(), ty: TypeExpr13::Param("B".to_string()) },
            ],
        });
        instantiator
    }

    #[test]
    fn generic_nested_instantiation_layout13() {
        let mut instantiator = instantiator13();
        let expr = TypeExpr13::nominal13(
            "Pair",
            vec![
                TypeExpr13::Array(Box::new(TypeExpr13::plain13("Int"))),
                TypeExpr13::Dictionary(
                    Box::new(TypeExpr13::plain13("String")),
                    Box::new(TypeExpr13::plain13("Bool")),
                ),
            ],
        );
        let metadata = instantiator.instantiate13(&expr).unwrap();
        assert_eq!(metadata.canonical, "Pair<[Int],[String:Bool]>");
        assert_eq!(metadata.layout.size, 16);
        assert_eq!(metadata.layout.alignment, 8);
        assert_eq!(metadata.arg_ids.len(), 2);
        let order = &metadata.instantiation_order;
        let pair_pos = order.iter().position(|k| k == "Pair<[Int],[String:Bool]>").unwrap();
        let array_pos = order.iter().position(|k| k == "[Int]").unwrap();
        assert!(array_pos < pair_pos);
    }

    #[test]
    fn generic_cache_shares_subexpressions13() {
        let mut instantiator = instantiator13();
        let expr = TypeExpr13::nominal13(
            "Pair",
            vec![
                TypeExpr13::Array(Box::new(TypeExpr13::plain13("Int"))),
                TypeExpr13::Array(Box::new(TypeExpr13::plain13("Int"))),
            ],
        );
        let first = instantiator.instantiate13(&expr).unwrap();
        assert_eq!(first.arg_ids[0], first.arg_ids[1]);
        let second = instantiator.instantiate13(&expr).unwrap();
        assert_eq!(first.id, second.id);
        assert!(instantiator.stats.cache_hits >= 2);
    }

    #[test]
    fn generic_optional_extra_inhabitants13() {
        let mut instantiator = instantiator13();
        let bool_opt = instantiator
            .instantiate13(&TypeExpr13::Optional(Box::new(TypeExpr13::plain13("Bool"))))
            .unwrap();
        assert_eq!(bool_opt.layout.size, 1);
        assert_eq!(bool_opt.layout.extra_inhabitants, 253);
        let int_opt = instantiator
            .instantiate13(&TypeExpr13::Optional(Box::new(TypeExpr13::plain13("Int"))))
            .unwrap();
        assert_eq!(int_opt.layout.size, 9);
        assert_eq!(int_opt.layout.stride, 16);
        let array_opt = instantiator
            .instantiate13(&TypeExpr13::Optional(Box::new(TypeExpr13::Array(Box::new(
                TypeExpr13::plain13("Int"),
            )))))
            .unwrap();
        assert_eq!(array_opt.layout.size, 8);
    }

    #[test]
    fn generic_tuple_and_function_layouts13() {
        let mut instantiator = instantiator13();
        let tuple = instantiator
            .instantiate13(&TypeExpr13::Tuple(vec![
                TypeExpr13::plain13("Bool"),
                TypeExpr13::plain13("Int"),
            ]))
            .unwrap();
        assert_eq!(tuple.layout.size, 16);
        assert_eq!(tuple.layout.alignment, 8);
        let function = instantiator
            .instantiate13(&TypeExpr13::Function {
                args: vec![TypeExpr13::plain13("Int")],
                ret: Box::new(TypeExpr13::plain13("Bool")),
            })
            .unwrap();
        assert_eq!(function.layout.size, 16);
        assert_eq!(function.canonical, "(Int)->Bool");
    }

    #[test]
    fn generic_errors13() {
        let mut instantiator = instantiator13();
        assert_eq!(
            instantiator.instantiate13(&TypeExpr13::plain13("Nope")),
            Err(GenericError13::UnknownType("Nope".to_string()))
        );
        assert_eq!(
            instantiator.instantiate13(&TypeExpr13::nominal13("Pair", vec![TypeExpr13::plain13("Int")])),
            Err(GenericError13::ArgCount { name: "Pair".to_string(), expected: 2, got: 1 })
        );
        instantiator.define13(GenericDef13 {
            name: "Node".to_string(),
            params: vec![],
            fields: vec![GenericField13 {
                name: "next".to_string(),
                ty: TypeExpr13::plain13("Node"),
            }],
        });
        match instantiator.instantiate13(&TypeExpr13::plain13("Node")) {
            Err(GenericError13::RecursiveLayout(cycle)) => {
                assert_eq!(cycle, vec!["Node".to_string(), "Node".to_string()]);
            }
            other => panic!("expected recursive layout error, got {other:?}"),
        }
        instantiator.define13(GenericDef13 {
            name: "Tree".to_string(),
            params: vec![],
            fields: vec![GenericField13 {
                name: "children".to_string(),
                ty: TypeExpr13::Array(Box::new(TypeExpr13::plain13("Tree"))),
            }],
        });
        let tree = instantiator.instantiate13(&TypeExpr13::plain13("Tree")).unwrap();
        assert_eq!(tree.layout.size, 8);
    }

    #[test]
    fn class_layout_root_and_subclass13() {
        let base = compute_class_layout13(
            "Base",
            None,
            &[
                ClassField13 { name: "id".to_string(), size: 8, alignment: 8 },
                ClassField13 { name: "flag".to_string(), size: 1, alignment: 1 },
            ],
        )
        .unwrap();
        assert_eq!(base.field_offsets, vec![("id".to_string(), 16), ("flag".to_string(), 24)]);
        assert_eq!(base.instance_size, 32);
        let child = compute_class_layout13(
            "Child",
            Some(&base),
            &[ClassField13 { name: "name".to_string(), size: 16, alignment: 8 }],
        )
        .unwrap();
        assert_eq!(child.field_offsets, vec![("name".to_string(), 32)]);
        assert_eq!(child.instance_size, 48);
    }

    #[test]
    fn class_evolution_shifts_offsets13() {
        let fields = vec![
            ClassField13 { name: "a".to_string(), size: 8, alignment: 8 },
            ClassField13 { name: "b".to_string(), size: 8, alignment: 8 },
        ];
        let old_base = compute_class_layout13(
            "Base",
            None,
            &[ClassField13 { name: "x".to_string(), size: 8, alignment: 8 }],
        )
        .unwrap();
        let new_base = compute_class_layout13(
            "Base",
            None,
            &[
                ClassField13 { name: "x".to_string(), size: 8, alignment: 8 },
                ClassField13 { name: "y".to_string(), size: 8, alignment: 8 },
            ],
        )
        .unwrap();
        let evolution = evolve_class13("Child", &old_base, &new_base, &fields, false).unwrap();
        assert_eq!(
            evolution.shifted,
            vec![("a".to_string(), 24, 32), ("b".to_string(), 32, 40)]
        );
        assert_eq!(evolution.size_delta, 8);
        assert_eq!(
            offset_variable_writes13(&evolution),
            vec![("a".to_string(), 32), ("b".to_string(), 40)]
        );
        assert_eq!(
            evolve_class13("Child", &old_base, &new_base, &fields, true),
            Err(ClassLayoutError13::FragileSizeChanged { expected: 24, got: 32 })
        );
    }

    #[test]
    fn class_layout_errors13() {
        assert_eq!(
            compute_class_layout13(
                "Bad",
                None,
                &[ClassField13 { name: "x".to_string(), size: 8, alignment: 3 }],
            ),
            Err(ClassLayoutError13::BadAlignment { field: "x".to_string(), alignment: 3 })
        );
        assert_eq!(
            compute_class_layout13(
                "Bad",
                None,
                &[
                    ClassField13 { name: "x".to_string(), size: 8, alignment: 8 },
                    ClassField13 { name: "x".to_string(), size: 8, alignment: 8 },
                ],
            ),
            Err(ClassLayoutError13::DuplicateField("x".to_string()))
        );
    }

    fn local13(name: &str, size: usize, alignment: usize, start: usize, end: usize) -> AsyncLocal13 {
        AsyncLocal13 {
            name: name.to_string(),
            size,
            alignment,
            live_start: start,
            live_end: end,
        }
    }

    #[test]
    fn async_frame_reuses_disjoint_slots13() {
        let locals = vec![
            local13("a", 8, 8, 0, 1),
            local13("b", 8, 8, 0, 2),
            local13("c", 8, 8, 1, 2),
        ];
        let frame = layout_async_frame13(&locals, 2).unwrap();
        let offset = |name: &str| frame.slots.iter().find(|s| s.name == name).unwrap().offset;
        assert_ne!(offset("a"), offset("b"));
        assert_eq!(offset("a"), offset("c"));
        assert_eq!(frame.frame_size, 48);
        assert_eq!(frame.frame_stride, 48);
        assert_eq!(frame.suspension_points[0].live_locals, vec!["a", "b"]);
        assert_eq!(frame.suspension_points[1].live_locals, vec!["b", "c"]);
    }

    #[test]
    fn async_frame_alignment_and_header13() {
        let locals = vec![local13("small", 1, 1, 0, 1), local13("wide", 16, 16, 0, 1)];
        let frame = layout_async_frame13(&locals, 1).unwrap();
        let wide = frame.slots.iter().find(|s| s.name == "wide").unwrap();
        assert_eq!(wide.offset % 16, 0);
        assert!(wide.offset >= ASYNC_FRAME_HEADER_13);
        assert_eq!(frame.header_size, 32);
    }

    #[test]
    fn async_frame_errors13() {
        assert_eq!(
            layout_async_frame13(&[local13("a", 8, 8, 1, 1)], 2),
            Err(AsyncFrameError13::BadLiveInterval {
                local: "a".to_string(),
                start: 1,
                end: 1,
            })
        );
        assert_eq!(
            layout_async_frame13(&[local13("a", 8, 32, 0, 1)], 2),
            Err(AsyncFrameError13::BadAlignment {
                local: "a".to_string(),
                alignment: 32,
            })
        );
        assert_eq!(
            layout_async_frame13(&[local13("a", 8, 8, 0, 5)], 2),
            Err(AsyncFrameError13::LivePastSuspensions {
                local: "a".to_string(),
                end: 5,
                suspensions: 2,
            })
        );
        assert_eq!(
            layout_async_frame13(
                &[local13("a", 8, 8, 0, 1), local13("a", 8, 8, 0, 1)],
                2,
            ),
            Err(AsyncFrameError13::DuplicateLocal("a".to_string()))
        );
    }
}
