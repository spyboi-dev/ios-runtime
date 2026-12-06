//! Survey stub generator (P3): emit guest dylib sources for
//! registry frameworks. Every emitted class is a real guest
//! class whose methods record a census hit in guest memory
//! and return zero of the correct AAPCS64 kind, so callers
//! expecting structs, doubles, or scalars read zeros instead
//! of garbage. Return kinds come from the SDK signature
//! table (signatures.rs, extracted from the iPhoneOS 16.5
//! headers); selectors the table misses fall back to name
//! heuristics, counted in the manifest.
//!
//! The stubs cover exactly the bulk-stub remainder: the
//! host-real surface (dumped by `ipa-audit --dump-real`) and
//! classes defined by real guest dylibs are excluded, so a
//! stub never shadows real behavior.
//!
//! Usage:
//!   guest-stub-gen <framework> <out.m> [--tbd <out.tbd>]
//!                  [--exclude-real <tsv>] [--exclude-classes <txt>]
//!   guest-stub-gen --all <outdir> [--exclude-real <tsv>]
//!                  [--exclude-classes <txt>]
//!   guest-stub-gen --stats

mod signatures;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

const EXCLUDED_LIBRARIES: &[&str] = &["dyld", "libSystem", "libobjc", "libSystem.B"];

/// Classes and symbols the host runtime owns outright. A stub
/// definition would shadow the host's constant-string class
/// machinery and break every guest string literal.
const HOST_OWNED_CLASSES: &[&str] = &["NSObject", "NSConstantString"];
const HOST_OWNED_SYMBOLS: &[&str] = &[
    "__CFConstantStringClassReference",
    "___CFConstantStringClassReference",
    "_CFConstantStringClassReference",
    "_OBJC_CLASS_$_NSConstantString",
    "_OBJC_METACLASS_$_NSConstantString",
    "_OBJC_CLASS_$_NSObject",
    "_OBJC_METACLASS_$_NSObject",
];

/// NSObject basics the host runtime owns. Stubbing these
/// would break identity, refcounting, and introspection for
/// every guest class, so they never get stub IMPs; calls to
/// them stay host-routed and still appear in the census.
const EXCLUDED_SELECTORS: &[&str] = &[
    "class",
    "superclass",
    "self",
    "alloc",
    "allocWithZone:",
    "dealloc",
    "release",
    "retain",
    "autorelease",
    "retainCount",
    "isKindOfClass:",
    "isMemberOfClass:",
    "respondsToSelector:",
    "conformsToProtocol:",
    "description",
    "debugDescription",
    "methodSignatureForSelector:",
    "forwardInvocation:",
    "performSelector:",
    "performSelector:withObject:",
    "performSelector:withObject:withObject:",
    "isProxy",
    "zone",
];

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_selector(selector: &str) -> bool {
    // Registry artifacts to reject: variadic double colons
    // ("otherButtonTitles::") and nullability keywords parsed
    // as method names ("_Nullable"). Every colon-separated
    // part must be a plain identifier.
    if selector.is_empty() || selector.starts_with(':') || selector.contains("::") {
        return false;
    }
    selector.split(':').all(|part| {
        part.is_empty()
            || (is_identifier(part)
                && !matches!(
                    part,
                    "_Nullable" | "_Nonnull" | "_Null_unspecified" | "nullable" | "nonnull"
                ))
    }) && !selector.split(':').next().map(|p| p.is_empty()).unwrap_or(true)
}

// ------------------------------------------------------------------
// Signature kinds

fn kind_c_type(kind: &str) -> String {
    match kind {
        "void" => "void".to_string(),
        "id" => "id".to_string(),
        "bool" => "BOOL".to_string(),
        "int" => "NSInteger".to_string(),
        "double" => "double".to_string(),
        "float" => "float".to_string(),
        "hfa_f1" => "GuestF1".to_string(),
        "hfa_f2" => "GuestF2".to_string(),
        "hfa_f3" => "GuestF3".to_string(),
        "hfa_f4" => "GuestF4".to_string(),
        "hfa_d1" => "GuestD1".to_string(),
        "hfa_d2" => "GuestD2".to_string(),
        "hfa_d3" => "GuestD3".to_string(),
        "hfa_d4" => "GuestD4".to_string(),
        "s8" => "GuestS8".to_string(),
        "s16" => "GuestS16".to_string(),
        "vec8" => "GuestVec8".to_string(),
        "vec16" => "GuestVec16".to_string(),
        other => {
            if let Some(size) = other.strip_prefix("stret:") {
                format!("GuestStret{size}")
            } else {
                "id".to_string()
            }
        }
    }
}

fn kind_is_struct(kind: &str) -> bool {
    kind.starts_with("hfa_")
        || kind == "s8"
        || kind == "s16"
        || kind == "vec8"
        || kind == "vec16"
        || kind.starts_with("stret:")
}

