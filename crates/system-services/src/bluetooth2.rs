//! CoreBluetooth peripheral side: `CBPeripheralManager`,
//! `CBService`, `CBCharacteristic`.
//!
//! Milestone 45. This is the other half of the radio from
//! `bluetooth.rs`: where the central manager discovers and reads,
//! the peripheral manager advertises services and answers reads
//! and writes. Advertising needs the radio powered on and at
//! least one service; updating a value needs advertising.
//! Characteristic values are stored bytes, not a live sensor:
//! a read returns what was written or the initial value.

use crate::beacons::{CBATTError, CBATTRequest};
use crate::bluetooth3::CBDescriptor;
use crate::ServiceError;

/// What a central may do with a characteristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CBCharacteristicProperty {
    Read,
    Write,
    Notify,
    Indicate,
}

/// One characteristic on a service: a UUID, its properties, and
/// the bytes a read returns. Round 2 adds descriptors and the
/// centrals subscribed for notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CBCharacteristic {
    pub uuid: String,
    pub properties: Vec<CBCharacteristicProperty>,
    pub value: Vec<u8>,
    pub descriptors: Vec<CBDescriptor>,
    pub subscribed_centrals: Vec<String>,
}

impl CBCharacteristic {
    pub fn new(uuid: &str, properties: Vec<CBCharacteristicProperty>, value: Vec<u8>) -> Self {
        Self {
            uuid: uuid.to_string(),
            properties,
            value,
            descriptors: Vec::new(),
            subscribed_centrals: Vec::new(),
        }
    }

    pub fn add_descriptor(&mut self, descriptor: CBDescriptor) {
        if let Some(existing) = self
            .descriptors
            .iter_mut()
            .find(|d| d.uuid == descriptor.uuid)
        {
            *existing = descriptor;
        } else {
            self.descriptors.push(descriptor);
        }
    }

    pub fn descriptor(&self, uuid: &str) -> Option<&CBDescriptor> {
        self.descriptors.iter().find(|d| d.uuid == uuid)
    }

    /// Subscribe a central for notifications. Returns whether
    /// it was newly subscribed.
    pub fn subscribe(&mut self, central: &str) -> bool {
        if self.subscribed_centrals.iter().any(|c| c == central) {
            return false;
        }
        self.subscribed_centrals.push(central.to_string());
        true
    }

    pub fn unsubscribe(&mut self, central: &str) -> bool {
        let before = self.subscribed_centrals.len();
        self.subscribed_centrals.retain(|c| c != central);
        self.subscribed_centrals.len() != before
    }

    pub fn is_readable(&self) -> bool {
        self.properties.contains(&CBCharacteristicProperty::Read)
    }

    pub fn is_writable(&self) -> bool {
        self.properties.contains(&CBCharacteristicProperty::Write)
    }

    pub fn is_notifiable(&self) -> bool {
        self.properties
            .contains(&CBCharacteristicProperty::Notify)
            || self.properties.contains(&CBCharacteristicProperty::Indicate)
    }
}

/// One GATT service: a UUID, a primary flag, and its
/// characteristics. Characteristic UUIDs must be unique within
/// the service. Round 2 adds included services: a service can
/// reference other services by UUID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CBService {
    pub uuid: String,
    pub primary: bool,
    pub characteristics: Vec<CBCharacteristic>,
    pub included_services: Vec<CBService>,
}

impl CBService {
    pub fn new(uuid: &str, primary: bool, characteristics: Vec<CBCharacteristic>) -> Self {
        Self {
            uuid: uuid.to_string(),
            primary,
            characteristics,
            included_services: Vec::new(),
        }
    }

    pub fn characteristic(&self, uuid: &str) -> Option<&CBCharacteristic> {
        self.characteristics.iter().find(|c| c.uuid == uuid)
    }

    pub fn add_included_service(&mut self, service: CBService) {
        if let Some(existing) = self
            .included_services
            .iter_mut()
            .find(|s| s.uuid == service.uuid)
        {
            *existing = service;
        } else {
            self.included_services.push(service);
        }
    }

    pub fn included_service(&self, uuid: &str) -> Option<&CBService> {
        self.included_services.iter().find(|s| s.uuid == uuid)
    }
}

/// `CBPeripheralManager`. `power_on` turns the radio on;
/// `add_service` registers a service; `start_advertising`
/// advertises them; `update_value` notifies subscribers of a
/// characteristic and records the update. Round 2 adds ATT
/// request handling: the host delivers read/write requests
/// through `receive_att_request` and the manager answers them
/// in order, plus L2CAP channel publishing and a desired
/// connection latency.
pub struct CBPeripheralManager {
    powered_on: bool,
    advertising: bool,
    services: Vec<CBService>,
    update_log: Vec<(String, Vec<u8>)>,
    pending_requests: Vec<CBATTRequest>,
    l2cap_channels: Vec<u16>,
    next_psm: u16,
    desired_latency: Option<u8>,
}

