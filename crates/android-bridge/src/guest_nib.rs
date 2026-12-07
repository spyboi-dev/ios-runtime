//! Nib and storyboard loading for the guest UIKit dylib.
//!
//! One multiplexed bridge function (`_IOSGuestNibBridge`,
//! index 1020) carries the operations guest `UINib`,
//! `UIStoryboard`, and `UIViewController` code needs:
//! instantiate a nib by name or from data, read back its
//! top-level objects, instantiate storyboard scenes, and
//! perform segues. Instantiation itself runs host-side in
//! this module: the NIBArchive graph (see `crate::nib`)
//! becomes guest objects through ordinary dispatch, so
//! guest IMPs own the resulting view state exactly as if
//! app code had built the hierarchy by hand.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use objc_runtime::bridge::{BridgeError, MsgSendArgs, MsgSendResult};
use objc_runtime::direct::MsgCall;
use objc_runtime::direct::{BridgeCore, DirectGate};

use crate::hle_dispatch::{dispatch_call, result_addr, HleState};
use crate::nib::{self, Connection, NibGraph, NibValue, Scene, Segue, Storyboard};

pub const NIB_BRIDGE: u32 = 1020;

pub mod nib_op {
    pub const INSTANTIATE_NAME: u64 = 1;
    pub const INSTANTIATE_DATA: u64 = 2;
    pub const TOP_LEVEL_AT: u64 = 3;
    pub const STORYBOARD_INITIAL: u64 = 4;
    pub const STORYBOARD_INSTANTIATE: u64 = 5;
    pub const PERFORM_SEGUE: u64 = 6;
}

/// Nib/storyboard state carried on HleState.
#[derive(Default)]
pub struct NibState {
    /// UIMainStoryboardFile from Info.plist.
    pub main_storyboard: Option<String>,
    /// Parsed storyboards by name.
    pub storyboards: HashMap<String, Storyboard>,
    /// Guest view-controller address to (storyboard, scene).
    pub vc_scenes: HashMap<u64, (String, String)>,
    /// Top-level objects of the most recent instantiation.
    pub last_top_levels: Vec<u64>,
    /// Unsupported class/key census lines, deduped in order.
    pub census: Vec<String>,
}

impl NibState {
    fn note_census(&mut self, line: String) {
        if !self.census.contains(&line) {
            self.census.push(line);
        }
    }
}

fn empty_args() -> MsgSendArgs {
    MsgSendArgs {
        ints: [0; 6],
        floats: [0; 8],
        stack: [0; 8],
    }
}

enum FloatArg {
    F64(f64),
    F32(f32),
}

fn nib_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    class: &str,
    is_class_method: bool,
    selector: &str,
    int_args: &[u64],
    float_args: &[FloatArg],
) -> Result<MsgSendResult, BridgeError> {
    if addr == 0 {
        return Ok(MsgSendResult::Value(0));
    }
    let mut args = empty_args();
    for (i, arg) in int_args.iter().take(6).enumerate() {
        args.ints[i] = *arg;
    }
    for (i, arg) in float_args.iter().take(8).enumerate() {
        args.floats[i] = match arg {
            FloatArg::F64(v) => v.to_bits() as u128,
            FloatArg::F32(v) => v.to_bits() as u128,
        };
    }
    let call = MsgCall {
        class: class.to_string(),
        is_class_method,
        object: None,
        object_addr: addr,
        selector: selector.to_string(),
        args,
        super_class: None,
        stret_dest: 0,
    };
    match dispatch_call(cell, core, &call) {
        Err(BridgeError::UnknownSelector { .. }) => Ok(MsgSendResult::Value(0)),
        other => other,
    }
}

/// Strict variant: unknown selectors surface as errors so
/// callers can fall back (outlet setter -> ivar write).
fn nib_call_strict(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    class: &str,
    selector: &str,
    int_args: &[u64],
) -> Result<MsgSendResult, BridgeError> {
    let mut args = empty_args();
    for (i, arg) in int_args.iter().take(6).enumerate() {
        args.ints[i] = *arg;
    }
    let call = MsgCall {
        class: class.to_string(),
        is_class_method: false,
        object: None,
        object_addr: addr,
        selector: selector.to_string(),
        args,
        super_class: None,
        stret_dest: 0,
    };
    dispatch_call(cell, core, &call)
}