fn struct_preamble(kinds: &BTreeSet<String>) -> String {
    let mut out = String::new();
    for kind in kinds {
        match kind.as_str() {
            "hfa_f1" => out.push_str("typedef struct { float v[1]; } GuestF1;\n"),
            "hfa_f2" => out.push_str("typedef struct { float v[2]; } GuestF2;\n"),
            "hfa_f3" => out.push_str("typedef struct { float v[3]; } GuestF3;\n"),
            "hfa_f4" => out.push_str("typedef struct { float v[4]; } GuestF4;\n"),
            "hfa_d1" => out.push_str("typedef struct { double v[1]; } GuestD1;\n"),
            "hfa_d2" => out.push_str("typedef struct { double v[2]; } GuestD2;\n"),
            "hfa_d3" => out.push_str("typedef struct { double v[3]; } GuestD3;\n"),
            "hfa_d4" => out.push_str("typedef struct { double v[4]; } GuestD4;\n"),
            "s8" => out.push_str("typedef struct { unsigned long long v[1]; } GuestS8;\n"),
            "s16" => out.push_str("typedef struct { unsigned long long v[2]; } GuestS16;\n"),
            "vec8" => out.push_str(
                "typedef int GuestVec8 __attribute__((ext_vector_type(2)));\n",
            ),
            "vec16" => out.push_str(
                "typedef int GuestVec16 __attribute__((ext_vector_type(4)));\n",
            ),
            other => {
                if let Some(size) = other.strip_prefix("stret:") {
                    let n: usize = size.parse().unwrap_or(32);
                    let words = n / 8;
                    let tail = n % 8;
                    if tail == 0 {
                        let _ = writeln!(
                            out,
                            "typedef struct {{ unsigned long long v[{words}]; }} GuestStret{n};"
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "typedef struct {{ unsigned long long v[{words}]; unsigned char tail[{tail}]; }} GuestStret{n};"
                        );
                    }
                }
            }
        }
    }
    out
}

/// SDK-table lookup, then selector fallback, then heuristics.
/// Returns (return_kind, arg_kinds, from_sdk).
fn lookup_signature(class: &str, selector: &str, class_method: bool) -> (String, Vec<String>, bool) {
    let key = (class, selector, class_method);
    if let Ok(idx) = signatures::METHOD_SIGS.binary_search_by(|(c, s, cm, _, _)| {
        (*c, *s, *cm).cmp(&key)
    }) {
        let (_, _, _, ret, args) = signatures::METHOD_SIGS[idx];
        let arg_kinds: Vec<String> = if args.is_empty() {
            Vec::new()
        } else {
            args.split(',').map(str::to_string).collect()
        };
        return (ret.to_string(), arg_kinds, true);
    }
    if let Ok(idx) = signatures::SELECTOR_SIGS.binary_search_by(|(s, _)| (*s).cmp(&selector)) {
        let (_, ret) = signatures::SELECTOR_SIGS[idx];
        return (ret.to_string(), Vec::new(), true);
    }
    (heuristic_return(selector), Vec::new(), false)
}

fn heuristic_return(selector: &str) -> String {
    // Struct-returning names the SDK table should have caught;
    // keep the stret shape so a miss degrades to zeros in the
    // caller's buffer instead of a corrupted stack.
    const STRET32: &[&str] = &[
        "frame", "bounds", "visibleRect", "rect", "contentRect", "contentInset",
        "safeAreaInsets", "layoutMargins", "directionalLayoutMargins", "transform",
        "coordinateRegion", "region", "mapRect", "visibleMapRect",
    ];
    const HFA_D2: &[&str] = &[
        "center", "contentOffset", "contentSize", "size", "intrinsicContentSize",
        "sizeThatFits:", "coordinate", "contentInsetAdjustment",
    ];
    const S16: &[&str] = &[
        "range", "selectedRange", "visibleRange", "rangeOfString:",
        "rangeOfCharacterFromSet:", "rangeOfComposedCharacterSequenceAtIndex:",
    ];
    if STRET32.contains(&selector) {
        return "stret:32".to_string();
    }
    if HFA_D2.contains(&selector) {
        return "hfa_d2".to_string();
    }
    if S16.contains(&selector) {
        return "s16".to_string();
    }
    const VOID_PREFIXES: &[&str] = &[
        "set", "add", "remove", "insert", "append", "delete", "clear", "reset",
        "start", "stop", "cancel", "invalidate", "register", "unregister",
        "present", "dismiss", "push", "pop", "reload", "scroll", "move",
        "update", "apply", "perform", "handle", "send", "write", "save",
        "load", "show", "hide", "begin", "end", "prepare", "configure",
    ];
    if VOID_PREFIXES.iter().any(|p| selector.starts_with(p)) {
        return "void".to_string();
    }
    "id".to_string()
}

fn function_return(name: &str) -> (String, bool) {
    if let Ok(idx) = signatures::FUNC_SIGS.binary_search_by(|(n, _)| (*n).cmp(&name)) {
        return (signatures::FUNC_SIGS[idx].1.to_string(), true);
    }
    ("int".to_string(), false)
}

// ------------------------------------------------------------------
// Ownership, superclasses, dependencies

/// class -> owning framework. Duplicate names (AppKit/UIKit
/// overlap) get one owner: AppKit loses, then alphabetical.
fn class_owners() -> HashMap<&'static str, &'static str> {
    let mut candidates: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
    for (framework, name, _) in api_registry::CLASSES {
        candidates.entry(name).or_default().push(framework);
    }
    let mut owners = HashMap::new();
    for (name, mut frameworks) in candidates {
        frameworks.sort_by(|a, b| {
            let rank = |f: &str| (f == "AppKit", f.to_string());
            rank(a).cmp(&rank(b))
        });
        frameworks.dedup();
        owners.insert(name, frameworks[0]);
    }
    owners
}

fn superclass_of(framework: &str, class: &str) -> &'static str {
    for (fw, name, superclass) in api_registry::CLASSES {
        if *fw == framework && *name == class {
            return superclass;
        }
    }
    ""
}

