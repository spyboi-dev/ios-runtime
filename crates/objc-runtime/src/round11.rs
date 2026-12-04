//! ObjC round 11 (Milestone 106): `+initialize`
//! lazy class initialization, non-fragile ivar
//! offset reconciliation, method-swizzling exchange
//! safety, and category method collision resolution.
//!
//! The runtime sends `+initialize` to a class before
//! the first message to it or any subclass: the
//! superclass chain initializes first, a class that
//! inherits `+initialize` still receives it with
//! itself as receiver, and a message sent to a class
//! from inside its own `+initialize` proceeds
//! without re-entering initialization.
//!
//! Non-fragile ivars carry offset variables the
//! runtime rewrites at load: when the superclass's
//! instance size differs from the size the subclass
//! was compiled against, every ivar offset is
//! recomputed from the real superclass size and the
//! changed offset variables are written. An ivar
//! without an offset variable is fragile: its
//! compiled offset must survive reconciliation
//! unchanged or the class cannot load.
//!
//! Swizzling exchanges two IMPs. Exchanging an
//! inherited method requires the add-down step:
//! copy the inherited IMP into the subclass first,
//! so the superclass keeps its own implementation.
//! Exchanging the same pair twice swaps back
//! silently, so the guard refuses a second exchange
//! unless it is an explicit restore, and reports
//! the classes whose method caches the exchange
//! invalidates.
//!
//! Category collisions resolve by level and load
//! order: at one class level the last-loaded
//! category defining a selector wins over the
//! class's own method and earlier categories, and a
//! definition at a subclass level beats everything
//! above it. The report names the winner and every
//! shadowed definition with its reason.

use std::collections::HashMap;