fn class_of(core: &mut BridgeCore, addr: u64) -> String {
    core.lookup_object(addr)
        .map(|(class, _)| class)
        .or_else(|| match core.resolve_receiver(addr) {
            Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => Some(class),
            Ok(objc_runtime::direct::ResolvedReceiver::Class { name, .. }) => Some(name),
            _ => None,
        })
        .unwrap_or_else(|| "NSObject".to_string())
}

fn instance_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    selector: &str,
    int_args: &[u64],
    float_args: &[FloatArg],
) -> Result<MsgSendResult, BridgeError> {
    let class = class_of(core, addr);
    nib_call(cell, core, addr, &class, false, selector, int_args, float_args)
}

fn class_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    class: &str,
    selector: &str,
    int_args: &[u64],
    float_args: &[FloatArg],
) -> Result<u64, BridgeError> {
    let Some(guest) = core.guest_class(class) else {
        return Ok(0);
    };
    let addr = guest.class_addr;
    let result = nib_call(cell, core, addr, class, true, selector, int_args, float_args)?;
    Ok(result_addr(core, &result))
}

fn alloc_init(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    class: &str,
) -> Result<u64, BridgeError> {
    let allocated = class_call(cell, core, class, "alloc", &[], &[])?;
    if allocated == 0 {
        return Ok(0);
    }
    let result = instance_call(cell, core, allocated, "init", &[], &[])?;
    let addr = result_addr(core, &result);
    Ok(if addr != 0 { addr } else { allocated })
}

fn guest_string(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    text: &str,
) -> Result<u64, BridgeError> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    let cstr = core.data_slot(&bytes);
    class_call(cell, core, "NSString", "stringWithUTF8String:", &[cstr], &[])
}

fn bundle_bytes(cell: &Rc<RefCell<HleState>>, path: &str) -> Option<Vec<u8>> {
    let state = cell.borrow();
    state
        .uikit
        .wave2
        .bundle_files
        .get(path)
        .cloned()
        .or_else(|| {
            state
                .uikit
                .wave2
                .bundle_files
                .iter()
                .find(|(name, _)| name.ends_with(&format!("/{path}")))
                .map(|(_, bytes)| bytes.clone())
        })
}

/// Resolve one nib object index to a guest address,
/// creating the object (and its subgraph) on first use.
fn resolve_object(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    graph: &NibGraph,
    index: usize,
    owner_addr: u64,
    cache: &mut HashMap<usize, u64>,
    visiting: &mut Vec<usize>,
) -> Result<u64, BridgeError> {
    if let Some(addr) = cache.get(&index) {
        return Ok(*addr);
    }
    if visiting.contains(&index) {
        return Ok(0);
    }
    let Some(object) = graph.objects.get(index) else {
        return Ok(0);
    };
    visiting.push(index);
    let addr = create_object(cell, core, graph, index, owner_addr, cache, visiting)?;
    visiting.pop();
    cache.insert(index, addr);
    let _ = object;
    Ok(addr)
}

fn resolve_ref(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    graph: &NibGraph,
    value: Option<&NibValue>,
    owner_addr: u64,
    cache: &mut HashMap<usize, u64>,
    visiting: &mut Vec<usize>,
) -> Result<u64, BridgeError> {
    match value {
        Some(NibValue::Ref(index)) => {
            resolve_object(cell, core, graph, *index, owner_addr, cache, visiting)
        }
        _ => Ok(0),
    }
}