fn normalize_superclass(raw: &'static str, class: &str) -> Option<&'static str> {
    if raw.is_empty() || raw == class || raw == "NSObject" {
        return None;
    }
    if !is_identifier(raw) || raw.ends_with("Protocol") || raw == "SendableMetatype" {
        return None;
    }
    Some(raw)
}

pub struct Exclusions {
    pub selectors: HashSet<(String, String)>,
    pub routed_classes: HashSet<String>,
    pub symbols: HashSet<String>,
    pub classes: HashSet<String>,
}

impl Exclusions {
    fn empty() -> Self {
        Exclusions {
            selectors: HashSet::new(),
            routed_classes: HashSet::new(),
            symbols: HashSet::new(),
            classes: HashSet::new(),
        }
    }

    fn load_real_tsv(&mut self, path: &str) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        for line in text.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            match parts.as_slice() {
                ["selector", class, selector] => {
                    self.selectors
                        .insert((class.to_string(), selector.to_string()));
                }
                ["class", class] => {
                    self.routed_classes.insert(class.to_string());
                }
                ["symbol", symbol] => {
                    self.symbols.insert(symbol.to_string());
                    self.symbols.insert(symbol.trim_start_matches('_').to_string());
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn load_classes(&mut self, path: &str) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        for line in text.lines() {
            let name = line.trim();
            if !name.is_empty() {
                self.classes.insert(name.to_string());
            }
        }
        Ok(())
    }
}

struct FrameworkPlan {
    classes: Vec<&'static str>,
    /// class -> superclass class name to declare (None = NSObject root)
    superclasses: HashMap<&'static str, Option<&'static str>>,
    deps: BTreeSet<String>,
    cycle_fallbacks: Vec<String>,
    host_superclasses: BTreeSet<String>,
}

fn plan_frameworks(
    owners: &HashMap<&'static str, &'static str>,
    exclusions: &Exclusions,
) -> BTreeMap<&'static str, FrameworkPlan> {
    // Candidate superclass edges per framework.
    let mut wanted_deps: BTreeMap<&'static str, BTreeSet<&'static str>> = BTreeMap::new();
    let mut plans: BTreeMap<&'static str, FrameworkPlan> = BTreeMap::new();

    let mut frameworks: BTreeSet<&'static str> = BTreeSet::new();
    for (framework, _, _) in api_registry::CLASSES {
        frameworks.insert(framework);
    }
    for (library, _) in api_registry::FUNCTIONS {
        frameworks.insert(library);
    }
    for (framework, _) in api_registry::CONSTANTS {
        frameworks.insert(framework);
    }

    for framework in &frameworks {
        if EXCLUDED_LIBRARIES.contains(framework) {
            continue;
        }
        let mut classes: Vec<&'static str> = api_registry::CLASSES
            .iter()
            .filter(|(fw, name, _)| fw == framework && owners.get(name) == Some(framework))
            .map(|(_, name, _)| *name)
            .filter(|name| is_identifier(name) && !HOST_OWNED_CLASSES.contains(name))
            .filter(|name| !exclusions.classes.contains(*name))
            .collect();
        classes.sort_unstable();
        classes.dedup();
        let mut superclasses: HashMap<&'static str, Option<&'static str>> = HashMap::new();
        let mut deps = BTreeSet::new();
        for class in &classes {
            let raw = superclass_of(framework, class);
            let sup = normalize_superclass(raw, class).and_then(|sup| {
                if exclusions.classes.contains(sup) {
                    // Superclass defined by a real guest dylib or
                    // the host: declare it, no framework dep.
                    return Some(sup);
                }
                match owners.get(sup) {
                    Some(owner) if *owner == *framework => Some(sup),
                    Some(owner) => {
                        deps.insert(*owner);
                        Some(sup)
                    }
                    None => None,
                }
            });
            superclasses.insert(class, sup);
        }
        wanted_deps.insert(framework, deps);
        plans.insert(
            framework,
            FrameworkPlan {
                classes,
                superclasses,
                deps: BTreeSet::new(),
                cycle_fallbacks: Vec::new(),
                host_superclasses: BTreeSet::new(),
            },
        );
    }

    // Break dependency cycles deterministically: accept edges
    // in sorted order only when they create no cycle.
    fn reaches(graph: &BTreeMap<&'static str, BTreeSet<&'static str>>, from: &str, to: &str) -> bool {
        let mut stack = vec![from];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(node) = stack.pop() {
            if node == to {
                return true;
            }
            if seen.insert(node) {
                if let Some(next) = graph.get(node) {
                    stack.extend(next.iter().copied());
                }
            }
        }
        false
    }
    let mut kept: BTreeMap<&'static str, BTreeSet<&'static str>> = BTreeMap::new();
    let mut edges: Vec<(&'static str, &'static str)> = Vec::new();
    for (framework, deps) in &wanted_deps {
        for dep in deps {
            if dep != framework && plans.contains_key(dep) {
                edges.push((framework, dep));
            }
        }
    }
    edges.sort_unstable();
    let mut dropped: BTreeSet<(&'static str, &'static str)> = BTreeSet::new();
    for (framework, dep) in edges {
        if reaches(&kept, dep, framework) {
            dropped.insert((framework, dep));
        } else {
            kept.entry(framework).or_default().insert(dep);
        }
    }
    for (framework, plan) in plans.iter_mut() {
        if let Some(deps) = kept.get(framework) {
            plan.deps = deps.iter().map(|d| d.to_string()).collect();
        }
        for class in plan.classes.clone() {
            if let Some(Some(sup)) = plan.superclasses.get(class).copied() {
                if exclusions.classes.contains(sup) || !owners.contains_key(sup) {
                    plan.host_superclasses.insert(sup.to_string());
                    continue;
                }
                let owner = owners[sup];
                if owner != *framework && dropped.contains(&(framework, owner)) {
                    plan.superclasses.insert(class, None);
                    plan.cycle_fallbacks.push(class.to_string());
                }
            }
        }
        plan.cycle_fallbacks.sort();
    }
    plans
}

/// Emission order: superclasses before subclasses within the
/// framework; intra-framework cycles fall back to NSObject.
fn emission_order(plan: &FrameworkPlan) -> Vec<(&'static str, Option<&'static str>)> {
    let in_framework: HashSet<&str> = plan.classes.iter().copied().collect();
    let mut order: Vec<(&'static str, Option<&'static str>)> = Vec::new();
    let mut done: HashSet<&str> = HashSet::new();
    let mut visiting: HashSet<&str> = HashSet::new();
    fn visit(
        class: &'static str,
        plan: &FrameworkPlan,
        in_framework: &HashSet<&str>,
        done: &mut HashSet<&str>,
        visiting: &mut HashSet<&str>,
        order: &mut Vec<(&'static str, Option<&'static str>)>,
    ) {
        if done.contains(class) {
            return;
        }
        if !visiting.insert(class) {
            return; // cycle: caller falls back
        }
        let sup = plan.superclasses.get(class).copied().flatten();
        let mut effective = sup;
        if let Some(sup) = sup {
            if in_framework.contains(sup) {
                if visiting.contains(sup) {
                    effective = None;
                } else {
                    visit(sup, plan, in_framework, done, visiting, order);
                    if !done.contains(sup) {
                        effective = None;
                    }
                }
            }
        }
        visiting.remove(class);
        done.insert(class);
        order.push((class, effective));
    }
    let mut sorted = plan.classes.clone();
    sorted.sort_unstable();
    for class in sorted {
        visit(class, plan, &in_framework, &mut done, &mut visiting, &mut order);
    }
    order
}

// ------------------------------------------------------------------
// Generation

pub struct Generated {
    pub source: String,
    pub tbd: String,
    pub classes: usize,
    pub methods: usize,
    pub typed_methods: usize,
    pub heuristic_methods: usize,
    pub functions: usize,
    pub typed_functions: usize,
    pub constants: usize,
    pub skipped: usize,
    pub excluded_real: usize,
}

const SURVEY_PREAMBLE: &str = "\
typedef long NSInteger;\n\
typedef unsigned long NSUInteger;\n\n\
@interface NSObject {\n    Class isa;\n}\n\
+ (id)alloc;\n- (id)init;\n@end\n\n\
#define GUEST_SURVEY_SLOTS 8192\n\
typedef struct {\n    const char *key;\n    NSUInteger hits;\n} GuestSurveySlot;\n\
static GuestSurveySlot guest_survey_slots[GUEST_SURVEY_SLOTS];\n\
static NSUInteger guest_survey_total_hits = 0;\n\n\
static NSUInteger guest_survey_hash(const char *key) {\n\
    NSUInteger hash = 1469598103934665603UL;\n\
    for (const char *p = key; *p; p++) {\n\
        hash ^= (unsigned char)*p;\n\
        hash *= 1099511628211UL;\n\
    }\n\
    return hash & (GUEST_SURVEY_SLOTS - 1);\n\
}\n\n\
static int guest_survey_key_equal(const char *a, const char *b) {\n\
    NSUInteger i = 0;\n\
    while (a[i] && b[i] && a[i] == b[i]) {\n        i++;\n    }\n\
    return a[i] == 0 && b[i] == 0;\n\
}\n\n\
static void guest_survey_trap(const char *key) {\n\
    guest_survey_total_hits++;\n\
    NSUInteger at = guest_survey_hash(key);\n\
    for (NSUInteger probe = 0; probe < GUEST_SURVEY_SLOTS; probe++) {\n\
        GuestSurveySlot *slot = &guest_survey_slots[(at + probe) & (GUEST_SURVEY_SLOTS - 1)];\n\
        if (!slot->key) {\n            slot->key = key;\n\
            slot->hits = 1;\n\
            return;\n\
        }\n\
        if (slot->key == key || guest_survey_key_equal(slot->key, key)) {\n\
            slot->hits++;\n\
            return;\n\
        }\n\
    }\n\
}\n\n\
NSUInteger guest_survey_total(void) {\n    return guest_survey_total_hits;\n}\n\n\
NSUInteger guest_survey_distinct(void) {\n\
    NSUInteger count = 0;\n\
    for (NSUInteger i = 0; i < GUEST_SURVEY_SLOTS; i++) {\n\
        if (guest_survey_slots[i].key) {\n            count++;\n        }\n    }\n\
    return count;\n}\n\n\
NSUInteger guest_survey_hits_for(const char *key) {\n\
    NSUInteger at = guest_survey_hash(key);\n\
    for (NSUInteger probe = 0; probe < GUEST_SURVEY_SLOTS; probe++) {\n\
        GuestSurveySlot *slot = &guest_survey_slots[(at + probe) & (GUEST_SURVEY_SLOTS - 1)];\n\
        if (!slot->key) {\n            return 0;\n        }\n\
        if (guest_survey_key_equal(slot->key, key)) {\n            return slot->hits;\n        }\n    }\n\
    return 0;\n}\n\n\
NSUInteger guest_survey_slot_count(void) {\n    return GUEST_SURVEY_SLOTS;\n}\n\n\
const char *guest_survey_key_at(NSUInteger slot) {\n\
    if (slot >= GUEST_SURVEY_SLOTS) {\n        return (const char *)0;\n\
    }\n\
    return guest_survey_slots[slot].key;\n\
}\n\n\
NSUInteger guest_survey_hits_at(NSUInteger slot) {\n\
    if (slot >= GUEST_SURVEY_SLOTS) {\n        return 0;\n\
    }\n\
    return guest_survey_slots[slot].hits;\n\
}\n\n";

fn method_decl(
    selector: &str,
    class_method: bool,
    ret_kind: &str,
    arg_kinds: &[String],
) -> String {
    let sign = if class_method { "+" } else { "-" };
    let mut decl = format!("{sign} ({})", kind_c_type(ret_kind));
    let colon_count = selector.matches(':').count();
    let mut arg = 0usize;
    for part in selector.split(':') {
        if part.is_empty() {
            continue;
        }
        if arg > 0 {
            decl.push(' ');
        }
        decl.push_str(part);
        if colon_count > 0 && arg < colon_count {
            let kind = arg_kinds.get(arg).map(String::as_str).unwrap_or("id");
            let _ = write!(decl, ":({})a{arg}", kind_c_type(kind));
            arg += 1;
        }
    }
    decl
}

fn method_body(class: &str, selector: &str, class_method: bool, ret_kind: &str) -> String {
    let key = if class_method {
        format!("+{class}:{selector}")
    } else {
        format!("{class}:{selector}")
    };
    let mut body = format!("    guest_survey_trap(\"{key}\");\n");
    // Identity-preserving exceptions: an init that returns
    // nil breaks every [[Class alloc] init] chain, and a copy
    // that returns nil breaks value semantics callers rely
    // on. Returning self keeps object graphs alive while the
    // census still records the call.
    if !class_method && (selector == "init" || selector.starts_with("initWith")) {
        body.push_str("    return self;\n");
        return body;
    }
    if class_method && selector == "new" {
        body.push_str("    return [[self alloc] init];\n");
        return body;
    }
    if !class_method
        && matches!(
            selector,
            "copy" | "mutableCopy" | "copyWithZone:" | "mutableCopyWithZone:"
        )
    {
        body.push_str("    return self;\n");
        return body;
    }
    match ret_kind {
        "void" => {}
        "id" => body.push_str("    return (id)0;\n"),
        "bool" => body.push_str("    return (BOOL)0;\n"),
        "int" => body.push_str("    return (NSInteger)0;\n"),
        "double" => body.push_str("    return 0.0;\n"),
        "float" => body.push_str("    return 0.0f;\n"),
        "vec8" => body.push_str("    return (GuestVec8){0, 0};\n"),
        "vec16" => body.push_str("    return (GuestVec16){0, 0, 0, 0};\n"),
        kind if kind_is_struct(kind) => {
            let ty = kind_c_type(kind);
            let _ = writeln!(body, "    {ty} result = {{0}};");
            body.push_str("    return result;\n");
        }
        _ => body.push_str("    return (id)0;\n"),
    }
    body
}

pub fn generate(
    framework: &str,
    plan: &FrameworkPlan,
    exclusions: &Exclusions,
    include_functions: bool,
) -> Generated {
    let order = emission_order(plan);
    let in_framework: HashSet<&str> = plan.classes.iter().copied().collect();

    // First pass: collect methods per class so the struct
    // preamble covers every kind used.
    struct MethodInfo {
        selector: &'static str,
        class_method: bool,
        ret: String,
        args: Vec<String>,
        from_sdk: bool,
    }
    let mut per_class: Vec<(&'static str, Option<&'static str>, Vec<MethodInfo>)> = Vec::new();
    let mut kinds: BTreeSet<String> = BTreeSet::new();
    let mut methods = 0usize;
    let mut typed_methods = 0usize;
    let mut heuristic_methods = 0usize;
    let mut skipped = 0usize;
    let mut excluded_real = 0usize;
    for (class, superclass) in &order {
        let mut selectors: Vec<(&str, bool)> = api_registry::selectors_of(class)
            .into_iter()
            .filter(|(selector, _)| {
                if is_selector(selector) {
                    true
                } else {
                    skipped += 1;
                    false
                }
            })
            .collect();
        selectors.sort_unstable();
        selectors.dedup();
        let mut infos = Vec::new();
        for (selector, class_method) in selectors {
            if EXCLUDED_SELECTORS.contains(&selector) {
                continue;
            }
            if exclusions
                .selectors
                .contains(&(class.to_string(), selector.to_string()))
            {
                excluded_real += 1;
                continue;
            }
            let (ret, args, from_sdk) = lookup_signature(class, selector, class_method);
            kinds.insert(ret.clone());
            for arg in &args {
                kinds.insert(arg.clone());
            }
            if from_sdk {
                typed_methods += 1;
            } else {
                heuristic_methods += 1;
            }
            methods += 1;
            infos.push(MethodInfo {
                selector,
                class_method,
                ret,
                args,
                from_sdk,
            });
        }
        per_class.push((class, *superclass, infos));
    }

    // Functions and constants.
    let mut function_rows: Vec<(&str, String, bool)> = Vec::new();
    let mut constant_rows: Vec<&str> = Vec::new();
    if include_functions {
        let mut fns: Vec<&str> = api_registry::FUNCTIONS
            .iter()
            .filter(|(library, _)| *library == framework)
            .map(|(_, symbol)| *symbol)
            .collect();
        fns.sort_unstable();
        fns.dedup();
        let mut seen: HashSet<String> = HashSet::new();
        for symbol in fns {
            let name = symbol.trim_start_matches('_');
            if !is_identifier(name)
                || name.starts_with("OBJC_")
                || name.starts_with("guest_survey")
                || HOST_OWNED_SYMBOLS.contains(&symbol)
                || HOST_OWNED_SYMBOLS.contains(&name)
            {
                skipped += 1;
                continue;
            }
            if exclusions.symbols.contains(symbol) || exclusions.symbols.contains(name) {
                excluded_real += 1;
                continue;
            }
            if !seen.insert(name.to_string()) {
                continue;
            }
            let (ret, from_sdk) = function_return(name);
            kinds.insert(ret.clone());
            function_rows.push((name, ret, from_sdk));
        }
        let mut consts: Vec<&str> = api_registry::CONSTANTS
            .iter()
            .filter(|(fw, _)| *fw == framework)
            .map(|(_, symbol)| *symbol)
            .collect();
        consts.sort_unstable();
        consts.dedup();
        for symbol in consts {
            let name = symbol.trim_start_matches('_');
            if !is_identifier(name)
                || seen.contains(name)
                || HOST_OWNED_SYMBOLS.contains(&symbol)
                || HOST_OWNED_SYMBOLS.contains(&name)
            {
                skipped += 1;
                continue;
            }
            if exclusions.symbols.contains(symbol) || exclusions.symbols.contains(name) {
                excluded_real += 1;
                continue;
            }
            seen.insert(name.to_string());
            constant_rows.push(name);
        }
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Survey stub for {framework}: generated by guest-stub-gen from the\n\
         // api-registry and the SDK signature table. Every method records\n\
         // a census hit in guest memory and returns zero of the correct\n\
         // AAPCS64 kind. Do not edit; regenerate instead.\n\
         #include <objc/objc.h>\n"
    );
    out.push_str(&struct_preamble(&kinds));
    if !kinds.is_empty() {
        out.push('\n');
    }
    out.push_str(SURVEY_PREAMBLE);

    // External superclass declarations (defined by another
    // guest dylib or the host): declaration only, no code.
    let mut external_supers: BTreeSet<&str> = BTreeSet::new();
    for (_, superclass, _) in &per_class {
        if let Some(sup) = superclass {
            if !in_framework.contains(sup) {
                external_supers.insert(sup);
            }
        }
    }
    for sup in &external_supers {
        let _ = writeln!(out, "@interface {sup} : NSObject\n@end\n");
    }

    let mut emitted_classes = 0usize;
    for (class, superclass, infos) in &per_class {
        let super_name = superclass.unwrap_or("NSObject");
        let _ = writeln!(out, "@interface {class} : {super_name}");
        for info in infos {
            let _ = writeln!(
                out,
                "{};",
                method_decl(info.selector, info.class_method, &info.ret, &info.args)
            );
        }
        let _ = writeln!(out, "@end\n");
        let _ = writeln!(out, "@implementation {class}");
        for info in infos {
            let _ = writeln!(
                out,
                "{} {{",
                method_decl(info.selector, info.class_method, &info.ret, &info.args)
            );
            out.push_str(&method_body(class, info.selector, info.class_method, &info.ret));
            let _ = writeln!(out, "}}");
        }
        let _ = writeln!(out, "@end\n");
        emitted_classes += 1;
    }

    let typed_functions = function_rows.iter().filter(|(_, _, sdk)| *sdk).count();
    for (name, ret, _) in &function_rows {
        let ty = kind_c_type(ret);
        if ret == "vec8" || ret == "vec16" {
            let zeros = if ret == "vec8" { "{0, 0}" } else { "{0, 0, 0, 0}" };
            let _ = writeln!(
                out,
                "{ty} {name}(void) {{\n    guest_survey_trap(\"{framework}:{name}\");\n    return ({ty}){zeros};\n}}"
            );
        } else if kind_is_struct(ret) {
            let _ = writeln!(
                out,
                "{ty} {name}(void) {{\n    guest_survey_trap(\"{framework}:{name}\");\n    {ty} result = {{0}};\n    return result;\n}}"
            );
        } else if ret == "void" {
            let _ = writeln!(
                out,
                "void {name}(void) {{\n    guest_survey_trap(\"{framework}:{name}\");\n}}"
            );
        } else {
            let _ = writeln!(
                out,
                "{ty} {name}(void) {{\n    guest_survey_trap(\"{framework}:{name}\");\n    return ({ty})0;\n}}"
            );
        }
    }
    for name in &constant_rows {
        let _ = writeln!(out, "const long {name} = 0;");
    }

    // TBD: export surface for linking apps and dependent stubs.
    let mut symbols: Vec<String> = vec![
        "_guest_survey_total".to_string(),
        "_guest_survey_distinct".to_string(),
        "_guest_survey_hits_for".to_string(),
        "_guest_survey_slot_count".to_string(),
        "_guest_survey_key_at".to_string(),
        "_guest_survey_hits_at".to_string(),
    ];
    for (class, _, _) in &per_class {
        symbols.push(format!("_OBJC_CLASS_$_" ));
        symbols.last_mut().unwrap().push_str(class);
        symbols.push(format!("_OBJC_METACLASS_$_" ));
        symbols.last_mut().unwrap().push_str(class);
    }
    for (name, _, _) in &function_rows {
        symbols.push(format!("_{name}"));
    }
    for name in &constant_rows {
        symbols.push(format!("_{name}"));
    }
    symbols.sort();
    symbols.dedup();
    let install_name = format!("/System/Library/Frameworks/{framework}.framework/{framework}");
    let mut tbd = String::new();
    let _ = writeln!(tbd, "--- !tapi-tbd");
    let _ = writeln!(tbd, "tbd-version: 4");
    let _ = writeln!(tbd, "targets: [ arm64-ios ]");
    let _ = writeln!(tbd, "install-name: '{install_name}'");
    let _ = writeln!(tbd, "exports:");
    let _ = writeln!(tbd, "  - targets: [ arm64-ios ]");
    let _ = writeln!(tbd, "    symbols: [ {} ]", symbols.join(", "));
    let _ = writeln!(tbd, "...");

    Generated {
        source: out,
        tbd,
        classes: emitted_classes,
        methods,
        typed_methods,
        heuristic_methods,
        functions: function_rows.len(),
        typed_functions,
        constants: constant_rows.len(),
        skipped,
        excluded_real,
    }
}

pub fn framework_stats() -> BTreeMap<&'static str, usize> {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (framework, _, _) in api_registry::CLASSES {
        *counts.entry(framework).or_insert(0) += 1;
    }
    counts
}