impl CBPeripheralManager {
    pub fn new() -> Self {
        Self {
            powered_on: false,
            advertising: false,
            services: Vec::new(),
            update_log: Vec::new(),
            pending_requests: Vec::new(),
            l2cap_channels: Vec::new(),
            next_psm: 0x1001,
            desired_latency: None,
        }
    }

    /// Deliver an ATT read/write request from a central. Needs
    /// the radio on and a characteristic with that UUID.
    pub fn receive_att_request(&mut self, request: CBATTRequest) -> Result<(), ServiceError> {
        self.require_powered_on()?;
        if self
            .find_characteristic(&request.characteristic_uuid.value)
            .is_none()
        {
            return Err(ServiceError::NotFound(format!(
                "characteristic {}",
                request.characteristic_uuid
            )));
        }
        self.pending_requests.push(request);
        Ok(())
    }

    pub fn pending_att_requests(&self) -> &[CBATTRequest] {
        &self.pending_requests
    }

    /// Answer the pending request at `index` with bytes, or
    /// with an error. The request is removed from the queue and
    /// the answer is recorded on it.
    pub fn respond_to_att_request(
        &mut self,
        index: usize,
        result: Result<Vec<u8>, CBATTError>,
    ) -> Result<(), ServiceError> {
        let mut request = self
            .pending_requests
            .get(index)
            .cloned()
            .ok_or_else(|| ServiceError::NotFound(format!("ATT request {index}")))?;
        match result {
            Ok(value) => request.respond(value),
            Err(error) => request.respond_with_error(error),
        }
        self.pending_requests.remove(index);
        self.update_log.push((
            format!("att:{}", request.characteristic_uuid),
            request.response.clone().unwrap_or_default(),
        ));
        Ok(())
    }

    /// Publish an L2CAP channel and return its PSM. PSMs start
    /// at 0x1001 and increase.
    pub fn publish_l2cap_channel(&mut self) -> Result<u16, ServiceError> {
        self.require_powered_on()?;
        let psm = self.next_psm;
        self.next_psm = self.next_psm.wrapping_add(1);
        self.l2cap_channels.push(psm);
        Ok(psm)
    }

    pub fn unpublish_l2cap_channel(&mut self, psm: u16) -> bool {
        let before = self.l2cap_channels.len();
        self.l2cap_channels.retain(|p| *p != psm);
        self.l2cap_channels.len() != before
    }

    pub fn l2cap_channels(&self) -> &[u16] {
        &self.l2cap_channels
    }

    pub fn set_desired_connection_latency(&mut self, latency: u8) {
        self.desired_latency = Some(latency);
    }

    pub fn desired_connection_latency(&self) -> Option<u8> {
        self.desired_latency
    }

    /// Remove every service. Advertising stops with them.
    pub fn remove_all_services(&mut self) {
        self.services.clear();
        self.advertising = false;
    }

    pub fn is_powered_on(&self) -> bool {
        self.powered_on
    }

    pub fn is_advertising(&self) -> bool {
        self.advertising
    }

    pub fn power_on(&mut self) {
        self.powered_on = true;
    }

    pub fn power_off(&mut self) {
        self.powered_on = false;
        self.advertising = false;
    }

    fn require_powered_on(&self) -> Result<(), ServiceError> {
        if !self.powered_on {
            return Err(ServiceError::NotAuthorized(
                "bluetooth is not powered on".to_string(),
            ));
        }
        Ok(())
    }

    /// Register a service. Needs the radio on; a service UUID
    /// already registered is a duplicate.
    pub fn add_service(&mut self, service: CBService) -> Result<(), ServiceError> {
        self.require_powered_on()?;
        if self.services.iter().any(|s| s.uuid == service.uuid) {
            return Err(ServiceError::Invalid(format!(
                "service {} is already registered",
                service.uuid
            )));
        }
        self.services.push(service);
        Ok(())
    }

    pub fn remove_service(&mut self, uuid: &str) -> Result<(), ServiceError> {
        let before = self.services.len();
        self.services.retain(|s| s.uuid != uuid);
        if self.services.len() == before {
            return Err(ServiceError::NotFound(format!("service {uuid}")));
        }
        if self.services.is_empty() {
            self.advertising = false;
        }
        Ok(())
    }

    pub fn services(&self) -> &[CBService] {
        &self.services
    }

    /// Start advertising the registered services. Needs the
    /// radio on and at least one service.
    pub fn start_advertising(&mut self) -> Result<(), ServiceError> {
        self.require_powered_on()?;
        if self.services.is_empty() {
            return Err(ServiceError::Invalid(
                "cannot advertise with no services".to_string(),
            ));
        }
        self.advertising = true;
        Ok(())
    }

