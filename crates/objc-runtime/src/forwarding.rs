//! Method forwarding and dynamic method resolution.
//!
//! Milestone 25. When a message finds no method, the runtime
//! tries, in order, dynamic resolution and then forwarding:
//!
//! 1. `+resolveInstanceMethod:` — a resolver registered for the
//!    class may add a method at runtime (via `add_method`) and
//!    return true; the lookup runs again and the new method wins.
//! 2. `forwardInvocation:` — a forward handler registered for the
//!    class receives a real `NSInvocation` carrying the target,
//!    selector, arguments, and a slot for the return value.
//!
//! `forwardingTargetForSelector:` is not modeled: forwarding goes
//! straight to the invocation handler. The resolvers and handlers
//! live in `MessageForwarding`, separate from `ObjCRuntime`, so
//! the runtime struct keeps its `Debug` derive.

use crate::{ObjCError, ObjCMethod, ObjCRuntime};
use std::collections::HashMap;

/// One argument carried by an invocation.
#[derive(Debug, Clone, PartialEq)]
pub enum InvocationArg {
    Int(i64),
    Double(f64),
    Text(String),
    Handle(u64),
}

/// The return value a forward handler sets on an invocation.
#[derive(Debug, Clone, PartialEq)]
pub enum InvocationValue {
    Int(i64),
    Double(f64),
    Text(String),
    Handle(u64),
    Void,
}

/// A message that found no method, packaged for
/// `forwardInvocation:`: target, selector, arguments in order,
/// and the return value the handler sets.
#[derive(Debug, Clone)]
pub struct NSInvocation {
    pub target_class: String,
    pub target_handle: u64,
    pub selector: String,
    pub args: Vec<InvocationArg>,
    pub return_value: Option<InvocationValue>,
}

impl NSInvocation {
    pub fn new(
        target_class: &str,
        target_handle: u64,
        selector: &str,
        args: Vec<InvocationArg>,
    ) -> Self {
        Self {
            target_class: target_class.to_string(),
            target_handle,
            selector: selector.to_string(),
            args,
            return_value: None,
        }
    }

    pub fn arg(&self, index: usize) -> Option<&InvocationArg> {
        self.args.get(index)
    }

    pub fn set_return_value(&mut self, value: InvocationValue) {
        self.return_value = Some(value);
    }
}

/// What a dispatch through the forwarding flow produced.
#[derive(Debug, Clone, PartialEq)]
pub enum DispatchOutcome {
    /// A method was found (directly, or added by a resolver).
    Method(ObjCMethod),
    /// No method existed; the forward handler ran and produced
    /// this return value.
    Forwarded(InvocationValue),
}

/// Dynamic resolution and forwarding registries. A resolver is
/// called with the runtime and the missing selector; it adds a
/// method and returns true when it handled the selector.
pub struct MessageForwarding {
    resolvers: HashMap<String, Box<dyn Fn(&mut ObjCRuntime, &str) -> bool>>,
    forward_handlers:
        HashMap<String, Box<dyn Fn(&mut NSInvocation) -> InvocationValue>>,
}

impl MessageForwarding {
    pub fn new() -> Self {
        Self {
            resolvers: HashMap::new(),
            forward_handlers: HashMap::new(),
        }
    }

    /// Register a `+resolveInstanceMethod:` resolver for a class.
    pub fn register_resolver(
        &mut self,
        class: &str,
        resolver: Box<dyn Fn(&mut ObjCRuntime, &str) -> bool>,
    ) {
        self.resolvers.insert(class.to_string(), resolver);
    }

    /// Register a `forwardInvocation:` handler for a class.
    pub fn register_forward_handler(
        &mut self,
        class: &str,
        handler: Box<dyn Fn(&mut NSInvocation) -> InvocationValue>,
    ) {
        self.forward_handlers.insert(class.to_string(), handler);
    }