fn create_object(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    graph: &NibGraph,
    index: usize,
    owner_addr: u64,
    cache: &mut HashMap<usize, u64>,
    visiting: &mut Vec<usize>,
) -> Result<u64, BridgeError> {
    let object = graph.objects[index].clone();
    match object.class.as_str() {
        "NSString" | "NSMutableString" => {
            let text = nib::string_value(&graph.objects, index).unwrap_or_default();
            return guest_string(cell, core, &text);
        }
        "NSNumber" => {
            return match object.get("NS.number") {
                Some(NibValue::Double(v)) => {
                    class_call(cell, core, "NSNumber", "numberWithDouble:", &[], &[FloatArg::F64(*v)])
                }
                Some(NibValue::Int(v)) => class_call(
                    cell,
                    core,
                    "NSNumber",
                    "numberWithLongLong:",
                    &[*v as u64],
                    &[],
                ),
                Some(NibValue::Bool(v)) => class_call(
                    cell,
                    core,
                    "NSNumber",
                    "numberWithBool:",
                    &[u64::from(*v)],
                    &[],
                ),
                _ => Ok(0),
            };
        }
        "NSArray" | "NSMutableArray" => {
            let array = alloc_init(cell, core, "NSMutableArray")?;
            if array == 0 {
                return Ok(0);
            }
            for (key, value) in &object.values {
                if key == "NS.object" {
                    let item = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                    if item != 0 {
                        instance_call(cell, core, array, "addObject:", &[item], &[])?;
                    }
                }
            }
            return Ok(array);
        }
        "UIColor" => {
            if let Some(NibValue::Data(bytes)) = object.get("NSRGB") {
                let mut comps = [0f32; 4];
                for (i, chunk) in bytes.chunks_exact(4).take(4).enumerate() {
                    comps[i] = f32::from_le_bytes(chunk.try_into().unwrap());
                }
                return class_call(
                    cell,
                    core,
                    "UIColor",
                    "colorWithRed:green:blue:alpha:",
                    &[],
                    &[
                        FloatArg::F64(comps[0] as f64),
                        FloatArg::F64(comps[1] as f64),
                        FloatArg::F64(comps[2] as f64),
                        FloatArg::F64(comps[3] as f64),
                    ],
                );
            }
            return Ok(0);
        }
        "UIFont" => {
            let size = match object.get("UIFontSize") {
                Some(NibValue::Double(v)) => *v,
                Some(NibValue::Int(v)) => *v as f64,
                _ => 17.0,
            };
            let name = match object.get("UIFontName") {
                Some(NibValue::Ref(r)) => nib::string_value(&graph.objects, *r),
                _ => None,
            };
            return match name.as_deref() {
                Some(name) if !name.is_empty() && !name.starts_with(".SF") => {
                    let name_addr = guest_string(cell, core, name)?;
                    let font = class_call(
                        cell,
                        core,
                        "UIFont",
                        "fontWithName:size:",
                        &[name_addr],
                        &[FloatArg::F64(size)],
                    )?;
                    if font != 0 {
                        Ok(font)
                    } else {
                        class_call(cell, core, "UIFont", "systemFontOfSize:", &[], &[FloatArg::F64(size)])
                    }
                }
                _ => class_call(cell, core, "UIFont", "systemFontOfSize:", &[], &[FloatArg::F64(size)]),
            };
        }
        "IBProxyObject" => {
            let identifier = match object.get("IBProxiedObjectIdentifier") {
                Some(NibValue::Ref(r)) => nib::string_value(&graph.objects, *r),
                _ => None,
            };
            return Ok(if identifier.as_deref() == Some("IBFilesOwner") {
                owner_addr
            } else {
                0
            });
        }
        "IBConnectionRecord" | "IBOutletConnection" | "IBActionConnection" => return Ok(0),
        _ => {}
    }

    // Views and generic guest classes.
    if core.guest_class(&object.class).is_none() {
        cell.borrow_mut()
            .nib
            .note_census(format!("class {}", object.class));
        return Ok(0);
    }
    let frame = match object.get("frame") {
        Some(NibValue::Ref(r)) => nib::string_value(&graph.objects, *r)
            .and_then(|text| nib::parse_rect(&text)),
        _ => None,
    };
    let allocated = class_call(cell, core, &object.class, "alloc", &[], &[])?;
    if allocated == 0 {
        return Ok(0);
    }
    let addr = if let Some((x, y, w, h)) = frame {
        let result = instance_call(
            cell,
            core,
            allocated,
            "initWithFrame:",
            &[],
            &[
                FloatArg::F64(x),
                FloatArg::F64(y),
                FloatArg::F64(w),
                FloatArg::F64(h),
            ],
        )?;
        let addr = result_addr(core, &result);
        if addr != 0 {
            addr
        } else {
            allocated
        }
    } else {
        let result = instance_call(cell, core, allocated, "init", &[], &[])?;
        let addr = result_addr(core, &result);
        if addr != 0 {
            addr
        } else {
            allocated
        }
    };
    cache.insert(index, addr);
    apply_attributes(cell, core, graph, &object, addr, owner_addr, cache, visiting)?;
    Ok(addr)
}