    pub fn stop_advertising(&mut self) {
        self.advertising = false;
    }

    fn find_characteristic_mut(&mut self, uuid: &str) -> Option<&mut CBCharacteristic> {
        self.services
            .iter_mut()
            .flat_map(|s| s.characteristics.iter_mut())
            .find(|c| c.uuid == uuid)
    }

    fn find_characteristic(&self, uuid: &str) -> Option<&CBCharacteristic> {
        self.services
            .iter()
            .flat_map(|s| s.characteristics.iter())
            .find(|c| c.uuid == uuid)
    }

    /// Read a characteristic's stored value. Needs the
    /// characteristic to exist and be readable.
    pub fn read_value(&self, uuid: &str) -> Result<Vec<u8>, ServiceError> {
        let characteristic = self
            .find_characteristic(uuid)
            .ok_or_else(|| ServiceError::NotFound(format!("characteristic {uuid}")))?;
        if !characteristic.is_readable() {
            return Err(ServiceError::NotAuthorized(format!(
                "characteristic {uuid} is not readable"
            )));
        }
        Ok(characteristic.value.clone())
    }

    /// Write a characteristic's stored value. Needs the
    /// characteristic to exist and be writable.
    pub fn write_value(&mut self, uuid: &str, value: Vec<u8>) -> Result<(), ServiceError> {
        let characteristic = self
            .find_characteristic_mut(uuid)
            .ok_or_else(|| ServiceError::NotFound(format!("characteristic {uuid}")))?;
        if !characteristic.is_writable() {
            return Err(ServiceError::NotAuthorized(format!(
                "characteristic {uuid} is not writable"
            )));
        }
        characteristic.value = value;
        Ok(())
    }

    /// Notify subscribers of a new value. Needs advertising and
    /// a notifiable characteristic; the update is recorded.
    pub fn update_value(&mut self, uuid: &str, value: Vec<u8>) -> Result<bool, ServiceError> {
        if !self.advertising {
            return Err(ServiceError::NotAuthorized(
                "not advertising".to_string(),
            ));
        }
        let characteristic = self
            .find_characteristic_mut(uuid)
            .ok_or_else(|| ServiceError::NotFound(format!("characteristic {uuid}")))?;
        if !characteristic.is_notifiable() {
            return Err(ServiceError::NotAuthorized(format!(
                "characteristic {uuid} is not notifiable"
            )));
        }
        characteristic.value = value.clone();
        self.update_log.push((uuid.to_string(), value));
        Ok(true)
    }

    pub fn update_log(&self) -> &[(String, Vec<u8>)] {
        &self.update_log
    }
}

