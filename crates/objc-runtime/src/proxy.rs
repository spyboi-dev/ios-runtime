//! `NSProxy`: a stand-in object that forwards messages.
//!
//! Milestone 35. An `NSProxy` has no methods of its own: every
//! message it receives is packaged as an `NSInvocation` and sent
//! to its forwarding target. The proxy records each invocation
//! it forwards, and reports the method signature for selectors
//! its target is known to answer. A proxy with no target and no
//! handler raises the same `NoMethod` error a message to a
//! non-existent method would.

use crate::forwarding::{InvocationArg, InvocationValue, NSInvocation};
use crate::ObjCError;

/// A proxy object. `target` is the handle of the real object the
/// proxy stands in for; `handler` answers forwarded invocations
/// on the target's behalf. Either may be absent: with neither,
/// forwarding fails.
pub struct NSProxy {
    target: Option<u64>,
    handler: Option<Box<dyn Fn(&mut NSInvocation) -> InvocationValue>>,
    /// Selectors the target is known to answer, with their type
    /// encodings, for `method_signature_for_selector:`.
    signatures: Vec<(String, String)>,
    /// Every invocation forwarded, in order.
    forwarded: Vec<NSInvocation>,
}

impl NSProxy {
    pub fn new(target: Option<u64>) -> Self {
        Self {
            target,
            handler: None,
            signatures: Vec::new(),
            forwarded: Vec::new(),
        }
    }

    /// The handle of the object this proxy stands in for.
    pub fn target(&self) -> Option<u64> {
        self.target
    }

    /// `forwardingTargetForSelector:`: the target for a selector.
    /// A proxy forwards everything to the same target.
    pub fn forwarding_target_for_selector(&self, _selector: &str) -> Option<u64> {
        self.target
    }

    /// Change the object the proxy stands in for.
    pub fn set_target(&mut self, target: Option<u64>) {
        self.target = target;
    }

    /// Register the handler that answers forwarded invocations.
    pub fn set_handler(
        &mut self,
        handler: Box<dyn Fn(&mut NSInvocation) -> InvocationValue>,
    ) {
        self.handler = Some(handler);
    }

    /// Record that the target answers `selector` with the given
    /// Objective-C type encoding.
    pub fn register_signature(&mut self, selector: &str, types: &str) {
        if let Some(entry) = self
            .signatures
            .iter_mut()
            .find(|(s, _)| s == selector)
        {
            entry.1 = types.to_string();
        } else {
            self.signatures
                .push((selector.to_string(), types.to_string()));
        }
    }

    /// `methodSignatureForSelector:`: the type encoding for a
    /// selector the target answers, if one was registered.
    pub fn method_signature_for_selector(&self, selector: &str) -> Option<&str> {
        self.signatures
            .iter()
            .find(|(s, _)| s == selector)
            .map(|(_, t)| t.as_str())
    }

    /// Invocations this proxy forwarded, in order.
    pub fn forwarded(&self) -> &[NSInvocation] {
        &self.forwarded
    }

    /// `forwardInvocation:`: package the message and send it to
    /// the handler. Fails with `NoMethod` when there is no target
    /// and no handler to forward to.
    pub fn forward_invocation(
        &mut self,
        invocation: NSInvocation,
    ) -> Result<InvocationValue, ObjCError> {
        if self.target.is_none() && self.handler.is_none() {
            return Err(ObjCError::NoMethod {
                class: "NSProxy".to_string(),
                selector: invocation.selector.clone(),
            });
        }
        let value = match self.handler.as_mut() {
            Some(handler) => {
                let mut inv = invocation.clone();
                let value = handler(&mut inv);
                inv.set_return_value(value.clone());
                self.forwarded.push(inv);
                value
            }
            None => {
                // No handler: the invocation still reaches the
                // target, recorded as forwarded with no return.
                self.forwarded.push(invocation);
                InvocationValue::Void
            }
        };
        Ok(value)
    }

    /// Convenience: forward a selector with arguments to the
    /// proxy, building the invocation here.
    pub fn send(
        &mut self,
        selector: &str,
        args: Vec<InvocationArg>,
    ) -> Result<InvocationValue, ObjCError> {
        let target = self.target.unwrap_or(0);
        let invocation = NSInvocation::new("NSProxy", target, selector, args);
        self.forward_invocation(invocation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_forwards_answer_to_handler() {
        let mut proxy = NSProxy::new(Some(0x100));
        proxy.register_signature("answer", "i@:");
        assert_eq!(proxy.method_signature_for_selector("answer"), Some("i@:"));
        assert_eq!(proxy.forwarding_target_for_selector("answer"), Some(0x100));
        proxy.set_handler(Box::new(|inv| {
            assert_eq!(inv.selector, "answer");
            assert_eq!(inv.target_handle, 0x100);
            InvocationValue::Int(42)
        }));
        let out = proxy.send("answer", vec![]).unwrap();
        assert_eq!(out, InvocationValue::Int(42));
        assert_eq!(proxy.forwarded().len(), 1);
        assert_eq!(proxy.forwarded()[0].selector, "answer");
        assert_eq!(
            proxy.forwarded()[0].return_value,
            Some(InvocationValue::Int(42))
        );
    }

    #[test]
    fn proxy_forwards_args_to_handler() {
        let mut proxy = NSProxy::new(Some(0x200));
        proxy.set_handler(Box::new(|inv| {
            let a = match inv.arg(0) {
                Some(InvocationArg::Int(v)) => *v,
                _ => 0,
            };
            let b = match inv.arg(1) {
                Some(InvocationArg::Int(v)) => *v,
                _ => 0,
            };
            InvocationValue::Int(a + b)
        }));
        let out = proxy
            .send(
                "add",
                vec![InvocationArg::Int(21), InvocationArg::Int(21)],
            )
            .unwrap();
        assert_eq!(out, InvocationValue::Int(42));
    }

    #[test]
    fn proxy_without_target_or_handler_is_an_error() {
        let mut proxy = NSProxy::new(None);
        assert!(matches!(
            proxy.send("answer", vec![]),
            Err(ObjCError::NoMethod { .. })
        ));
        assert_eq!(proxy.forwarded().len(), 0);
    }

    #[test]
    fn proxy_without_handler_records_forward_to_target() {
        let mut proxy = NSProxy::new(Some(0x300));
        let out = proxy.send("ping", vec![]).unwrap();
        assert_eq!(out, InvocationValue::Void);
        assert_eq!(proxy.forwarded().len(), 1);
        assert_eq!(proxy.forwarded()[0].selector, "ping");
    }

    #[test]
    fn proxy_target_can_change() {
        let mut proxy = NSProxy::new(Some(0x100));
        proxy.set_target(Some(0x400));
        assert_eq!(proxy.target(), Some(0x400));
        assert_eq!(proxy.forwarding_target_for_selector("any"), Some(0x400));
        proxy.set_target(None);
        assert_eq!(proxy.target(), None);
    }
}