fn apply_attributes(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    graph: &NibGraph,
    object: &nib::NibObject,
    addr: u64,
    owner_addr: u64,
    cache: &mut HashMap<usize, u64>,
    visiting: &mut Vec<usize>,
) -> Result<(), BridgeError> {
    for (key, value) in &object.values {
        match key.as_str() {
            "frame" => {}
            "subviews" => {
                if let NibValue::Ref(list) = value {
                    if let Some(array) = graph.objects.get(*list) {
                        for (item_key, item) in &array.values {
                            if item_key == "NS.object" {
                                let child = resolve_ref(
                                    cell,
                                    core,
                                    graph,
                                    Some(item),
                                    owner_addr,
                                    cache,
                                    visiting,
                                )?;
                                if child != 0 {
                                    instance_call(cell, core, addr, "addSubview:", &[child], &[])?;
                                }
                            }
                        }
                    }
                }
            }
            "backgroundColor" => {
                let color = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                instance_call(cell, core, addr, "setBackgroundColor:", &[color], &[])?;
            }
            "alpha" => {
                if let NibValue::Double(v) = value {
                    instance_call(cell, core, addr, "setAlpha:", &[], &[FloatArg::F64(*v)])?;
                }
            }
            "hidden" => {
                if let NibValue::Bool(v) = value {
                    instance_call(cell, core, addr, "setHidden:", &[u64::from(*v)], &[])?;
                }
            }
            "tag" => {
                if let NibValue::Int(v) = value {
                    instance_call(cell, core, addr, "setTag:", &[*v as u64], &[])?;
                }
            }
            "clipsToBounds" => {
                if let NibValue::Bool(v) = value {
                    instance_call(cell, core, addr, "setClipsToBounds:", &[u64::from(*v)], &[])?;
                }
            }
            "userInteractionEnabled" => {
                if let NibValue::Bool(v) = value {
                    instance_call(
                        cell,
                        core,
                        addr,
                        "setUserInteractionEnabled:",
                        &[u64::from(*v)],
                        &[],
                    )?;
                }
            }
            "contentMode" => {
                if let NibValue::Int(v) = value {
                    instance_call(cell, core, addr, "setContentMode:", &[*v as u64], &[])?;
                }
            }
            "autoresizingMask" => {
                if let NibValue::Int(v) = value {
                    instance_call(cell, core, addr, "setAutoresizingMask:", &[*v as u64], &[])?;
                }
            }
            "text" => {
                let text = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                instance_call(cell, core, addr, "setText:", &[text], &[])?;
            }
            "textColor" => {
                let color = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                instance_call(cell, core, addr, "setTextColor:", &[color], &[])?;
            }
            "font" => {
                let font = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                instance_call(cell, core, addr, "setFont:", &[font], &[])?;
            }
            "textAlignment" => {
                if let NibValue::Int(v) = value {
                    instance_call(cell, core, addr, "setTextAlignment:", &[*v as u64], &[])?;
                }
            }
            "numberOfLines" => {
                if let NibValue::Int(v) = value {
                    instance_call(cell, core, addr, "setNumberOfLines:", &[*v as u64], &[])?;
                }
            }
            "normalTitle" => {
                let title = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                instance_call(cell, core, addr, "setTitle:forState:", &[title, 0], &[])?;
            }
            "normalTitleColor" => {
                let color = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                instance_call(cell, core, addr, "setTitleColor:forState:", &[color, 0], &[])?;
            }
            "placeholder" => {
                let text = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                instance_call(cell, core, addr, "setPlaceholder:", &[text], &[])?;
            }
            "on" => {
                if let NibValue::Bool(v) = value {
                    instance_call(cell, core, addr, "setOn:animated:", &[u64::from(*v), 0], &[])?;
                }
            }
            "value" => {
                if let NibValue::Double(v) = value {
                    instance_call(cell, core, addr, "setValue:", &[], &[FloatArg::F32(*v as f32)])?;
                }
            }
            "minimumValue" => {
                if let NibValue::Double(v) = value {
                    instance_call(
                        cell,
                        core,
                        addr,
                        "setMinimumValue:",
                        &[],
                        &[FloatArg::F32(*v as f32)],
                    )?;
                }
            }
            "maximumValue" => {
                if let NibValue::Double(v) = value {
                    instance_call(
                        cell,
                        core,
                        addr,
                        "setMaximumValue:",
                        &[],
                        &[FloatArg::F32(*v as f32)],
                    )?;
                }
            }
            "imageName" => {
                if let NibValue::Ref(r) = value {
                    if let Some(name) = nib::string_value(&graph.objects, *r) {
                        let name_addr = guest_string(cell, core, &name)?;
                        let image =
                            class_call(cell, core, "UIImage", "systemImageNamed:", &[name_addr], &[])?;
                        instance_call(cell, core, addr, "setImage:", &[image], &[])?;
                    }
                }
            }
            "title" => {
                let text = resolve_ref(cell, core, graph, Some(value), owner_addr, cache, visiting)?;
                instance_call(cell, core, addr, "setTitle:", &[text], &[])?;
            }
            other => {
                cell.borrow_mut()
                    .nib
                    .note_census(format!("{}.{}", object.class, other));
            }
        }
    }
    Ok(())
}