fn json_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn manifest_json(
    plans: &BTreeMap<&'static str, FrameworkPlan>,
    generated: &BTreeMap<&'static str, Generated>,
) -> String {
    let mut out = String::from("{\n  \"generator\": \"guest-stub-gen\",\n  \"frameworks\": [\n");
    let mut first = true;
    let (mut tc, mut tm, mut tt, mut tf, mut tconst) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for (framework, gen) in generated {
        if !first {
            out.push_str(",\n");
        }
        first = false;
        let plan = &plans[framework];
        tc += gen.classes;
        tm += gen.methods;
        tt += gen.typed_methods;
        tf += gen.functions;
        tconst += gen.constants;
        let deps: Vec<String> = plan
            .deps
            .iter()
            .map(|d| format!("\"{}\"", json_escape(d)))
            .collect();
        let fallbacks: Vec<String> = plan
            .cycle_fallbacks
            .iter()
            .map(|d| format!("\"{}\"", json_escape(d)))
            .collect();
        let host_supers: Vec<String> = plan
            .host_superclasses
            .iter()
            .map(|d| format!("\"{}\"", json_escape(d)))
            .collect();
        let _ = write!(
            out,
            "    {{\"framework\": \"{}\", \"classes\": {}, \"methods\": {}, \"typed_methods\": {}, \"heuristic_methods\": {}, \"functions\": {}, \"typed_functions\": {}, \"constants\": {}, \"skipped\": {}, \"excluded_real\": {}, \"deps\": [{}], \"cycle_fallbacks\": [{}], \"host_superclasses\": [{}]}}",
            json_escape(framework),
            gen.classes,
            gen.methods,
            gen.typed_methods,
            gen.heuristic_methods,
            gen.functions,
            gen.typed_functions,
            gen.constants,
            gen.skipped,
            gen.excluded_real,
            deps.join(", "),
            fallbacks.join(", "),
            host_supers.join(", ")
        );
    }
    let _ = write!(
        out,
        "\n  ],\n  \"totals\": {{\"frameworks\": {}, \"classes\": {}, \"methods\": {}, \"typed_methods\": {}, \"functions\": {}, \"constants\": {}}}\n}}\n",
        generated.len(),
        tc,
        tm,
        tt,
        tf,
        tconst
    );
    out
}

