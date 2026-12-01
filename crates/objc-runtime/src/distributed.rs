//! Distributed objects: a mock proxy to a remote object.
//!
//! Milestone 35. Real distributed objects (`NSConnection`,
//! `NSDistantObject`) vend an object in one process to another
//! over Mach messages. The transport here is in-process: a
//! `DistributedObjectServer` registers named objects with
//! handlers, and a `DistantObject` proxy routes a selector and
//! arguments to the handler for its name. The server records
//! every call it answers, so tests can assert the proxy really
//! went through the remote object.

use crate::forwarding::{InvocationArg, InvocationValue, NSInvocation};
use crate::ObjCError;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The server side: named objects, each with a handler that
/// answers invocations. Shared through `Rc<RefCell<_>>` so
/// proxies and the server can both hold it.
pub struct DistributedObjectServer {
    handlers: HashMap<String, Box<dyn Fn(&mut NSInvocation) -> InvocationValue>>,
    /// (object name, selector) for every call answered, in order.
    call_log: Vec<(String, String)>,
}

impl DistributedObjectServer {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            call_log: Vec::new(),
        }
    }

    /// Register an object by name with the handler that answers
    /// its messages.
    pub fn register(
        &mut self,
        name: &str,
        handler: Box<dyn Fn(&mut NSInvocation) -> InvocationValue>,
    ) {
        self.handlers.insert(name.to_string(), handler);
    }

    /// Remove a registered object. Proxies to it fail from here.
    pub fn unregister(&mut self, name: &str) -> bool {
        self.handlers.remove(name).is_some()
    }

    pub fn is_registered(&self, name: &str) -> bool {
        self.handlers.contains_key(name)
    }

    pub fn registered_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.handlers.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn call_log(&self) -> &[(String, String)] {
        &self.call_log
    }

    fn invoke(
        &mut self,
        name: &str,
        invocation: &mut NSInvocation,
    ) -> Result<InvocationValue, ObjCError> {
        let handler = self.handlers.get_mut(name).ok_or(ObjCError::NoMethod {
            class: name.to_string(),
            selector: invocation.selector.clone(),
        })?;
        self.call_log
            .push((name.to_string(), invocation.selector.clone()));
        let value = handler(invocation);
        invocation.set_return_value(value.clone());
        Ok(value)
    }
}

/// A proxy to an object registered on a
/// `DistributedObjectServer`. Calls go through the server's
/// handler for the name, exactly as a remote message would.
pub struct DistantObject {
    name: String,
    server: Rc<RefCell<DistributedObjectServer>>,
}

impl DistantObject {
    /// Look up a proxy by name. Returns `None` when no object
    /// is registered under that name.
    pub fn lookup(
        server: &Rc<RefCell<DistributedObjectServer>>,
        name: &str,
    ) -> Option<Self> {
        if server.borrow().is_registered(name) {
            Some(Self {
                name: name.to_string(),
                server: server.clone(),
            })
        } else {
            None
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Send a selector with arguments to the remote object.
    pub fn send(
        &self,
        selector: &str,
        args: Vec<InvocationArg>,
    ) -> Result<InvocationValue, ObjCError> {
        let mut invocation = NSInvocation::new(&self.name, 0, selector, args);
        self.server.borrow_mut().invoke(&self.name, &mut invocation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_with_calculator() -> Rc<RefCell<DistributedObjectServer>> {
        let server = Rc::new(RefCell::new(DistributedObjectServer::new()));
        server.borrow_mut().register(
            "Calculator",
            Box::new(|inv| {
                let a = match inv.arg(0) {
                    Some(InvocationArg::Int(v)) => *v,
                    _ => 0,
                };
                let b = match inv.arg(1) {
                    Some(InvocationArg::Int(v)) => *v,
                    _ => 0,
                };
                InvocationValue::Int(a + b)
            }),
        );
        server
    }

    #[test]
    fn proxy_routes_call_to_remote_object() {
        let server = server_with_calculator();
        let proxy = DistantObject::lookup(&server, "Calculator").unwrap();
        assert_eq!(proxy.name(), "Calculator");
        let out = proxy
            .send(
                "add",
                vec![InvocationArg::Int(21), InvocationArg::Int(21)],
            )
            .unwrap();
        assert_eq!(out, InvocationValue::Int(42));
        assert_eq!(
            server.borrow().call_log(),
            &[("Calculator".to_string(), "add".to_string())]
        );
    }

    #[test]
    fn lookup_of_unknown_object_returns_none() {
        let server = server_with_calculator();
        assert!(DistantObject::lookup(&server, "Missing").is_none());
        assert_eq!(
            server.borrow().registered_names(),
            vec!["Calculator".to_string()]
        );
    }

    #[test]
    fn unregistered_object_fails_to_answer() {
        let server = server_with_calculator();
        let proxy = DistantObject::lookup(&server, "Calculator").unwrap();
        assert!(server.borrow_mut().unregister("Calculator"));
        assert!(matches!(
            proxy.send("add", vec![]),
            Err(ObjCError::NoMethod { .. })
        ));
        // The failed call is not logged: the server never answered.
        assert_eq!(server.borrow().call_log().len(), 0);
    }

    #[test]
    fn two_proxies_share_one_server() {
        let server = server_with_calculator();
        server.borrow_mut().register(
            "Greeter",
            Box::new(|_| InvocationValue::Text("hello".to_string())),
        );
        let calc = DistantObject::lookup(&server, "Calculator").unwrap();
        let greeter = DistantObject::lookup(&server, "Greeter").unwrap();
        assert_eq!(
            calc.send(
                "add",
                vec![InvocationArg::Int(1), InvocationArg::Int(2)]
            )
            .unwrap(),
            InvocationValue::Int(3)
        );
        assert_eq!(
            greeter.send("greet", vec![]).unwrap(),
            InvocationValue::Text("hello".to_string())
        );
        assert_eq!(server.borrow().call_log().len(), 2);
    }
}