// ---------------------------------------------------------------
// +initialize lazy initialization
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassInit11 {
    pub name: String,
    pub superclass: Option<String>,
    pub implements_initialize: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitState11 {
    Uninitialized,
    Initializing,
    Initialized,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitializeCall11 {
    pub receiver: String,
    pub impl_owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageGate11 {
    /// The chain is initialized; send the message.
    Ready,
    /// The target is mid-initialization; the message
    /// proceeds without re-entering `+initialize`.
    Reentrant,
    /// Run these `+initialize` calls in order, then
    /// finish each receiver with `finish11`.
    Initialize(Vec<InitializeCall11>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitError11 {
    UnknownClass(String),
    DuplicateClass(String),
    Cycle(Vec<String>),
    NotInitializing(String),
    /// A subclass finished before its superclass.
    InitializeOrder { class: String, superclass: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InitStats11 {
    pub messages: usize,
    pub initialize_calls: usize,
    pub reentrant_messages: usize,
}

/// The `+initialize` gate: first-message
/// initialization over the superclass chain with
/// reentrancy and completion ordering.
#[derive(Debug, Default)]
pub struct InitializeGate11 {
    classes: HashMap<String, ClassInit11>,
    states: HashMap<String, InitState11>,
    stats: InitStats11,
}

impl InitializeGate11 {
    pub fn new11() -> Self {
        Self::default()
    }

    pub fn stats11(&self) -> InitStats11 {
        self.stats
    }

    pub fn add_class11(&mut self, class: ClassInit11) -> Result<(), InitError11> {
        if self.classes.contains_key(&class.name) {
            return Err(InitError11::DuplicateClass(class.name));
        }
        self.states
            .insert(class.name.clone(), InitState11::Uninitialized);
        self.classes.insert(class.name.clone(), class);
        Ok(())
    }

    pub fn state11(&self, class: &str) -> Option<InitState11> {
        self.states.get(class).copied()
    }

    /// The chain from the root class down to `class`.
    fn chain11(&self, class: &str) -> Result<Vec<String>, InitError11> {
        let mut chain = Vec::new();
        let mut current = class.to_string();
        loop {
            if chain.contains(&current) {
                let index = chain.iter().position(|c| *c == current).unwrap();
                let mut cycle = chain[index..].to_vec();
                cycle.push(current);
                return Err(InitError11::Cycle(cycle));
            }
            let record = self
                .classes
                .get(&current)
                .ok_or_else(|| InitError11::UnknownClass(current.clone()))?;
            chain.push(current.clone());
            match &record.superclass {
                Some(superclass) => current = superclass.clone(),
                None => break,
            }
        }
        chain.reverse();
        Ok(chain)
    }

    fn impl_owner11(&self, chain: &[String], index: usize) -> Option<String> {
        chain[..=index]
            .iter()
            .rev()
            .find(|name| self.classes[*name].implements_initialize)
            .cloned()
    }

    /// Gate a message to `class`. Uninitialized
    /// classes on the chain move to Initializing and
    /// their `+initialize` calls come back in
    /// superclass-first order; a message to a class
    /// already Initializing is reentrant.
    pub fn message11(&mut self, class: &str) -> Result<MessageGate11, InitError11> {
        let chain = self.chain11(class)?;
        self.stats.messages += 1;
        let uninitialized: Vec<usize> = chain
            .iter()
            .enumerate()
            .filter(|(_, name)| self.states[*name] == InitState11::Uninitialized)
            .map(|(index, _)| index)
            .collect();
        if uninitialized.is_empty() {
            if chain
                .iter()
                .any(|name| self.states[name] == InitState11::Initializing)
            {
                self.stats.reentrant_messages += 1;
                return Ok(MessageGate11::Reentrant);
            }
            return Ok(MessageGate11::Ready);
        }
        let mut calls = Vec::new();
        for index in uninitialized {
            let receiver = chain[index].clone();
            self.states.insert(receiver.clone(), InitState11::Initializing);
            if let Some(owner) = self.impl_owner11(&chain, index) {
                calls.push(InitializeCall11 {
                    receiver,
                    impl_owner: owner,
                });
            }
        }
        self.stats.initialize_calls += calls.len();
        Ok(MessageGate11::Initialize(calls))
    }

    /// Mark one class's `+initialize` complete. A
    /// class finishes only after its superclass has.
    pub fn finish11(&mut self, class: &str) -> Result<(), InitError11> {
        let chain = self.chain11(class)?;
        if self.states[class] != InitState11::Initializing {
            return Err(InitError11::NotInitializing(class.to_string()));
        }
        let position = chain.iter().position(|c| c == class).unwrap();
        for ancestor in &chain[..position] {
            if self.states[ancestor] != InitState11::Initialized {
                return Err(InitError11::InitializeOrder {
                    class: class.to_string(),
                    superclass: ancestor.clone(),
                });
            }
        }
        self.states.insert(class.to_string(), InitState11::Initialized);
        Ok(())
    }

    pub fn is_initialized11(&self, class: &str) -> bool {
        self.state11(class) == Some(InitState11::Initialized)
    }
}

// ---------------------------------------------------------------
// Non-fragile ivar offset reconciliation
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IvarDecl11 {
    pub name: String,
    pub size: u64,
    pub alignment: u64,
    /// The offset the subclass was compiled with.
    pub compile_offset: u64,
    /// Non-fragile ivars have an offset variable
    /// the runtime may rewrite.
    pub has_offset_var: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IvarPlan11 {
    pub name: String,
    pub old_offset: u64,
    pub new_offset: u64,
    pub shifted: bool,
    /// The offset variable must be written.
    pub write_var: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileReport11 {
    pub plans: Vec<IvarPlan11>,
    pub instance_size: u64,
    /// Real superclass size minus the expected one.
    pub superclass_delta: i64,
    pub writes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IvarError11 {
    Duplicate(String),
    BadAlignment(String),
    ZeroSize(String),
    FragileMoved {
        name: String,
        expected: u64,
        computed: u64,
    },
    CompileOverlap {
        first: String,
        second: String,
    },
}

fn align_up11(value: u64, alignment: u64) -> u64 {
    value.div_ceil(alignment) * alignment
}

/// Recompute ivar offsets from the real superclass
/// size. Offsets lay out in declaration order, each
/// aligned up; a fragile ivar whose computed offset
/// differs from its compiled offset refuses the
/// whole reconciliation.
pub fn reconcile_ivars11(
    superclass_size: u64,
    expected_superclass_size: u64,
    ivars: &[IvarDecl11],
) -> Result<ReconcileReport11, IvarError11> {
    let mut seen: Vec<&str> = Vec::new();
    for ivar in ivars {
        if seen.contains(&ivar.name.as_str()) {
            return Err(IvarError11::Duplicate(ivar.name.clone()));
        }
        seen.push(&ivar.name);
        if ivar.size == 0 {
            return Err(IvarError11::ZeroSize(ivar.name.clone()));
        }
        if !ivar.alignment.is_power_of_two() || ivar.alignment > 16 {
            return Err(IvarError11::BadAlignment(ivar.name.clone()));
        }
    }
    let mut by_compile: Vec<&IvarDecl11> = ivars.iter().collect();
    by_compile.sort_by_key(|ivar| ivar.compile_offset);
    for pair in by_compile.windows(2) {
        if pair[0].compile_offset + pair[0].size > pair[1].compile_offset {
            return Err(IvarError11::CompileOverlap {
                first: pair[0].name.clone(),
                second: pair[1].name.clone(),
            });
        }
    }
    let mut cursor = superclass_size;
    let mut plans = Vec::new();
    for ivar in ivars {
        let offset = align_up11(cursor, ivar.alignment);
        if !ivar.has_offset_var && offset != ivar.compile_offset {
            return Err(IvarError11::FragileMoved {
                name: ivar.name.clone(),
                expected: ivar.compile_offset,
                computed: offset,
            });
        }
        plans.push(IvarPlan11 {
            name: ivar.name.clone(),
            old_offset: ivar.compile_offset,
            new_offset: offset,
            shifted: offset != ivar.compile_offset,
            write_var: ivar.has_offset_var && offset != ivar.compile_offset,
        });
        cursor = offset + ivar.size;
    }
    let writes = plans.iter().filter(|plan| plan.write_var).count();
    Ok(ReconcileReport11 {
        plans,
        instance_size: align_up11(cursor, 8),
        superclass_delta: superclass_size as i64 - expected_superclass_size as i64,
        writes,
    })
}

/// Write the changed offset variables. Returns the
/// number written.
pub fn apply_reconcile11(
    report: &ReconcileReport11,
    offset_vars: &mut HashMap<String, u64>,
) -> usize {
    let mut writes = 0;
    for plan in &report.plans {
        if plan.write_var {
            offset_vars.insert(plan.name.clone(), plan.new_offset);
            writes += 1;
        }
    }
    writes
}

// ---------------------------------------------------------------
// Shared class/method shapes
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Method11 {
    pub selector: String,
    pub imp: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassMethods11 {
    pub name: String,
    pub superclass: Option<String>,
    pub methods: Vec<Method11>,
    pub class_methods: Vec<Method11>,
}

impl ClassMethods11 {
    pub fn own_imp11(&self, selector: &str, class_method: bool) -> Option<u64> {
        let list = if class_method {
            &self.class_methods
        } else {
            &self.methods
        };
        list.iter()
            .find(|method| method.selector == selector)
            .map(|method| method.imp)
    }

    fn set_own_imp11(&mut self, selector: &str, class_method: bool, imp: u64) {
        let list = if class_method {
            &mut self.class_methods
        } else {
            &mut self.methods
        };
        if let Some(method) = list.iter_mut().find(|m| m.selector == selector) {
            method.imp = imp;
        } else {
            list.push(Method11 {
                selector: selector.to_string(),
                imp,
            });
        }
    }
}

// ---------------------------------------------------------------
// Swizzling exchange safety
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwizzleError11 {
    UnknownClass(String),
    DuplicateClass(String),
    MissingMethod { class: String, selector: String },
    AlreadySwizzled { first: String, second: String },
    NotSwizzled,
    SameMethod,
    Cycle(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwizzleStep11 {
    /// Copy an inherited IMP into the subclass so
    /// the exchange leaves the superclass untouched.
    AddDown {
        class: String,
        selector: String,
        imp: u64,
        from: String,
    },
    Exchange {
        first_class: String,
        first_selector: String,
        second_class: String,
        second_selector: String,
    },
    Invalidate { class: String, selector: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwizzlePlan11 {
    pub steps: Vec<SwizzleStep11>,
    /// (class, selector) caches the exchange
    /// invalidates: classes whose resolution of the
    /// selector passes through an exchanged class.
    pub invalidated: Vec<(String, String)>,
    pub restored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SwizzleKey11 {
    first_class: String,
    first_selector: String,
    second_class: String,
    second_selector: String,
    class_method: bool,
}

/// Method tables with guarded IMP exchanges:
/// add-down for inherited methods, double-exchange
/// refusal, restore, and cache-invalidation
/// reporting.
#[derive(Debug, Default)]
pub struct SwizzleGuard11 {
    classes: HashMap<String, ClassMethods11>,
    active: HashMap<SwizzleKey11, ()>,
}

impl SwizzleGuard11 {
    pub fn new11() -> Self {
        Self::default()
    }

    pub fn add_class11(&mut self, class: ClassMethods11) -> Result<(), SwizzleError11> {
        if self.classes.contains_key(&class.name) {
            return Err(SwizzleError11::DuplicateClass(class.name));
        }
        self.classes.insert(class.name.clone(), class);
        Ok(())
    }

    fn chain11(&self, class: &str) -> Result<Vec<String>, SwizzleError11> {
        let mut chain = Vec::new();
        let mut current = class.to_string();
        loop {
            if chain.contains(&current) {
                let index = chain.iter().position(|c| *c == current).unwrap();
                let mut cycle = chain[index..].to_vec();
                cycle.push(current);
                return Err(SwizzleError11::Cycle(cycle));
            }
            let record = self
                .classes
                .get(&current)
                .ok_or_else(|| SwizzleError11::UnknownClass(current.clone()))?;
            chain.push(current.clone());
            match &record.superclass {
                Some(superclass) => current = superclass.clone(),
                None => return Ok(chain),
            }
        }
    }

    /// Resolve a selector from `class` upward:
    /// (owning class, IMP).
    pub fn resolve11(
        &self,
        class: &str,
        selector: &str,
        class_method: bool,
    ) -> Option<(String, u64)> {
        let chain = self.chain11(class).ok()?;
        for name in chain {
            if let Some(imp) = self.classes[&name].own_imp11(selector, class_method) {
                return Some((name, imp));
            }
        }
        None
    }

    pub fn imp11(&self, class: &str, selector: &str, class_method: bool) -> Option<u64> {
        self.resolve11(class, selector, class_method)
            .map(|(_, imp)| imp)
    }

    pub fn own_imp11(&self, class: &str, selector: &str, class_method: bool) -> Option<u64> {
        self.classes
            .get(class)
            .and_then(|record| record.own_imp11(selector, class_method))
    }

    fn key11(
        first_class: &str,
        first_selector: &str,
        second_class: &str,
        second_selector: &str,
        class_method: bool,
    ) -> SwizzleKey11 {
        let first = (first_class.to_string(), first_selector.to_string());
        let second = (second_class.to_string(), second_selector.to_string());
        let (low, high) = if first <= second {
            (first, second)
        } else {
            (second, first)
        };
        SwizzleKey11 {
            first_class: low.0,
            first_selector: low.1,
            second_class: high.0,
            second_selector: high.1,
            class_method,
        }
    }

    /// Classes whose resolution of `selector` passes
    /// through `target`: `target` itself and its
    /// descendants that do not override the selector
    /// below `target`.
    fn affected11(
        &self,
        target: &str,
        selector: &str,
        class_method: bool,
    ) -> Vec<(String, String)> {
        let mut affected = Vec::new();
        let mut names: Vec<&String> = self.classes.keys().collect();
        names.sort();
        for name in names {
            let Ok(chain) = self.chain11(name) else {
                continue;
            };
            let Some(position) = chain.iter().position(|c| c == target) else {
                continue;
            };
            let overridden_below = chain[..position]
                .iter()
                .any(|c| self.classes[c].own_imp11(selector, class_method).is_some());
            if !overridden_below {
                affected.push((name.clone(), selector.to_string()));
            }
        }
        affected
    }

    /// Exchange two IMPs, adding down inherited
    /// methods first. Exchanging an already-swizzled
    /// pair refuses unless `allow_restore` marks the
    /// exchange as the restore.
    pub fn exchange11(
        &mut self,
        first_class: &str,
        first_selector: &str,
        second_class: &str,
        second_selector: &str,
        class_method: bool,
        allow_restore: bool,
    ) -> Result<SwizzlePlan11, SwizzleError11> {
        if first_class == second_class && first_selector == second_selector {
            return Err(SwizzleError11::SameMethod);
        }
        let key = Self::key11(
            first_class,
            first_selector,
            second_class,
            second_selector,
            class_method,
        );
        let restoring = self.active.contains_key(&key);
        if restoring && !allow_restore {
            return Err(SwizzleError11::AlreadySwizzled {
                first: format!("{first_class} {first_selector}"),
                second: format!("{second_class} {second_selector}"),
            });
        }
        let (first_owner, first_imp) = self.resolve11(first_class, first_selector, class_method).ok_or_else(|| {
            SwizzleError11::MissingMethod {
                class: first_class.to_string(),
                selector: first_selector.to_string(),
            }
        })?;
        let (second_owner, second_imp) = self.resolve11(second_class, second_selector, class_method).ok_or_else(|| {
            SwizzleError11::MissingMethod {
                class: second_class.to_string(),
                selector: second_selector.to_string(),
            }
        })?;
        let mut steps = Vec::new();
        for (class, selector, owner, imp) in [
            (first_class, first_selector, &first_owner, first_imp),
            (second_class, second_selector, &second_owner, second_imp),
        ] {
            if owner != class {
                steps.push(SwizzleStep11::AddDown {
                    class: class.to_string(),
                    selector: selector.to_string(),
                    imp,
                    from: owner.clone(),
                });
                self.classes
                    .get_mut(class)
                    .unwrap()
                    .set_own_imp11(selector, class_method, imp);
            }
        }
        self.classes
            .get_mut(first_class)
            .unwrap()
            .set_own_imp11(first_selector, class_method, second_imp);
        self.classes
            .get_mut(second_class)
            .unwrap()
            .set_own_imp11(second_selector, class_method, first_imp);
        steps.push(SwizzleStep11::Exchange {
            first_class: first_class.to_string(),
            first_selector: first_selector.to_string(),
            second_class: second_class.to_string(),
            second_selector: second_selector.to_string(),
        });
        let mut invalidated = self.affected11(first_class, first_selector, class_method);
        invalidated.extend(self.affected11(second_class, second_selector, class_method));
        invalidated.sort();
        invalidated.dedup();
        for (class, selector) in &invalidated {
            steps.push(SwizzleStep11::Invalidate {
                class: class.clone(),
                selector: selector.clone(),
            });
        }
        if restoring {
            self.active.remove(&key);
        } else {
            self.active.insert(key, ());
        }
        Ok(SwizzlePlan11 {
            steps,
            invalidated,
            restored: restoring,
        })
    }

    /// Restore a swizzled pair by exchanging back.
    /// Added-down methods stay, now holding the
    /// original IMPs.
    pub fn restore11(
        &mut self,
        first_class: &str,
        first_selector: &str,
        second_class: &str,
        second_selector: &str,
        class_method: bool,
    ) -> Result<SwizzlePlan11, SwizzleError11> {
        let key = Self::key11(
            first_class,
            first_selector,
            second_class,
            second_selector,
            class_method,
        );
        if !self.active.contains_key(&key) {
            return Err(SwizzleError11::NotSwizzled);
        }
        self.exchange11(
            first_class,
            first_selector,
            second_class,
            second_selector,
            class_method,
            true,
        )
    }

    pub fn is_swizzled11(
        &self,
        first_class: &str,
        first_selector: &str,
        second_class: &str,
        second_selector: &str,
        class_method: bool,
    ) -> bool {
        self.active.contains_key(&Self::key11(
            first_class,
            first_selector,
            second_class,
            second_selector,
            class_method,
        ))
    }
}

// ---------------------------------------------------------------
// Category collision resolution
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryDef11 {
    pub category: String,
    pub class: String,
    pub selector: String,
    pub imp: u64,
    pub class_method: bool,
    pub load_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source11 {
    Own,
    Category(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowReason11 {
    CategoryOverridesOwn,
    LaterCategoryWins,
    SubclassLevelWins,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Winner11 {
    pub source: Source11,
    pub imp: u64,
    pub level: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadowed11 {
    pub source: Source11,
    pub imp: u64,
    pub level: String,
    pub reason: ShadowReason11,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionReport11 {
    pub winner: Option<Winner11>,
    pub shadowed: Vec<Shadowed11>,
}

/// Resolve one selector against own methods and
/// category definitions. The walk goes from the
/// class upward; the first level with any definition
/// wins, and at that level the last-loaded category
/// beats the own method and earlier categories.
/// Definitions above the winning level are shadowed
/// by the subclass level.
pub fn resolve_collision11(
    classes: &[ClassMethods11],
    categories: &[CategoryDef11],
    class: &str,
    selector: &str,
    class_method: bool,
) -> Result<CollisionReport11, SwizzleError11> {
    let by_name: HashMap<&str, &ClassMethods11> =
        classes.iter().map(|c| (c.name.as_str(), c)).collect();
    let mut chain = Vec::new();
    let mut current = class.to_string();
    loop {
        if chain.contains(&current) {
            let index = chain.iter().position(|c| *c == current).unwrap();
            let mut cycle = chain[index..].to_vec();
            cycle.push(current);
            return Err(SwizzleError11::Cycle(cycle));
        }
        let record = by_name
            .get(current.as_str())
            .ok_or_else(|| SwizzleError11::UnknownClass(current.clone()))?;
        chain.push(current.clone());
        match &record.superclass {
            Some(superclass) => current = superclass.clone(),
            None => break,
        }
    }
    let mut winner: Option<Winner11> = None;
    let mut shadowed = Vec::new();
    for level in &chain {
        let record = by_name[level.as_str()];
        let own = record.own_imp11(selector, class_method);
        let mut defs: Vec<&CategoryDef11> = categories
            .iter()
            .filter(|def| {
                def.class == *level && def.selector == selector && def.class_method == class_method
            })
            .collect();
        defs.sort_by_key(|def| def.load_index);
        if own.is_none() && defs.is_empty() {
            continue;
        }
        if winner.is_none() {
            match defs.last() {
                Some(last) => {
                    winner = Some(Winner11 {
                        source: Source11::Category(last.category.clone()),
                        imp: last.imp,
                        level: level.clone(),
                    });
                    if let Some(imp) = own {
                        shadowed.push(Shadowed11 {
                            source: Source11::Own,
                            imp,
                            level: level.clone(),
                            reason: ShadowReason11::CategoryOverridesOwn,
                        });
                    }
                    for def in &defs[..defs.len() - 1] {
                        shadowed.push(Shadowed11 {
                            source: Source11::Category(def.category.clone()),
                            imp: def.imp,
                            level: level.clone(),
                            reason: ShadowReason11::LaterCategoryWins,
                        });
                    }
                }
                None => {
                    winner = Some(Winner11 {
                        source: Source11::Own,
                        imp: own.unwrap(),
                        level: level.clone(),
                    });
                }
            }
        } else {
            if let Some(imp) = own {
                shadowed.push(Shadowed11 {
                    source: Source11::Own,
                    imp,
                    level: level.clone(),
                    reason: ShadowReason11::SubclassLevelWins,
                });
            }
            for def in defs {
                shadowed.push(Shadowed11 {
                    source: Source11::Category(def.category.clone()),
                    imp: def.imp,
                    level: level.clone(),
                    reason: ShadowReason11::SubclassLevelWins,
                });
            }
        }
    }
    Ok(CollisionReport11 { winner, shadowed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_class(name: &str, superclass: Option<&str>, implements: bool) -> ClassInit11 {
        ClassInit11 {
            name: name.to_string(),
            superclass: superclass.map(|s| s.to_string()),
            implements_initialize: implements,
        }
    }

    fn gate11() -> InitializeGate11 {
        let mut gate = InitializeGate11::new11();
        gate.add_class11(init_class("Root", None, true)).unwrap();
        gate.add_class11(init_class("Mid", Some("Root"), false)).unwrap();
        gate.add_class11(init_class("Leaf", Some("Mid"), true)).unwrap();
        gate
    }

    #[test]
    fn initialize_runs_superclass_first_with_inherited_impl() {
        let mut gate = gate11();
        let MessageGate11::Initialize(calls) = gate.message11("Leaf").unwrap() else {
            panic!("expected initialize calls");
        };
        assert_eq!(
            calls,
            vec![
                InitializeCall11 {
                    receiver: "Root".to_string(),
                    impl_owner: "Root".to_string(),
                },
                InitializeCall11 {
                    receiver: "Mid".to_string(),
                    impl_owner: "Root".to_string(),
                },
                InitializeCall11 {
                    receiver: "Leaf".to_string(),
                    impl_owner: "Leaf".to_string(),
                },
            ]
        );
        gate.finish11("Root").unwrap();
        gate.finish11("Mid").unwrap();
        gate.finish11("Leaf").unwrap();
        assert_eq!(gate.message11("Leaf").unwrap(), MessageGate11::Ready);
        assert_eq!(gate.stats11().initialize_calls, 3);
    }

    #[test]
    fn initialize_once_and_subclass_message_initializes_chain() {
        let mut gate = gate11();
        let MessageGate11::Initialize(calls) = gate.message11("Mid").unwrap() else {
            panic!("expected initialize calls");
        };
        assert_eq!(calls.len(), 2);
        gate.finish11("Root").unwrap();
        gate.finish11("Mid").unwrap();
        // Leaf still initializes on its first message,
        // without re-running Root or Mid.
        let MessageGate11::Initialize(calls) = gate.message11("Leaf").unwrap() else {
            panic!("expected initialize calls");
        };
        assert_eq!(
            calls,
            vec![InitializeCall11 {
                receiver: "Leaf".to_string(),
                impl_owner: "Leaf".to_string(),
            }]
        );
        gate.finish11("Leaf").unwrap();
        assert_eq!(gate.message11("Root").unwrap(), MessageGate11::Ready);
    }

    #[test]
    fn message_during_initialize_is_reentrant() {
        let mut gate = gate11();
        let MessageGate11::Initialize(_) = gate.message11("Leaf").unwrap() else {
            panic!("expected initialize calls");
        };
        assert_eq!(gate.message11("Root").unwrap(), MessageGate11::Reentrant);
        assert_eq!(gate.stats11().reentrant_messages, 1);
        assert!(gate.finish11("Leaf").is_err());
        gate.finish11("Root").unwrap();
        gate.finish11("Mid").unwrap();
        gate.finish11("Leaf").unwrap();
        assert!(gate.finish11("Leaf").is_err());
    }

    #[test]
    fn initialize_cycle_and_unknown_refused() {
        let mut gate = InitializeGate11::new11();
        gate.add_class11(init_class("A", Some("B"), true)).unwrap();
        gate.add_class11(init_class("B", Some("A"), true)).unwrap();
        assert!(matches!(
            gate.message11("A"),
            Err(InitError11::Cycle(_))
        ));
        assert!(matches!(
            gate.message11("Nope"),
            Err(InitError11::UnknownClass(_))
        ));
        assert!(gate.add_class11(init_class("A", None, false)).is_err());
    }

    #[test]
    fn initialize_without_any_impl_marks_initialized() {
        let mut gate = InitializeGate11::new11();
        gate.add_class11(init_class("Root", None, false)).unwrap();
        gate.add_class11(init_class("Leaf", Some("Root"), false)).unwrap();
        let MessageGate11::Initialize(calls) = gate.message11("Leaf").unwrap() else {
            panic!("expected initialize gate");
        };
        assert!(calls.is_empty());
        gate.finish11("Root").unwrap();
        gate.finish11("Leaf").unwrap();
        assert!(gate.is_initialized11("Leaf"));
    }

    fn ivar(name: &str, size: u64, alignment: u64, offset: u64) -> IvarDecl11 {
        IvarDecl11 {
            name: name.to_string(),
            size,
            alignment,
            compile_offset: offset,
            has_offset_var: true,
        }
    }

    #[test]
    fn superclass_growth_shifts_ivars_and_writes_vars() {
        let ivars = vec![ivar("_a", 8, 8, 16), ivar("_b", 4, 4, 24)];
        let report = reconcile_ivars11(24, 16, &ivars).unwrap();
        assert_eq!(report.superclass_delta, 8);
        assert_eq!(report.plans[0].new_offset, 24);
        assert_eq!(report.plans[1].new_offset, 32);
        assert_eq!(report.instance_size, 40);
        assert_eq!(report.writes, 2);
        let mut vars = HashMap::from([("_a".to_string(), 16), ("_b".to_string(), 24)]);
        assert_eq!(apply_reconcile11(&report, &mut vars), 2);
        assert_eq!(vars["_a"], 24);
        assert_eq!(vars["_b"], 32);
    }

    #[test]
    fn superclass_shrink_and_alignment_padding() {
        let ivars = vec![ivar("_flag", 1, 1, 16), ivar("_ptr", 8, 8, 24)];
        let report = reconcile_ivars11(8, 16, &ivars).unwrap();
        assert_eq!(report.superclass_delta, -8);
        assert_eq!(report.plans[0].new_offset, 8);
        assert_eq!(report.plans[1].new_offset, 16);
        assert_eq!(report.instance_size, 24);
    }

    #[test]
    fn unchanged_superclass_writes_nothing() {
        let ivars = vec![ivar("_a", 8, 8, 16)];
        let report = reconcile_ivars11(16, 16, &ivars).unwrap();
        assert_eq!(report.writes, 0);
        assert!(!report.plans[0].shifted);
        let mut vars = HashMap::from([("_a".to_string(), 16)]);
        assert_eq!(apply_reconcile11(&report, &mut vars), 0);
    }

    #[test]
    fn fragile_ivar_moved_refuses_reconciliation() {
        let mut fragile = ivar("_old", 8, 8, 16);
        fragile.has_offset_var = false;
        let error = reconcile_ivars11(24, 16, &[fragile]).unwrap_err();
        assert_eq!(
            error,
            IvarError11::FragileMoved {
                name: "_old".to_string(),
                expected: 16,
                computed: 24,
            }
        );
        // The same ivar at the expected size loads.
        let mut fragile = ivar("_old", 8, 8, 16);
        fragile.has_offset_var = false;
        assert!(reconcile_ivars11(16, 16, &[fragile]).is_ok());
    }

    #[test]
    fn ivar_validation_refusals() {
        assert!(matches!(
            reconcile_ivars11(16, 16, &[ivar("_a", 8, 8, 16), ivar("_a", 8, 8, 24)]),
            Err(IvarError11::Duplicate(_))
        ));
        assert!(matches!(
            reconcile_ivars11(16, 16, &[ivar("_a", 8, 3, 16)]),
            Err(IvarError11::BadAlignment(_))
        ));
        assert!(matches!(
            reconcile_ivars11(16, 16, &[ivar("_a", 0, 8, 16)]),
            Err(IvarError11::ZeroSize(_))
        ));
        assert!(matches!(
            reconcile_ivars11(16, 16, &[ivar("_a", 8, 8, 16), ivar("_b", 8, 8, 20)]),
            Err(IvarError11::CompileOverlap { .. })
        ));
    }

    fn class11(
        name: &str,
        superclass: Option<&str>,
        methods: &[(&str, u64)],
        class_methods: &[(&str, u64)],
    ) -> ClassMethods11 {
        ClassMethods11 {
            name: name.to_string(),
            superclass: superclass.map(|s| s.to_string()),
            methods: methods
                .iter()
                .map(|(selector, imp)| Method11 {
                    selector: selector.to_string(),
                    imp: *imp,
                })
                .collect(),
            class_methods: class_methods
                .iter()
                .map(|(selector, imp)| Method11 {
                    selector: selector.to_string(),
                    imp: *imp,
                })
                .collect(),
        }
    }

    fn guard11() -> SwizzleGuard11 {
        let mut guard = SwizzleGuard11::new11();
        guard
            .add_class11(class11(
                "Base",
                None,
                &[("draw", 100), ("name", 101)],
                &[("make", 200)],
            ))
            .unwrap();
        guard
            .add_class11(class11("Sub", Some("Base"), &[("draw2", 102)], &[]))
            .unwrap();
        guard
            .add_class11(class11("Leaf", Some("Sub"), &[], &[]))
            .unwrap();
        guard
    }

    #[test]
    fn exchange_swaps_imps() {
        let mut guard = guard11();
        let plan = guard
            .exchange11("Base", "draw", "Base", "name", false, false)
            .unwrap();
        assert!(!plan.restored);
        assert_eq!(guard.imp11("Base", "draw", false), Some(101));
        assert_eq!(guard.imp11("Base", "name", false), Some(100));
        assert!(guard.is_swizzled11("Base", "name", "Base", "draw", false));
    }

    #[test]
    fn add_down_protects_superclass() {
        let mut guard = guard11();
        let plan = guard
            .exchange11("Sub", "draw", "Sub", "draw2", false, false)
            .unwrap();
        assert!(plan.steps.iter().any(|step| matches!(
            step,
            SwizzleStep11::AddDown { class, selector, imp: 100, from }
            if class == "Sub" && selector == "draw" && from == "Base"
        )));
        assert_eq!(guard.imp11("Base", "draw", false), Some(100));
        assert_eq!(guard.imp11("Sub", "draw", false), Some(102));
        assert_eq!(guard.imp11("Sub", "draw2", false), Some(100));
        assert_eq!(guard.own_imp11("Sub", "draw", false), Some(102));
    }

    #[test]
    fn double_exchange_refused_restore_swaps_back() {
        let mut guard = guard11();
        guard
            .exchange11("Base", "draw", "Base", "name", false, false)
            .unwrap();
        assert!(matches!(
            guard.exchange11("Base", "draw", "Base", "name", false, false),
            Err(SwizzleError11::AlreadySwizzled { .. })
        ));
        let plan = guard.restore11("Base", "name", "Base", "draw", false).unwrap();
        assert!(plan.restored);
        assert_eq!(guard.imp11("Base", "draw", false), Some(100));
        assert!(!guard.is_swizzled11("Base", "draw", "Base", "name", false));
        assert!(matches!(
            guard.restore11("Base", "draw", "Base", "name", false),
            Err(SwizzleError11::NotSwizzled)
        ));
    }

    #[test]
    fn invalidation_covers_inheriting_subclasses_only() {
        let mut guard = guard11();
        guard
            .add_class11(class11("Override", Some("Base"), &[("draw", 300)], &[]))
            .unwrap();
        let plan = guard
            .exchange11("Base", "draw", "Base", "name", false, false)
            .unwrap();
        assert!(plan
            .invalidated
            .contains(&("Leaf".to_string(), "draw".to_string())));
        assert!(plan
            .invalidated
            .contains(&("Sub".to_string(), "name".to_string())));
        assert!(!plan
            .invalidated
            .contains(&("Override".to_string(), "draw".to_string())));
        assert!(plan
            .invalidated
            .contains(&("Override".to_string(), "name".to_string())));
    }

    #[test]
    fn swizzle_refusals_and_class_method_namespace() {
        let mut guard = guard11();
        assert!(matches!(
            guard.exchange11("Base", "draw", "Base", "missing", false, false),
            Err(SwizzleError11::MissingMethod { .. })
        ));
        assert!(matches!(
            guard.exchange11("Base", "draw", "Base", "draw", false, false),
            Err(SwizzleError11::SameMethod)
        ));
        // "make" exists only as a class method.
        assert!(guard
            .exchange11("Base", "make", "Base", "draw", false, false)
            .is_err());
        guard
            .add_class11(class11("Other", None, &[], &[("build", 201)]))
            .unwrap();
        guard
            .exchange11("Base", "make", "Other", "build", true, false)
            .unwrap();
        assert_eq!(guard.imp11("Base", "make", true), Some(201));
        assert_eq!(guard.imp11("Base", "make", false), None);
    }

    fn category(
        category: &str,
        class: &str,
        selector: &str,
        imp: u64,
        load_index: usize,
    ) -> CategoryDef11 {
        CategoryDef11 {
            category: category.to_string(),
            class: class.to_string(),
            selector: selector.to_string(),
            imp,
            class_method: false,
            load_index,
        }
    }

    #[test]
    fn category_overrides_own_and_later_category_wins() {
        let classes = vec![class11("Base", None, &[("draw", 100)], &[])];
        let categories = vec![
            category("Early", "Base", "draw", 101, 1),
            category("Late", "Base", "draw", 102, 2),
        ];
        let report = resolve_collision11(&classes, &categories, "Base", "draw", false).unwrap();
        let winner = report.winner.unwrap();
        assert_eq!(winner.source, Source11::Category("Late".to_string()));
        assert_eq!(winner.imp, 102);
        assert_eq!(report.shadowed.len(), 2);
        assert!(report.shadowed.iter().any(|s| {
            s.source == Source11::Own && s.reason == ShadowReason11::CategoryOverridesOwn
        }));
        assert!(report.shadowed.iter().any(|s| {
            s.source == Source11::Category("Early".to_string())
                && s.reason == ShadowReason11::LaterCategoryWins
        }));
    }

    #[test]
    fn subclass_level_beats_superclass_category() {
        let classes = vec![
            class11("Base", None, &[("draw", 100)], &[]),
            class11("Sub", Some("Base"), &[("draw", 200)], &[]),
        ];
        let categories = vec![category("Patch", "Base", "draw", 101, 1)];
        let report = resolve_collision11(&classes, &categories, "Sub", "draw", false).unwrap();
        let winner = report.winner.unwrap();
        assert_eq!(winner.source, Source11::Own);
        assert_eq!(winner.level, "Sub");
        assert_eq!(report.shadowed.len(), 2);
        assert!(report
            .shadowed
            .iter()
            .all(|s| s.reason == ShadowReason11::SubclassLevelWins));
        // From Base the category wins.
        let report = resolve_collision11(&classes, &categories, "Base", "draw", false).unwrap();
        assert_eq!(report.winner.unwrap().imp, 101);
    }

    #[test]
    fn superclass_category_applies_to_subclass_without_definition() {
        let classes = vec![
            class11("Base", None, &[("draw", 100)], &[]),
            class11("Sub", Some("Base"), &[], &[]),
        ];
        let categories = vec![category("Patch", "Base", "draw", 101, 1)];
        let report = resolve_collision11(&classes, &categories, "Sub", "draw", false).unwrap();
        let winner = report.winner.unwrap();
        assert_eq!(winner.imp, 101);
        assert_eq!(winner.level, "Base");
        let report = resolve_collision11(&classes, &categories, "Sub", "missing", false).unwrap();
        assert!(report.winner.is_none());
        assert!(report.shadowed.is_empty());
    }

    #[test]
    fn collision_class_method_namespace_separate() {
        let classes = vec![class11("Base", None, &[("make", 100)], &[("make", 200)])];
        let mut class_category = category("Patch", "Base", "make", 201, 1);
        class_category.class_method = true;
        let report =
            resolve_collision11(&classes, &[class_category], "Base", "make", false).unwrap();
        assert_eq!(report.winner.unwrap().imp, 100);
        let mut class_category = category("Patch", "Base", "make", 201, 1);
        class_category.class_method = true;
        let report =
            resolve_collision11(&classes, &[class_category], "Base", "make", true).unwrap();
        assert_eq!(report.winner.unwrap().imp, 201);
        assert!(resolve_collision11(&classes, &[], "Nope", "make", false).is_err());
    }
}