    /// Dispatch a message through the full flow: method lookup up
    /// the superclass chain, dynamic resolution, then forwarding.
    /// Returns `NoMethod` when nothing handled the selector.
    pub fn dispatch(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        target_handle: u64,
        selector: &str,
        args: Vec<InvocationArg>,
    ) -> Result<DispatchOutcome, ObjCError> {
        if let Some(method) = lookup_up_chain(runtime, class_name, selector) {
            return Ok(DispatchOutcome::Method(method));
        }
        // Dynamic resolution: the resolver is taken out of the
        // map while it runs, because it borrows the runtime.
        if let Some(resolver) = self.resolvers.remove(class_name) {
            let handled = resolver(runtime, selector);
            self.resolvers.insert(class_name.to_string(), resolver);
            if handled {
                if let Some(method) = lookup_up_chain(runtime, class_name, selector) {
                    return Ok(DispatchOutcome::Method(method));
                }
            }
        }
        if let Some(handler) = self.forward_handlers.get_mut(class_name) {
            let mut invocation =
                NSInvocation::new(class_name, target_handle, selector, args);
            let value = handler(&mut invocation);
            return Ok(DispatchOutcome::Forwarded(value));
        }
        Err(ObjCError::NoMethod {
            class: class_name.to_string(),
            selector: selector.to_string(),
        })
    }
}

/// Look a method up on a class and its superclasses, in order.
fn lookup_up_chain(
    runtime: &ObjCRuntime,
    class_name: &str,
    selector: &str,
) -> Option<ObjCMethod> {
    let mut current = runtime.class_id(class_name);
    while let Some(id) = current {
        if let Some(sel) = runtime.selector_id(selector) {
            if let Some(method) = runtime.lookup_method(id, sel) {
                return Some(method.clone());
            }
        }
        current = runtime
            .class(id)
            .and_then(|c| c.superclass.as_deref())
            .and_then(|name| runtime.class_id(name));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ObjCMethod;

    fn method(name: &str, imp: u64) -> ObjCMethod {
        ObjCMethod {
            name: name.to_string(),
            types: "v@:".to_string(),
            imp,
            sel_ptr: 0,
        }
    }

    fn runtime_with_forwarder() -> (ObjCRuntime, MessageForwarding) {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Forwarder", Some("NSObject"));
        runtime.register_class("NSObject", None);
        (runtime, MessageForwarding::new())
    }

    #[test]
    fn resolver_adds_a_method_at_runtime() {
        let (mut runtime, mut forwarding) = runtime_with_forwarder();
        forwarding.register_resolver(
            "Forwarder",
            Box::new(|rt, sel| {
                if sel == "answer" {
                    rt.add_method("Forwarder", method("answer", 0x7000))
                        .is_ok()
                } else {
                    false
                }
            }),
        );
        let out = forwarding
            .dispatch(&mut runtime, "Forwarder", 0x100, "answer", vec![])
            .unwrap();
        assert_eq!(
            out,
            DispatchOutcome::Method(method("answer", 0x7000))
        );
        // The method stays registered: a second dispatch finds it
        // directly, without the resolver running again.
        let out = forwarding
            .dispatch(&mut runtime, "Forwarder", 0x100, "answer", vec![])
            .unwrap();
        assert_eq!(out, DispatchOutcome::Method(method("answer", 0x7000)));
    }

    #[test]
    fn forward_invocation_carries_args_and_return_value() {
        let (mut runtime, mut forwarding) = runtime_with_forwarder();
        forwarding.register_resolver("Forwarder", Box::new(|_, _| false));
        forwarding.register_forward_handler(
            "Forwarder",
            Box::new(|inv| {
                assert_eq!(inv.selector, "add");
                assert_eq!(inv.arg(0), Some(&InvocationArg::Int(21)));
                assert_eq!(inv.arg(1), Some(&InvocationArg::Int(21)));
                inv.set_return_value(InvocationValue::Int(42));
                InvocationValue::Int(42)
            }),
        );
        let out = forwarding
            .dispatch(
                &mut runtime,
                "Forwarder",
                0x100,
                "add",
                vec![InvocationArg::Int(21), InvocationArg::Int(21)],
            )
            .unwrap();
        assert_eq!(out, DispatchOutcome::Forwarded(InvocationValue::Int(42)));
    }

    #[test]
    fn unrecognized_selector_is_an_error() {
        let (mut runtime, mut forwarding) = runtime_with_forwarder();
        assert!(matches!(
            forwarding.dispatch(&mut runtime, "Forwarder", 0x100, "nope", vec![]),
            Err(ObjCError::NoMethod { .. })
        ));
    }

    #[test]
    fn method_lookup_walks_the_superclass_chain() {
        let (mut runtime, mut forwarding) = runtime_with_forwarder();
        runtime
            .add_method("NSObject", method("answer", 0x8000))
            .unwrap();
        let out = forwarding
            .dispatch(&mut runtime, "Forwarder", 0x100, "answer", vec![])
            .unwrap();
        assert_eq!(out, DispatchOutcome::Method(method("answer", 0x8000)));
    }
}
