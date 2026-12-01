//! CallKit: call reporting and lifecycle.
//!
//! A provider reports calls and answers the actions a call
//! controller requests: answer, hold, resume, end. Calls move
//! through their states only along legal transitions, and the
//! provider records every action in order. Nothing here touches
//! telephony; the provider is the record of what the app asked
//! for.

use crate::ServicesError;
use std::collections::HashMap;

/// Call states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    Incoming,
    Connecting,
    Active,
    Held,
    Ended,
}

/// One call: its UUID, the handle (number or contact name),
/// state, direction, and active seconds.
#[derive(Debug, Clone)]
pub struct PhoneCall {
    pub uuid: String,
    pub handle: String,
    pub state: CallState,
    pub outgoing: bool,
    /// Seconds the call has been active.
    pub duration: u64,
}

/// A CallKit provider: the calls it knows and the actions it
/// reported, in order.
#[derive(Debug, Default)]
pub struct CallProvider {
    pub calls: HashMap<String, PhoneCall>,
    /// Actions reported, in order: "incoming <uuid>",
    /// "started <uuid>", "answered <uuid>", "held <uuid>",
    /// "resumed <uuid>", "ended <uuid>".
    pub reported: Vec<String>,
}

impl CallProvider {
    pub fn new() -> Self {
        Self::default()
    }

    fn get_mut(&mut self, uuid: &str) -> Result<&mut PhoneCall, ServicesError> {
        self.calls
            .get_mut(uuid)
            .ok_or_else(|| ServicesError::UnknownCall(uuid.to_string()))
    }

    /// Report an incoming call. A UUID already in use is an error.
    pub fn report_incoming(&mut self, uuid: &str, handle: &str) -> Result<(), ServicesError> {
        if self.calls.contains_key(uuid) {
            return Err(ServicesError::InvalidCallState(format!(
                "call {uuid} already reported"
            )));
        }
        self.calls.insert(
            uuid.to_string(),
            PhoneCall {
                uuid: uuid.to_string(),
                handle: handle.to_string(),
                state: CallState::Incoming,
                outgoing: false,
                duration: 0,
            },
        );
        self.reported.push(format!("incoming {uuid}"));
        Ok(())
    }

    /// Report an outgoing call, which starts connecting.
    pub fn report_outgoing(&mut self, uuid: &str, handle: &str) -> Result<(), ServicesError> {
        if self.calls.contains_key(uuid) {
            return Err(ServicesError::InvalidCallState(format!(
                "call {uuid} already reported"
            )));
        }
        self.calls.insert(
            uuid.to_string(),
            PhoneCall {
                uuid: uuid.to_string(),
                handle: handle.to_string(),
                state: CallState::Connecting,
                outgoing: true,
                duration: 0,
            },
        );
        self.reported.push(format!("started {uuid}"));
        Ok(())
    }

    /// Answer an incoming call, or connect an outgoing one.
    pub fn answer(&mut self, uuid: &str) -> Result<(), ServicesError> {
        let call = self.get_mut(uuid)?;
        match call.state {
            CallState::Incoming | CallState::Connecting => {
                call.state = CallState::Active;
            }
            _ => {
                return Err(ServicesError::InvalidCallState(format!(
                    "cannot answer a call in state {:?}",
                    call.state
                )))
            }
        }
        self.reported.push(format!("answered {uuid}"));
        Ok(())
    }

    /// Hold an active call.
    pub fn hold(&mut self, uuid: &str) -> Result<(), ServicesError> {
        let call = self.get_mut(uuid)?;
        if call.state != CallState::Active {
            return Err(ServicesError::InvalidCallState(format!(
                "cannot hold a call in state {:?}",
                call.state
            )));
        }
        call.state = CallState::Held;
        self.reported.push(format!("held {uuid}"));
        Ok(())
    }