fn parse_exclusions(args: &[String]) -> Result<Exclusions, String> {
    let mut exclusions = Exclusions::empty();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--exclude-real" => {
                i += 1;
                let path = args.get(i).ok_or("--exclude-real needs a path")?;
                exclusions.load_real_tsv(path)?;
            }
            "--exclude-classes" => {
                i += 1;
                let path = args.get(i).ok_or("--exclude-classes needs a path")?;
                exclusions.load_classes(path)?;
            }
            _ => {}
        }
        i += 1;
    }
    Ok(exclusions)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "--stats" {
        for (framework, count) in framework_stats() {
            println!("{framework} {count}");
        }
        return;
    }
    let exclusions = match parse_exclusions(&args) {
        Ok(exclusions) => exclusions,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let owners = class_owners();
    let plans = plan_frameworks(&owners, &exclusions);
    let include_functions = !args.iter().any(|arg| arg == "--no-functions");

    if args.len() >= 3 && args[1] == "--all" {
        let outdir = std::path::Path::new(&args[2]);
        if let Err(e) = std::fs::create_dir_all(outdir) {
            eprintln!("create {}: {e}", outdir.display());
            std::process::exit(1);
        }
        let mut generated: BTreeMap<&'static str, Generated> = BTreeMap::new();
        for (framework, plan) in &plans {
            let gen = generate(framework, plan, &exclusions, include_functions);
            let m_path = outdir.join(format!("{framework}Stub.m"));
            let tbd_path = outdir.join(format!("{framework}.tbd"));
            if let Err(e) = std::fs::write(&m_path, &gen.source) {
                eprintln!("write {}: {e}", m_path.display());
                std::process::exit(1);
            }
            if let Err(e) = std::fs::write(&tbd_path, &gen.tbd) {
                eprintln!("write {}: {e}", tbd_path.display());
                std::process::exit(1);
            }
            println!(
                "{framework}: {} classes, {} methods ({} typed), {} functions, {} constants, {} excluded-real",
                gen.classes, gen.methods, gen.typed_methods, gen.functions, gen.constants,
                gen.excluded_real
            );
            generated.insert(framework, gen);
        }
        let manifest = manifest_json(&plans, &generated);
        let manifest_path = outdir.join("manifest.json");
        if let Err(e) = std::fs::write(&manifest_path, manifest) {
            eprintln!("write {}: {e}", manifest_path.display());
            std::process::exit(1);
        }
        println!("wrote {} frameworks -> {}", generated.len(), outdir.display());
        return;
    }

    if args.len() < 3 {
        eprintln!(
            "usage: guest-stub-gen <framework> <out.m> [--tbd <out.tbd>] [--exclude-real <tsv>] [--exclude-classes <txt>]\n       guest-stub-gen --all <outdir> [--exclude-real <tsv>] [--exclude-classes <txt>]"
        );
        std::process::exit(2);
    }
    let framework = args[1].as_str();
    let out_path = &args[2];
    let Some(plan) = plans.get(framework) else {
        eprintln!("no classes registered for framework {framework}");
        std::process::exit(1);
    };
    let generated = generate(framework, plan, &exclusions, include_functions);
    if generated.classes == 0 && generated.functions == 0 && generated.constants == 0 {
        eprintln!("nothing to generate for framework {framework}");
        std::process::exit(1);
    }
    std::fs::write(out_path, &generated.source).expect("write stub source");
    if let Some(pos) = args.iter().position(|arg| arg == "--tbd") {
        if let Some(tbd_path) = args.get(pos + 1) {
            std::fs::write(tbd_path, &generated.tbd).expect("write tbd");
        }
    }
    println!(
        "{framework}: {} classes, {} methods ({} typed), {} functions, {} constants, {} skipped, {} excluded-real -> {out_path}",
        generated.classes,
        generated.methods,
        generated.typed_methods,
        generated.functions,
        generated.constants,
        generated.skipped,
        generated.excluded_real
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_for(framework: &str) -> (FrameworkPlan, Exclusions) {
        let exclusions = Exclusions::empty();
        let owners = class_owners();
        let plans = plan_frameworks(&owners, &exclusions);
        let plan = plans.into_iter().find(|(fw, _)| *fw == framework).unwrap().1;
        (plan, exclusions)
    }

    #[test]
    fn generates_pushkit_stub_with_traps() {
        let (plan, exclusions) = plan_for("PushKit");
        let generated = generate("PushKit", &plan, &exclusions, true);
        assert!(generated.classes >= 2, "classes: {}", generated.classes);
        assert!(generated.methods > 0, "methods: {}", generated.methods);
        assert!(generated.source.contains("@implementation PKPushRegistry"));
        assert!(generated.source.contains("guest_survey_trap(\"PKPushRegistry:"));
        assert!(generated.source.contains("guest_survey_hits_for"));
        assert!(generated.tbd.contains("_OBJC_CLASS_$_PKPushRegistry"));
    }

    #[test]
    fn generation_is_deterministic() {
        let (plan, exclusions) = plan_for("PushKit");
        let a = generate("PushKit", &plan, &exclusions, true);
        let b = generate("PushKit", &plan, &exclusions, true);
        assert_eq!(a.source, b.source);
        assert_eq!(a.tbd, b.tbd);
        assert_eq!(a.classes, b.classes);
        assert_eq!(a.methods, b.methods);
    }

    #[test]
    fn struct_returns_use_stret_shape() {
        let (ret, _, _) = lookup_signature("UIView", "frame", false);
        assert_eq!(ret, "stret:32", "UIView frame must be a 32-byte stret return");
        let (ret, _, _) = lookup_signature("UIView", "center", false);
        assert_eq!(ret, "hfa_d2", "UIView center must be an HFA double pair");
        let (ret, _, _) = lookup_signature("NSString", "rangeOfString:", false);
        assert_eq!(ret, "s16", "NSRange returns in x0:x1");
        let (plan, exclusions) = plan_for("UIKit");
        let generated = generate("UIKit", &plan, &exclusions, true);
        assert!(generated.source.contains("GuestStret32"));
        assert!(generated.source.contains("(GuestStret32)frame"));
    }

    #[test]
    fn duplicate_classes_have_one_owner() {
        let owners = class_owners();
        assert_eq!(owners.get("NSCollectionLayoutAnchor"), Some(&"UIKit"));
    }

    #[test]
    fn dependency_graph_is_acyclic() {
        let exclusions = Exclusions::empty();
        let owners = class_owners();
        let plans = plan_frameworks(&owners, &exclusions);
        fn reaches(
            plans: &BTreeMap<&'static str, FrameworkPlan>,
            from: &str,
            to: &str,
            seen: &mut HashSet<String>,
        ) -> bool {
            if from == to {
                return true;
            }
            if !seen.insert(from.to_string()) {
                return false;
            }
            if let Some(plan) = plans.get(from) {
                for dep in &plan.deps {
                    if reaches(plans, dep, to, seen) {
                        return true;
                    }
                }
            }
            false
        }
        for (framework, plan) in &plans {
            for dep in &plan.deps {
                assert!(
                    !reaches(&plans, dep, framework, &mut HashSet::new()),
                    "cycle {framework} -> {dep}"
                );
            }
        }
    }

    #[test]
    fn exclusions_remove_real_selectors() {
        let (plan, mut exclusions) = plan_for("PushKit");
        exclusions
            .selectors
            .insert(("PKPushRegistry".to_string(), "setDelegate:".to_string()));
        let generated = generate("PushKit", &plan, &exclusions, true);
        assert!(!generated.source.contains("setDelegate:"));
        assert_eq!(generated.excluded_real, 1);
    }

    #[test]
    fn nsobject_basics_never_stubbed() {
        let (plan, exclusions) = plan_for("UIKit");
        let generated = generate("UIKit", &plan, &exclusions, true);
        assert!(!generated.source.contains("guest_survey_trap(\"UIView:class\""));
        assert!(!generated.source.contains("- (id)alloc"));
    }

    #[test]
    fn init_returns_self() {
        let body = method_body("UIView", "initWithFrame:", false, "id");
        assert!(body.contains("return self;"));
        let body = method_body("UIView", "frame", false, "stret:32");
        assert!(body.contains("GuestStret32 result = {0};"));
    }
}