/// Instantiate a parsed nib graph with `owner_addr` as
/// File's Owner. Returns top-level object addresses.
pub fn instantiate_graph(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    graph: &NibGraph,
    owner_addr: u64,
) -> Result<Vec<u64>, BridgeError> {
    let mut cache: HashMap<usize, u64> = HashMap::new();
    if let Some(owner_index) = graph.owner {
        cache.insert(owner_index, owner_addr);
    }
    let mut top_levels = Vec::new();
    for root in &graph.roots {
        let addr = resolve_object(cell, core, graph, *root, owner_addr, &mut cache, &mut Vec::new())?;
        if addr != 0 {
            top_levels.push(addr);
        }
    }
    for connection in &graph.connections {
        match connection {
            Connection::Outlet {
                label,
                source,
                destination,
            } => {
                let source_addr =
                    resolve_object(cell, core, graph, *source, owner_addr, &mut cache, &mut Vec::new())?;
                let dest_addr = resolve_object(
                    cell,
                    core,
                    graph,
                    *destination,
                    owner_addr,
                    &mut cache,
                    &mut Vec::new(),
                )?;
                if source_addr != 0 {
                    // KVC order: setter first, then the ivar.
                    // The host setValue:forKey: path cannot
                    // serve guest app classes (its Foundation
                    // fallback rejects them), so dispatch the
                    // setter directly and fall back to an
                    // ivar write.
                    let class = class_of(core, source_addr);
                    let setter = format!(
                        "set{}:",
                        label
                            .chars()
                            .next()
                            .map(|c| c.to_ascii_uppercase())
                            .into_iter()
                            .collect::<String>()
                            + &label.chars().skip(1).collect::<String>()
                    );
                    match nib_call_strict(cell, core, source_addr, &class, &setter, &[dest_addr]) {
                        Ok(_) => {}
                        Err(BridgeError::UnknownSelector { .. }) => {
                            if !set_outlet_ivar(core, source_addr, label, dest_addr) {
                                cell.borrow_mut()
                                    .nib
                                    .note_census(format!("outlet {class}.{label}"));
                            }
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            Connection::Action {
                label,
                source,
                destination,
                event_mask,
            } => {
                let control =
                    resolve_object(cell, core, graph, *source, owner_addr, &mut cache, &mut Vec::new())?;
                let target = resolve_object(
                    cell,
                    core,
                    graph,
                    *destination,
                    owner_addr,
                    &mut cache,
                    &mut Vec::new(),
                )?;
                if control != 0 && target != 0 {
                    let sel = core.intern_selector(label);
                    instance_call(
                        cell,
                        core,
                        control,
                        "addTarget:action:forControlEvents:",
                        &[target, sel, *event_mask],
                        &[],
                    )?;
                }
            }
        }
    }
    cell.borrow_mut().nib.last_top_levels = top_levels.clone();
    Ok(top_levels)
}

/// Write an outlet value straight into the owner's ivar
/// (`_key` or `key`) when the guest class layout carries
/// one. Returns whether a write landed.
fn set_outlet_ivar(core: &mut BridgeCore, owner: u64, key: &str, value: u64) -> bool {
    let mut class_name = class_of(core, owner);
    for _ in 0..32 {
        let Some(guest) = core.guest_class(&class_name) else {
            return false;
        };
        let class_addr = guest.class_addr;
        let superclass = guest.superclass_name.clone();
        if let Ok(data) = core.read_u64(class_addr + 32) {
            let ro = data & !7;
            if let Ok(ivars) = core.read_u64(ro + 48) {
                if ivars != 0 {
                    if let Ok(header) = core.read_u64(ivars) {
                        let entsize = u64::from((header as u32) & !3);
                        let entsize = if entsize == 0 { 32 } else { entsize };
                        let count = (header >> 32) as u32;
                        for i in 0..count as u64 {
                            let entry = ivars + 8 + i * entsize;
                            let Ok(name_ptr) = core.read_u64(entry + 8) else {
                                continue;
                            };
                            let Ok(name) = core.read_cstr(name_ptr) else {
                                continue;
                            };
                            if name == key || name == format!("_{key}") {
                                if let Ok(offset_ptr) = core.read_u64(entry) {
                                    if let Ok(offset) = core.read_u64(offset_ptr) {
                                        core.write_u64(owner + offset, value);
                                        return true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        match superclass {
            Some(next) => class_name = next,
            None => return false,
        }
    }
    false
}

/// Instantiate a nib by bundle name ("Name" or "Name.nib").
pub fn instantiate_nib_named(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    name: &str,
    owner_addr: u64,
) -> Result<Vec<u64>, BridgeError> {
    let candidates = [
        format!("{name}.nib"),
        name.to_string(),
        format!("{name}.nib/objects.nib"),
    ];
    for candidate in &candidates {
        if let Some(bytes) = bundle_bytes(cell, candidate) {
            return instantiate_nib_data(cell, core, &bytes, owner_addr);
        }
    }
    cell.borrow_mut()
        .nib
        .note_census(format!("missing nib {name}"));
    Ok(Vec::new())
}

pub fn instantiate_nib_data(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    bytes: &[u8],
    owner_addr: u64,
) -> Result<Vec<u64>, BridgeError> {
    match nib::parse_nib_archive(bytes) {
        Ok(graph) => instantiate_graph(cell, core, &graph, owner_addr),
        Err(message) => {
            cell.borrow_mut().nib.note_census(format!("nib parse: {message}"));
            Ok(Vec::new())
        }
    }
}

// --- Storyboards -------------------------------------------------

fn plist_string(dict: &foundation::plist::PlistValue, key: &str) -> Option<String> {
    match dict.dict_get(key) {
        Some(foundation::plist::PlistValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

/// Load (and cache) a storyboard's scene graph from
/// `<name>.storyboardc/Info.plist` in the bundle.
pub fn load_storyboard(cell: &Rc<RefCell<HleState>>, name: &str) -> Option<Storyboard> {
    if let Some(sb) = cell.borrow().nib.storyboards.get(name) {
        return Some(sb.clone());
    }
    let bytes = bundle_bytes(cell, &format!("{name}.storyboardc/Info.plist"))?;
    let (root, _) = foundation::plist::parse(&bytes).ok()?;
    let initial_scene = plist_string(&root, "initialScene")?;
    let mut scenes = HashMap::new();
    if let Some(foundation::plist::PlistValue::Array(items)) = root.dict_get("scenes") {
        for item in items {
            let Some(id) = plist_string(item, "id") else { continue };
            let class = plist_string(item, "class").unwrap_or_else(|| "UIViewController".into());
            scenes.insert(
                id,
                Scene {
                    class,
                    nib: plist_string(item, "nib"),
                    root_scene: plist_string(item, "rootScene"),
                },
            );
        }
    }
    let mut segues = Vec::new();
    if let Some(foundation::plist::PlistValue::Array(items)) = root.dict_get("segues") {
        for item in items {
            let (Some(from), Some(identifier), Some(destination)) = (
                plist_string(item, "from"),
                plist_string(item, "identifier"),
                plist_string(item, "destination"),
            ) else {
                continue;
            };
            segues.push(Segue {
                from,
                identifier,
                destination,
                kind: plist_string(item, "kind").unwrap_or_else(|| "show".into()),
            });
        }
    }
    let storyboard = Storyboard {
        initial_scene,
        scenes,
        segues,
    };
    cell.borrow_mut()
        .nib
        .storyboards
        .insert(name.to_string(), storyboard.clone());
    Some(storyboard)
}

/// Instantiate one storyboard scene's view controller.
pub fn instantiate_scene(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    storyboard_name: &str,
    scene_id: &str,
) -> Result<u64, BridgeError> {
    let Some(storyboard) = load_storyboard(cell, storyboard_name) else {
        return Ok(0);
    };
    let Some(scene) = storyboard.scenes.get(scene_id).cloned() else {
        return Ok(0);
    };
    if let Some(root_scene) = &scene.root_scene {
        let root = instantiate_scene(cell, core, storyboard_name, root_scene)?;
        let nav = alloc_init(cell, core, "UINavigationController")?;
        if nav == 0 {
            return Ok(root);
        }
        let result = instance_call(
            cell,
            core,
            nav,
            "initWithRootViewController:",
            &[root],
            &[],
        )?;
        let nav = {
            let addr = result_addr(core, &result);
            if addr != 0 {
                addr
            } else {
                nav
            }
        };
        cell.borrow_mut()
            .nib
            .vc_scenes
            .insert(nav, (storyboard_name.to_string(), scene_id.to_string()));
        return Ok(nav);
    }
    let allocated = class_call(cell, core, &scene.class, "alloc", &[], &[])?;
    if allocated == 0 {
        return Ok(0);
    }
    let vc = if let Some(nib_name) = &scene.nib {
        let nib_addr = guest_string(cell, core, nib_name)?;
        let result = instance_call(
            cell,
            core,
            allocated,
            "initWithNibName:bundle:",
            &[nib_addr, 0],
            &[],
        )?;
        let addr = result_addr(core, &result);
        if addr != 0 {
            addr
        } else {
            allocated
        }
    } else {
        let result = instance_call(cell, core, allocated, "init", &[], &[])?;
        let addr = result_addr(core, &result);
        if addr != 0 {
            addr
        } else {
            allocated
        }
    };
    cell.borrow_mut()
        .nib
        .vc_scenes
        .insert(vc, (storyboard_name.to_string(), scene_id.to_string()));
    // Storyboard scenes load their view eagerly enough that
    // outlets exist before prepareForSegue runs.
    instance_call(cell, core, vc, "loadViewIfNeeded", &[], &[])?;
    Ok(vc)
}

pub fn instantiate_initial(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    storyboard_name: &str,
) -> Result<u64, BridgeError> {
    let Some(storyboard) = load_storyboard(cell, storyboard_name) else {
        return Ok(0);
    };
    instantiate_scene(cell, core, storyboard_name, &storyboard.initial_scene.clone())
}

/// Perform a segue from a storyboard view controller:
/// instantiate the destination, run prepareForSegue, then
/// push (show) or present.
pub fn perform_segue(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    source_vc: u64,
    identifier: &str,
    sender: u64,
) -> Result<bool, BridgeError> {
    let Some((storyboard_name, scene_id)) = cell.borrow().nib.vc_scenes.get(&source_vc).cloned()
    else {
        return Ok(false);
    };
    let Some(storyboard) = load_storyboard(cell, &storyboard_name) else {
        return Ok(false);
    };
    let Some(segue) = storyboard.segue(&scene_id, identifier).cloned() else {
        cell.borrow_mut()
            .nib
            .note_census(format!("missing segue {identifier} from {scene_id}"));
        return Ok(false);
    };
    let destination = instantiate_scene(cell, core, &storyboard_name, &segue.destination)?;
    if destination == 0 {
        return Ok(false);
    }
    // UIStoryboardSegue guest object for prepareForSegue.
    let segue_obj = alloc_init(cell, core, "UIStoryboardSegue")?;
    if segue_obj != 0 {
        let identifier_addr = guest_string(cell, core, identifier)?;
        instance_call(
            cell,
            core,
            segue_obj,
            "initWithIdentifier:source:destination:",
            &[identifier_addr, source_vc, destination],
            &[],
        )?;
        instance_call(
            cell,
            core,
            source_vc,
            "prepareForSegue:sender:",
            &[segue_obj, sender],
            &[],
        )?;
    }
    if segue.kind == "present" {
        instance_call(
            cell,
            core,
            source_vc,
            "presentViewController:animated:completion:",
            &[destination, 1, 0],
            &[],
        )?;
    } else {
        let nav_result = instance_call(cell, core, source_vc, "navigationController", &[], &[])?;
        let nav = result_addr(core, &nav_result);
        if nav != 0 {
            instance_call(
                cell,
                core,
                nav,
                "pushViewController:animated:",
                &[destination, 1],
                &[],
            )?;
        } else {
            instance_call(
                cell,
                core,
                source_vc,
                "presentViewController:animated:completion:",
                &[destination, 1, 0],
                &[],
            )?;
        }
    }
    Ok(true)
}

/// Storyboard launch: when the bundle names a main
/// storyboard and the delegate created no window, build
/// the window around the initial view controller the way
/// UIKit does during UIApplicationMain.
pub fn storyboard_launch_if_needed(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
) -> Result<(), BridgeError> {
    let (storyboard_name, has_window) = {
        let state = cell.borrow();
        (
            state.nib.main_storyboard.clone(),
            state.guest_window_addr != 0 || state.app_window_addr != 0,
        )
    };
    let Some(storyboard_name) = storyboard_name else {
        return Ok(());
    };
    if has_window {
        return Ok(());
    }
    let root = instantiate_initial(cell, core, &storyboard_name)?;
    if root == 0 {
        return Ok(());
    }
    let window = class_call(cell, core, "UIWindow", "alloc", &[], &[])?;
    if window == 0 {
        return Ok(());
    }
    let bounds = uikit::main_screen_bounds();
    let result = instance_call(
        cell,
        core,
        window,
        "initWithFrame:",
        &[],
        &[
            FloatArg::F64(bounds.origin.x as f64),
            FloatArg::F64(bounds.origin.y as f64),
            FloatArg::F64(bounds.size.width as f64),
            FloatArg::F64(bounds.size.height as f64),
        ],
    )?;
    let window = {
        let addr = result_addr(core, &result);
        if addr != 0 {
            addr
        } else {
            window
        }
    };
    instance_call(cell, core, window, "setRootViewController:", &[root], &[])?;
    instance_call(cell, core, window, "makeKeyAndVisible", &[], &[])?;
    Ok(())
}

// --- Bridge entry --------------------------------------------------

fn guest_cstr(core: &BridgeCore, addr: u64) -> Option<String> {
    core.read_cstr(addr).ok()
}

/// `_IOSGuestNibBridge(op, a, b, c)` multiplexed entry.
pub fn call_nib_fn(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    let x = gate.x;
    let op = x[0];
    match op {
        nib_op::INSTANTIATE_NAME => {
            // (op, name cstr, owner)
            let Some(name) = guest_cstr(core, x[1]) else {
                gate.x[0] = 0;
                return Ok(());
            };
            let top = instantiate_nib_named(cell, core, &name, x[2])?;
            gate.x[0] = top.len() as u64;
        }
        nib_op::INSTANTIATE_DATA => {
            // (op, data addr, data len, owner)
            let len = x[2] as usize;
            let bytes = core.read_bytes(x[1], len).unwrap_or_default();
            let top = instantiate_nib_data(cell, core, &bytes, x[3])?;
            gate.x[0] = top.len() as u64;
        }
        nib_op::TOP_LEVEL_AT => {
            gate.x[0] = cell
                .borrow()
                .nib
                .last_top_levels
                .get(x[1] as usize)
                .copied()
                .unwrap_or(0);
        }
        nib_op::STORYBOARD_INITIAL => {
            let Some(name) = guest_cstr(core, x[1]) else {
                gate.x[0] = 0;
                return Ok(());
            };
            gate.x[0] = instantiate_initial(cell, core, &name)?;
        }
        nib_op::STORYBOARD_INSTANTIATE => {
            // (op, storyboard name cstr, scene id cstr)
            let (Some(name), Some(scene)) = (guest_cstr(core, x[1]), guest_cstr(core, x[2]))
            else {
                gate.x[0] = 0;
                return Ok(());
            };
            gate.x[0] = instantiate_scene(cell, core, &name, &scene)?;
        }
        nib_op::PERFORM_SEGUE => {
            // (op, source vc, identifier cstr, sender)
            let Some(identifier) = guest_cstr(core, x[2]) else {
                gate.x[0] = 0;
                return Ok(());
            };
            gate.x[0] = u64::from(perform_segue(cell, core, x[1], &identifier, x[3])?);
        }
        _ => {
            gate.x[0] = 0;
        }
    }
    Ok(())
}