    /// Resume a held call.
    pub fn resume(&mut self, uuid: &str) -> Result<(), ServicesError> {
        let call = self.get_mut(uuid)?;
        if call.state != CallState::Held {
            return Err(ServicesError::InvalidCallState(format!(
                "cannot resume a call in state {:?}",
                call.state
            )));
        }
        call.state = CallState::Active;
        self.reported.push(format!("resumed {uuid}"));
        Ok(())
    }

    /// End a call from any state except already ended.
    pub fn end(&mut self, uuid: &str) -> Result<(), ServicesError> {
        let call = self.get_mut(uuid)?;
        if call.state == CallState::Ended {
            return Err(ServicesError::InvalidCallState(format!(
                "call {uuid} already ended"
            )));
        }
        call.state = CallState::Ended;
        self.reported.push(format!("ended {uuid}"));
        Ok(())
    }

    /// Advance the clock for one call: only active calls accrue
    /// duration.
    pub fn tick(&mut self, uuid: &str, seconds: u64) -> Result<(), ServicesError> {
        let call = self.get_mut(uuid)?;
        if call.state == CallState::Active {
            call.duration += seconds;
        }
        Ok(())
    }

    pub fn call(&self, uuid: &str) -> Option<&PhoneCall> {
        self.calls.get(uuid)
    }

    /// Calls that are incoming, connecting, active, or held.
    pub fn active_calls(&self) -> Vec<&PhoneCall> {
        self.calls
            .values()
            .filter(|c| c.state != CallState::Ended)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_call_full_lifecycle() {
        let mut provider = CallProvider::new();
        provider.report_incoming("uuid-1", "Ana").unwrap();
        assert_eq!(provider.call("uuid-1").unwrap().state, CallState::Incoming);
        assert_eq!(provider.active_calls().len(), 1);
        provider.answer("uuid-1").unwrap();
        provider.tick("uuid-1", 30).unwrap();
        assert_eq!(provider.call("uuid-1").unwrap().duration, 30);
        provider.hold("uuid-1").unwrap();
        provider.tick("uuid-1", 30).unwrap();
        assert_eq!(provider.call("uuid-1").unwrap().duration, 30);
        provider.resume("uuid-1").unwrap();
        provider.tick("uuid-1", 12).unwrap();
        assert_eq!(provider.call("uuid-1").unwrap().duration, 42);
        provider.end("uuid-1").unwrap();
        assert_eq!(provider.call("uuid-1").unwrap().state, CallState::Ended);
        assert!(provider.active_calls().is_empty());
        assert_eq!(
            provider.reported,
            vec![
                "incoming uuid-1",
                "answered uuid-1",
                "held uuid-1",
                "resumed uuid-1",
                "ended uuid-1",
            ]
        );
    }

    #[test]
    fn outgoing_call_and_illegal_transitions() {
        let mut provider = CallProvider::new();
        provider.report_outgoing("uuid-2", "Bo").unwrap();
        assert_eq!(
            provider.call("uuid-2").unwrap().state,
            CallState::Connecting
        );
        // Holding a connecting call is illegal.
        assert!(matches!(
            provider.hold("uuid-2"),
            Err(ServicesError::InvalidCallState(_))
        ));
        provider.answer("uuid-2").unwrap();
        // Answering an active call is illegal.
        assert!(matches!(
            provider.answer("uuid-2"),
            Err(ServicesError::InvalidCallState(_))
        ));
        // Unknown calls are errors everywhere.
        assert!(matches!(
            provider.end("uuid-nope"),
            Err(ServicesError::UnknownCall(_))
        ));
        // Reporting the same UUID twice is an error.
        assert!(matches!(
            provider.report_incoming("uuid-2", "Bo"),
            Err(ServicesError::InvalidCallState(_))
        ));
        provider.end("uuid-2").unwrap();
        assert!(matches!(
            provider.end("uuid-2"),
            Err(ServicesError::InvalidCallState(_))
        ));
    }
}
