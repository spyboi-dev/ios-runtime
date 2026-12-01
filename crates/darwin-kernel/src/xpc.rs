//! XPC connections, in-process only.
//!
//! Real XPC is Mach IPC between processes; there is no second
//! process here, so a connection routes its messages to a handler
//! registered for the service name in the same process. The wire
//! shape is the same as the real one — a named message with an
//! opaque payload — and a handler answers with a reply message.
//! A connection that was never opened, or was closed, cannot send.

use crate::DarwinError;
use std::collections::HashMap;

/// One XPC message: a name plus an opaque payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XpcMessage {
    pub name: String,
    pub payload: Vec<u8>,
}

impl XpcMessage {
    pub fn new(name: impl Into<String>, payload: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            payload,
        }
    }

    /// A message carrying one u64, little-endian, like a reply
    /// code or a count.
    pub fn from_u64(name: impl Into<String>, value: u64) -> Self {
        Self {
            name: name.into(),
            payload: value.to_le_bytes().to_vec(),
        }
    }

    pub fn u64_payload(&self) -> Option<u64> {
        if self.payload.len() == 8 {
            Some(u64::from_le_bytes(self.payload.clone().try_into().unwrap()))
        } else {
            None
        }
    }
}

/// A handler for one service: takes a request, returns a reply.
pub type XpcHandler = Box<dyn Fn(&XpcMessage) -> Result<XpcMessage, DarwinError> + Send>;

/// The service directory: service name to handler.
pub struct XpcRegistry {
    handlers: HashMap<String, XpcHandler>,
}

impl Default for XpcRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl XpcRegistry {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
        }
    }

    pub fn register(
        &mut self,
        service: impl Into<String>,
        handler: XpcHandler,
    ) -> Result<(), DarwinError> {
        let service = service.into();
        if self.handlers.contains_key(&service) {
            return Err(DarwinError::ServiceAlreadyRegistered(service));
        }
        self.handlers.insert(service, handler);
        Ok(())
    }

    pub fn has_service(&self, service: &str) -> bool {
        self.handlers.contains_key(service)
    }

    pub fn service_count(&self) -> usize {
        self.handlers.len()
    }

    fn dispatch(&self, service: &str, msg: &XpcMessage) -> Result<XpcMessage, DarwinError> {
        let handler = self
            .handlers
            .get(service)
            .ok_or_else(|| DarwinError::UnknownService(service.to_string()))?;
        handler(msg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XpcConnectionState {
    Created,
    Connected,
    Closed,
}

/// One client-side XPC connection. The registry is shared by
/// reference count so the layer and the connection see the same
/// services.
pub struct XpcConnection {
    service: String,
    registry: std::rc::Rc<std::cell::RefCell<XpcRegistry>>,
    state: XpcConnectionState,
    /// Messages sent, in order, for tests to inspect.
    pub sent: Vec<XpcMessage>,
    /// Replies received, in order.
    pub replies: Vec<XpcMessage>,
}

impl XpcConnection {
    pub fn new(
        service: impl Into<String>,
        registry: std::rc::Rc<std::cell::RefCell<XpcRegistry>>,
    ) -> Self {
        Self {
            service: service.into(),
            registry,
            state: XpcConnectionState::Created,
            sent: Vec::new(),
            replies: Vec::new(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    pub fn state(&self) -> XpcConnectionState {
        self.state
    }

    /// Open the connection. The service must be registered.
    pub fn connect(&mut self) -> Result<(), DarwinError> {
        if self.state == XpcConnectionState::Closed {
            return Err(DarwinError::ConnectionClosed);
        }
        if !self.registry.borrow().has_service(&self.service) {
            return Err(DarwinError::UnknownService(self.service.clone()));
        }
        self.state = XpcConnectionState::Connected;
        Ok(())
    }

    /// Send a message and wait for the reply. The connection must
    /// be open; a closed connection is a typed error, never a hang.
    pub fn send(&mut self, msg: &XpcMessage) -> Result<XpcMessage, DarwinError> {
        if self.state != XpcConnectionState::Connected {
            return Err(DarwinError::ConnectionClosed);
        }
        let reply = self.registry.borrow().dispatch(&self.service, msg)?;
        self.sent.push(msg.clone());
        self.replies.push(reply.clone());
        Ok(reply)
    }

    pub fn close(&mut self) {
        self.state = XpcConnectionState::Closed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with_echo() -> std::rc::Rc<std::cell::RefCell<XpcRegistry>> {
        let mut registry = XpcRegistry::new();
        registry
            .register(
                "com.spyboy.echo",
                Box::new(|msg: &XpcMessage| {
                    Ok(XpcMessage::new(format!("{}-reply", msg.name), msg.payload.clone()))
                }),
            )
            .unwrap();
        registry
            .register(
                "com.spyboy.adder",
                Box::new(|msg: &XpcMessage| {
                    let v = msg.u64_payload().unwrap_or(0);
                    Ok(XpcMessage::from_u64("sum", v + 21))
                }),
            )
            .unwrap();
        std::rc::Rc::new(std::cell::RefCell::new(registry))
    }

    #[test]
    fn xpc_message_round_trips_and_replies() {
        let registry = registry_with_echo();
        let mut conn = XpcConnection::new("com.spyboy.echo", registry);
        assert_eq!(conn.state(), XpcConnectionState::Created);
        conn.connect().unwrap();
        assert_eq!(conn.state(), XpcConnectionState::Connected);
        let reply = conn
            .send(&XpcMessage::new("ping", b"hello".to_vec()))
            .unwrap();
        assert_eq!(reply.name, "ping-reply");
        assert_eq!(reply.payload, b"hello");
        assert_eq!(conn.sent.len(), 1);
        assert_eq!(conn.replies.len(), 1);
    }

    #[test]
    fn xpc_handler_computes_a_reply() {
        let registry = registry_with_echo();
        let mut conn = XpcConnection::new("com.spyboy.adder", registry);
        conn.connect().unwrap();
        let reply = conn.send(&XpcMessage::from_u64("add", 21)).unwrap();
        assert_eq!(reply.u64_payload(), Some(42));
    }

    #[test]
    fn xpc_unknown_service_fails_to_connect() {
        let registry = registry_with_echo();
        let mut conn = XpcConnection::new("com.spyboy.missing", registry);
        assert!(matches!(
            conn.connect(),
            Err(DarwinError::UnknownService(_))
        ));
    }

    #[test]
    fn xpc_send_before_connect_and_after_close_fails() {
        let registry = registry_with_echo();
        let mut conn = XpcConnection::new("com.spyboy.echo", registry);
        assert!(matches!(
            conn.send(&XpcMessage::new("ping", vec![])),
            Err(DarwinError::ConnectionClosed)
        ));
        conn.connect().unwrap();
        conn.close();
        assert_eq!(conn.state(), XpcConnectionState::Closed);
        assert!(matches!(
            conn.send(&XpcMessage::new("ping", vec![])),
            Err(DarwinError::ConnectionClosed)
        ));
        assert!(matches!(
            conn.connect(),
            Err(DarwinError::ConnectionClosed)
        ));
    }

    #[test]
    fn xpc_double_registration_is_an_error() {
        let mut registry = XpcRegistry::new();
        registry
            .register("com.spyboy.once", Box::new(|m| Ok(m.clone())))
            .unwrap();
        assert!(matches!(
            registry.register("com.spyboy.once", Box::new(|m| Ok(m.clone()))),
            Err(DarwinError::ServiceAlreadyRegistered(_))
        ));
        assert_eq!(registry.service_count(), 1);
    }
}