impl Default for CBPeripheralManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beacons::CBUUID;

    fn battery_service() -> CBService {
        CBService::new(
            "180F",
            true,
            vec![
                CBCharacteristic::new(
                    "2A19",
                    vec![
                        CBCharacteristicProperty::Read,
                        CBCharacteristicProperty::Notify,
                    ],
                    vec![100],
                ),
                CBCharacteristic::new(
                    "2A1A",
                    vec![
                        CBCharacteristicProperty::Read,
                        CBCharacteristicProperty::Write,
                    ],
                    vec![],
                ),
                CBCharacteristic::new(
                    "2A1B",
                    vec![CBCharacteristicProperty::Write],
                    vec![],
                ),
            ],
        )
    }

    #[test]
    fn advertise_read_write_notify() {
        let mut manager = CBPeripheralManager::new();
        assert!(matches!(
            manager.add_service(battery_service()),
            Err(ServiceError::NotAuthorized(_))
        ));
        manager.power_on();
        manager.add_service(battery_service()).unwrap();
        assert!(matches!(
            manager.add_service(battery_service()),
            Err(ServiceError::Invalid(_))
        ));
        assert!(matches!(
            manager.start_advertising(),
            Ok(())
        ));
        assert!(manager.is_advertising());
        assert_eq!(manager.read_value("2A19").unwrap(), vec![100]);
        manager.write_value("2A1A", vec![1, 2]).unwrap();
        assert_eq!(manager.read_value("2A1A").unwrap(), vec![1, 2]);
        assert!(manager.update_value("2A19", vec![99]).unwrap());
        assert_eq!(manager.update_log().len(), 1);
        assert_eq!(manager.read_value("2A19").unwrap(), vec![99]);
    }

    #[test]
    fn wrong_state_and_wrong_property_fail() {
        let mut manager = CBPeripheralManager::new();
        manager.power_on();
        assert!(matches!(
            manager.start_advertising(),
            Err(ServiceError::Invalid(_))
        ));
        manager.add_service(battery_service()).unwrap();
        assert!(matches!(
            manager.read_value("2A1B"),
            Err(ServiceError::NotAuthorized(_))
        ));
        assert!(matches!(
            manager.write_value("2A19", vec![0]),
            Err(ServiceError::NotAuthorized(_))
        ));
        assert!(matches!(
            manager.update_value("2A19", vec![0]),
            Err(ServiceError::NotAuthorized(_))
        ));
        assert!(matches!(
            manager.read_value("2A99"),
            Err(ServiceError::NotFound(_))
        ));
    }

    #[test]
    fn removing_last_service_stops_advertising() {
        let mut manager = CBPeripheralManager::new();
        manager.power_on();
        manager.add_service(battery_service()).unwrap();
        manager.start_advertising().unwrap();
        manager.remove_service("180F").unwrap();
        assert!(!manager.is_advertising());
        assert!(matches!(
            manager.remove_service("180F"),
            Err(ServiceError::NotFound(_))
        ));
    }

    #[test]
    fn characteristic_descriptors_and_subscriptions() {
        let mut c = CBCharacteristic::new(
            "2A19",
            vec![CBCharacteristicProperty::Read, CBCharacteristicProperty::Notify],
            vec![100],
        );
        c.add_descriptor(CBDescriptor::new("2902", vec![0x01, 0x00]));
        c.add_descriptor(CBDescriptor::new("2901", b"Battery".to_vec()));
        assert_eq!(c.descriptors.len(), 2);
        assert_eq!(
            c.descriptor("2902").unwrap().value,
            vec![0x01, 0x00]
        );
        assert!(c.descriptor("2903").is_none());
        assert!(c.subscribe("central-1"));
        assert!(!c.subscribe("central-1"));
        assert!(c.subscribe("central-2"));
        assert_eq!(c.subscribed_centrals.len(), 2);
        assert!(c.unsubscribe("central-1"));
        assert!(!c.unsubscribe("central-1"));
        assert_eq!(c.subscribed_centrals, vec!["central-2".to_string()]);
    }

    #[test]
    fn service_included_services() {
        let mut outer = CBService::new("180F", true, vec![]);
        let inner = CBService::new("180A", true, vec![]);
        outer.add_included_service(inner);
        assert_eq!(outer.included_services.len(), 1);
        assert!(outer.included_service("180A").is_some());
        assert!(outer.included_service("180F").is_none());
    }

    #[test]
    fn att_requests_are_answered_in_order() {
        let mut manager = CBPeripheralManager::new();
        manager.power_on();
        manager.add_service(battery_service()).unwrap();
        manager
            .receive_att_request(CBATTRequest::new(
                CBUUID::from_string("2A19"),
                0,
                vec![],
                "central-1",
            ))
            .unwrap();
        manager
            .receive_att_request(CBATTRequest::new(
                CBUUID::from_string("2A19"),
                0,
                vec![],
                "central-2",
            ))
            .unwrap();
        assert_eq!(manager.pending_att_requests().len(), 2);
        manager
            .respond_to_att_request(0, Ok(vec![42]))
            .unwrap();
        assert_eq!(manager.pending_att_requests().len(), 1);
        manager
            .respond_to_att_request(0, Err(CBATTError::ReadNotPermitted))
            .unwrap();
        assert!(manager.pending_att_requests().is_empty());
        assert!(matches!(
            manager.respond_to_att_request(0, Ok(vec![])),
            Err(ServiceError::NotFound(_))
        ));
        assert!(matches!(
            manager.receive_att_request(CBATTRequest::new(
                CBUUID::from_string("2A99"),
                0,
                vec![],
                "central-1",
            )),
            Err(ServiceError::NotFound(_))
        ));
    }

    #[test]
    fn l2cap_channels_and_latency() {
        let mut manager = CBPeripheralManager::new();
        assert!(matches!(
            manager.publish_l2cap_channel(),
            Err(ServiceError::NotAuthorized(_))
        ));
        manager.power_on();
        let psm1 = manager.publish_l2cap_channel().unwrap();
        let psm2 = manager.publish_l2cap_channel().unwrap();
        assert_eq!(psm1, 0x1001);
        assert_eq!(psm2, 0x1002);
        assert_eq!(manager.l2cap_channels(), &[0x1001, 0x1002]);
        assert!(manager.unpublish_l2cap_channel(psm1));
        assert!(!manager.unpublish_l2cap_channel(psm1));
        manager.set_desired_connection_latency(4);
        assert_eq!(manager.desired_connection_latency(), Some(4));
        manager.add_service(battery_service()).unwrap();
        manager.start_advertising().unwrap();
        manager.remove_all_services();
        assert!(manager.services().is_empty());
        assert!(!manager.is_advertising());
    }
}
