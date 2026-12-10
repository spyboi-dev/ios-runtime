//! IOKit: a mock device registry in the shape of
//! `IORegistryEntry` / `IOService`.
//!
//! Milestone 43. A real IOKit registry is a tree of device
//! objects with properties, parents, and children, matched by
//! class and name. This registry keeps that shape in process:
//! services register with a class name and string properties,
//! children attach to parents, and lookups run by name, by
//! class, or by parent. It is a registry, not a driver: no
//! hardware is probed, and the properties are the ones the
//! caller registered. The well-known service names here
//! (`IOPlatformExpertDevice`, `AppleARMPE`, and the rest) are
//! the names iOS device trees use; the registry only holds
//! entries the runtime or a test put there.

use std::collections::HashMap;

/// IOKit class of the kernel network stack service. configd's
/// InterfaceNamer waits for this service before it publishes
/// interface names; without it, `SCNetworkInterfaceCopyAll`
/// callers block until the namer's stack timeout.
pub const IO_NETWORK_STACK_CLASS: &str = "IONetworkStack";

/// User client class the network stack vends to userspace.
pub const IO_NETWORK_STACK_USER_CLIENT: &str = "IONetworkStackUserClient";

/// Provider class the network stack matches against.
pub const IO_RESOURCES_CLASS: &str = "IOResources";

/// IOKit class guest libSMC matches (`IOServiceMatching
/// ("AppleSMC")`). The endpoint we publish is a subclass in
/// the real class chain
/// (AppleSMCKeysEndpoint > AppleSMC > IOService); this
/// registry has no superclass chain, so conformance is a
/// class-name match against either name.
pub const APPLE_SMC_CLASS: &str = "AppleSMC";

/// The keys endpoint published under `IOResources` at boot.
/// It holds no keys: it exists so SMC clients that open the
/// service unconditionally (libSMC, PerfPowerServices) get
/// terminal answers instead of walking key indexes forever.
pub const APPLE_SMC_KEYS_ENDPOINT_CLASS: &str = "AppleSMCKeysEndpoint";

/// User client class the SMC endpoint vends to userspace.
pub const APPLE_SMC_USER_CLIENT: &str = "AppleSMCClient";

/// IOReturn: the call succeeded.
pub const KIO_RETURN_SUCCESS: i32 = 0;

/// IOReturn: the selector is not implemented
/// (`kIOReturnUnsupported`).
pub const KIO_RETURN_UNSUPPORTED: i32 = 0xe000_02c7_u32 as i32;

/// IOReturn: an argument was invalid
/// (`kIOReturnBadArgument`).
pub const KIO_RETURN_BAD_ARGUMENT: i32 = 0xe000_02c2_u32 as i32;

/// IOReturn: the service is not in the registry
/// (`kIOReturnNotFound`).
pub const KIO_RETURN_NOT_FOUND: i32 = 0xe000_02f0_u32 as i32;

/// Size of libSMC's SMC parameter block, in and out.
pub const SMC_PARAM_BLOCK_LEN: usize = 0xa8;

/// Offset of the SMC result byte in the parameter block.
pub const SMC_RESULT_OFFSET: usize = 0x28;

/// Offset of the SMC command byte in the parameter block.
pub const SMC_COMMAND_OFFSET: usize = 0x2a;

/// Offset of the command's key index (little-endian u32)
/// in the parameter block.
pub const SMC_INDEX_OFFSET: usize = 0x2c;

/// SMC command: get the key at an index
/// (`SMCGetKeyFromIndex`).
pub const SMC_CMD_GET_KEY_FROM_INDEX: u8 = 8;

/// SMC result: the named key does not exist
/// (`kSMCKeyNotFound`).
pub const SMC_KEY_NOT_FOUND: u8 = 0x84;

/// SMC result: the key index is out of range
/// (`kSMCKeyIndexRangeError`). Index walks stop on this.
pub const SMC_KEY_INDEX_RANGE_ERROR: u8 = 0xb8;

/// AppleSMCClient selector: open the client.
pub const SMC_SELECTOR_OPEN: u32 = 0;

/// AppleSMCClient selector: close the client.
pub const SMC_SELECTOR_CLOSE: u32 = 1;

/// AppleSMCClient selector: run an SMC command from the
/// parameter block.
pub const SMC_SELECTOR_COMMAND: u32 = 2;

/// One AppleSMCClient connection. The endpoint holds no
/// keys and keeps no per-client state beyond open/closed,
/// so commands answer the same in either state.
#[derive(Debug, Default)]
pub struct SmcClient {
    open: bool,
}

impl SmcClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `IOConnectCallMethod` dispatch for AppleSMCClient:
    /// selector 0 opens, 1 closes, 2 runs the SMC command
    /// in `input`. Selector 2 needs the full 0xa8-byte
    /// parameter block in and out; the reply is the full
    /// block with only the result byte rewritten. The
    /// endpoint has no keys, so GetKeyFromIndex answers
    /// out-of-range at every index (index walks terminate
    /// at once) and every keyed command answers not-found.
    pub fn call(
        &mut self,
        selector: u32,
        input: &[u8],
        output_capacity: usize,
    ) -> Result<Vec<u8>, i32> {
        match selector {
            SMC_SELECTOR_OPEN => {
                self.open = true;
                Ok(Vec::new())
            }
            SMC_SELECTOR_CLOSE => {
                self.open = false;
                Ok(Vec::new())
            }
            SMC_SELECTOR_COMMAND => {
                if input.len() < SMC_PARAM_BLOCK_LEN || output_capacity < SMC_PARAM_BLOCK_LEN {
                    return Err(KIO_RETURN_BAD_ARGUMENT);
                }
                let mut reply = input[..SMC_PARAM_BLOCK_LEN].to_vec();
                reply[SMC_RESULT_OFFSET] =
                    if reply[SMC_COMMAND_OFFSET] == SMC_CMD_GET_KEY_FROM_INDEX {
                        SMC_KEY_INDEX_RANGE_ERROR
                    } else {
                        SMC_KEY_NOT_FOUND
                    };
                Ok(reply)
            }
            _ => Err(KIO_RETURN_UNSUPPORTED),
        }
    }
}

/// IOSurface property alignment. Surfaces are handed to
/// the GPU/display path, which requires 64-byte aligned
/// plane offsets and row strides; the alignment masks
/// IOSurface reports for both properties are 63, so
/// `IOSurfaceAlignProperty` rounds to a 64-byte
/// boundary.
pub const IOSURFACE_ALIGN_MASK: usize = 63;

/// Alignment masks for (plane offset, bytes per row).
pub fn iosurface_property_alignment() -> (usize, usize) {
    (IOSURFACE_ALIGN_MASK, IOSURFACE_ALIGN_MASK)
}

/// `IOSurfaceAlignProperty`: round `value` up to the
/// boundary `mask` describes.
pub fn iosurface_align_property(value: usize, mask: usize) -> usize {
    (value + mask) & !mask
}

/// Aligned bytes-per-row for a plane `width` pixels wide
/// with `bytes_per_element` bytes per pixel: always a
/// multiple of 64.
pub fn iosurface_bytes_per_row(width: usize, bytes_per_element: usize) -> usize {
    let (_, row_mask) = iosurface_property_alignment();
    iosurface_align_property(width * bytes_per_element, row_mask)
}

/// Aligned plane offset: always a multiple of 64.
pub fn iosurface_plane_offset(offset: usize) -> usize {
    let (offset_mask, _) = iosurface_property_alignment();
    iosurface_align_property(offset, offset_mask)
}

/// One registered device: name, IOKit class, string properties,
/// and its place in the tree.
#[derive(Debug, Clone)]
pub struct IOService {
    pub name: String,
    pub class_name: String,
    pub properties: HashMap<String, String>,
    pub parent: Option<String>,
    pub children: Vec<String>,
}

impl IOService {
    pub fn new(name: &str, class_name: &str) -> Self {
        Self {
            name: name.to_string(),
            class_name: class_name.to_string(),
            properties: HashMap::new(),
            parent: None,
            children: Vec::new(),
        }
    }

    pub fn set_property(&mut self, key: &str, value: &str) {
        self.properties.insert(key.to_string(), value.to_string());
    }

    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(|s| s.as_str())
    }
}

/// The registry: services by name, in registration order.
#[derive(Debug, Default)]
pub struct IORegistry {
    services: HashMap<String, IOService>,
    order: Vec<String>,
}

impl IORegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a service. Registering the same name twice
    /// replaces the first entry but keeps its position.
    pub fn register(&mut self, service: IOService) {
        if !self.services.contains_key(&service.name) {
            self.order.push(service.name.clone());
        }
        self.services.insert(service.name.clone(), service);
    }

    /// Register a service as a child of an existing parent.
    /// Returns false when the parent is not registered.
    pub fn register_child(&mut self, parent: &str, mut service: IOService) -> bool {
        if !self.services.contains_key(parent) {
            return false;
        }
        service.parent = Some(parent.to_string());
        let name = service.name.clone();
        self.register(service);
        if let Some(p) = self.services.get_mut(parent) {
            if !p.children.contains(&name) {
                p.children.push(name);
            }
        }
        true
    }

    /// Look a service up by name.
    pub fn find_service(&self, name: &str) -> Option<&IOService> {
        self.services.get(name)
    }

    /// Mutable lookup by name.
    pub fn find_service_mut(&mut self, name: &str) -> Option<&mut IOService> {
        self.services.get_mut(name)
    }

    /// Every service whose IOKit class matches, in
    /// registration order.
    pub fn find_by_class(&self, class_name: &str) -> Vec<&IOService> {
        self.order
            .iter()
            .filter_map(|name| self.services.get(name))
            .filter(|s| s.class_name == class_name)
            .collect()
    }

    /// The children of a service, in registration order.
    pub fn children_of(&self, name: &str) -> Vec<&IOService> {
        let Some(service) = self.services.get(name) else {
            return Vec::new();
        };
        service
            .children
            .iter()
            .filter_map(|child| self.services.get(child))
            .collect()
    }

    /// Remove a service and detach it from its parent. Its
    /// children stay registered, orphaned.
    pub fn remove(&mut self, name: &str) -> Option<IOService> {
        let removed = self.services.remove(name)?;
        self.order.retain(|n| n != name);
        if let Some(parent) = removed.parent.as_deref() {
            if let Some(p) = self.services.get_mut(parent) {
                p.children.retain(|c| c != name);
            }
        }
        Some(removed)
    }

    /// How many services are registered.
    pub fn service_count(&self) -> usize {
        self.services.len()
    }

    /// Service names in registration order.
    pub fn service_names(&self) -> &[String] {
        &self.order
    }

    /// The published network stack service, when present.
    pub fn network_stack(&self) -> Option<&IOService> {
        self.find_by_class(IO_NETWORK_STACK_CLASS).into_iter().next()
    }

    /// Publish `IONetworkStack` under `IOResources`, the shape
    /// the kernel publishes at boot so InterfaceNamer can name
    /// interfaces at once. Skipped (returns false) when the
    /// registry already holds a network stack.
    pub fn publish_network_stack(&mut self) -> bool {
        if self.network_stack().is_some() {
            return false;
        }
        if self.find_service(IO_RESOURCES_CLASS).is_none() {
            self.register(IOService::new(IO_RESOURCES_CLASS, IO_RESOURCES_CLASS));
        }
        let mut stack = IOService::new(IO_NETWORK_STACK_CLASS, IO_NETWORK_STACK_CLASS);
        stack.set_property("IOUserClientClass", IO_NETWORK_STACK_USER_CLIENT);
        stack.set_property("IOProviderClass", IO_RESOURCES_CLASS);
        self.register_child(IO_RESOURCES_CLASS, stack)
    }

    /// The published SMC keys endpoint, when present.
    pub fn smc_endpoint(&self) -> Option<&IOService> {
        self.find_by_class(APPLE_SMC_KEYS_ENDPOINT_CLASS)
            .into_iter()
            .next()
    }

    /// Whether any registered service conforms to
    /// `AppleSMC` — in this registry's terms, carries the
    /// class name `AppleSMC` or `AppleSMCKeysEndpoint`.
    pub fn has_smc_service(&self) -> bool {
        !self.find_by_class(APPLE_SMC_CLASS).is_empty() || self.smc_endpoint().is_some()
    }

    /// Publish `AppleSMCKeysEndpoint` under `IOResources`,
    /// the shape the kernel publishes at boot so SMC
    /// clients find the service libSMC matches. Skipped
    /// (returns false) when a service conforming to
    /// `AppleSMC` is already registered.
    pub fn publish_smc_endpoint(&mut self) -> bool {
        if self.has_smc_service() {
            return false;
        }
        if self.find_service(IO_RESOURCES_CLASS).is_none() {
            self.register(IOService::new(IO_RESOURCES_CLASS, IO_RESOURCES_CLASS));
        }
        let mut endpoint =
            IOService::new(APPLE_SMC_KEYS_ENDPOINT_CLASS, APPLE_SMC_KEYS_ENDPOINT_CLASS);
        endpoint.set_property("IOClass", APPLE_SMC_KEYS_ENDPOINT_CLASS);
        endpoint.set_property("IOProviderClass", IO_RESOURCES_CLASS);
        endpoint.set_property("IOUserClientClass", APPLE_SMC_USER_CLIENT);
        self.register_child(IO_RESOURCES_CLASS, endpoint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with_devices() -> IORegistry {
        let mut reg = IORegistry::new();
        let mut root = IOService::new("Root", "IORegistryEntry");
        root.set_property("model", "iPhone15,3");
        reg.register(root);
        let mut pe = IOService::new("AppleARMPE", "IOPlatformExpertDevice");
        pe.set_property("platform-name", "t8112");
        reg.register_child("Root", pe);
        for i in 0..3 {
            let mut dev = IOService::new(&format!("display-{i}"), "IODisplay");
            dev.set_property("width", "1179");
            reg.register_child("AppleARMPE", dev);
        }
        reg
    }

    #[test]
    fn find_by_name_and_class() {
        let reg = registry_with_devices();
        assert_eq!(reg.service_count(), 5);
        let pe = reg.find_service("AppleARMPE").unwrap();
        assert_eq!(pe.class_name, "IOPlatformExpertDevice");
        assert_eq!(pe.property("platform-name"), Some("t8112"));
        assert_eq!(pe.parent.as_deref(), Some("Root"));
        assert!(reg.find_service("Missing").is_none());
        let displays = reg.find_by_class("IODisplay");
        assert_eq!(displays.len(), 3);
        assert_eq!(displays[0].name, "display-0");
        assert!(reg.find_by_class("IONetwork").is_empty());
    }

    #[test]
    fn children_attach_to_parents() {
        let reg = registry_with_devices();
        let children = reg.children_of("AppleARMPE");
        assert_eq!(children.len(), 3);
        assert_eq!(children[2].name, "display-2");
        let root_children = reg.children_of("Root");
        assert_eq!(root_children.len(), 1);
        assert_eq!(root_children[0].name, "AppleARMPE");
        assert!(reg.children_of("Missing").is_empty());
    }

    #[test]
    fn child_of_unknown_parent_is_rejected() {
        let mut reg = IORegistry::new();
        let dev = IOService::new("orphan", "IODisplay");
        assert!(!reg.register_child("Missing", dev));
        assert_eq!(reg.service_count(), 0);
    }

    #[test]
    fn remove_detaches_from_parent() {
        let mut reg = registry_with_devices();
        let removed = reg.remove("display-1").unwrap();
        assert_eq!(removed.name, "display-1");
        assert_eq!(reg.service_count(), 4);
        let pe = reg.find_service("AppleARMPE").unwrap();
        assert_eq!(pe.children, vec!["display-0", "display-2"]);
        assert!(reg.remove("display-1").is_none());
        // Re-registering a removed name appends it at the end.
        reg.register(IOService::new("display-1", "IODisplay"));
        assert_eq!(reg.service_count(), 5);
        assert_eq!(reg.service_names()[4], "display-1");
    }

    #[test]
    fn probe_network_stack_publishes_once_under_ioresources() {
        // Probe gate (verify/network-stack): IONetworkStack is
        // in the registry with provider IOResources and user
        // client IONetworkStackUserClient, and a second publish
        // is skipped.
        let mut reg = IORegistry::new();
        assert!(reg.network_stack().is_none());
        assert!(reg.publish_network_stack());
        let stack = reg.network_stack().unwrap();
        assert_eq!(stack.class_name, "IONetworkStack");
        assert_eq!(stack.parent.as_deref(), Some("IOResources"));
        assert_eq!(
            stack.property("IOUserClientClass"),
            Some("IONetworkStackUserClient")
        );
        assert_eq!(stack.property("IOProviderClass"), Some("IOResources"));
        assert_eq!(reg.children_of("IOResources").len(), 1);
        let count = reg.service_count();
        assert!(!reg.publish_network_stack());
        assert_eq!(reg.service_count(), count);
        assert_eq!(reg.find_by_class("IONetworkStack").len(), 1);
    }

    fn smc_block(command: u8, index: u32) -> Vec<u8> {
        let mut block = vec![0xa5u8; SMC_PARAM_BLOCK_LEN];
        block[SMC_COMMAND_OFFSET] = command;
        block[SMC_INDEX_OFFSET..SMC_INDEX_OFFSET + 4].copy_from_slice(&index.to_le_bytes());
        block
    }

    #[test]
    fn probe_smc_endpoint_publishes_once_under_ioresources() {
        // Probe gate (verify/smc-endpoint): the endpoint is
        // in the registry under IOResources with IOClass,
        // IOProviderClass, and IOUserClientClass set, and a
        // second publish is skipped.
        let mut reg = IORegistry::new();
        assert!(reg.smc_endpoint().is_none());
        assert!(reg.publish_smc_endpoint());
        let endpoint = reg.smc_endpoint().unwrap();
        assert_eq!(endpoint.class_name, "AppleSMCKeysEndpoint");
        assert_eq!(endpoint.parent.as_deref(), Some("IOResources"));
        assert_eq!(endpoint.property("IOClass"), Some("AppleSMCKeysEndpoint"));
        assert_eq!(endpoint.property("IOProviderClass"), Some("IOResources"));
        assert_eq!(
            endpoint.property("IOUserClientClass"),
            Some("AppleSMCClient")
        );
        assert_eq!(reg.children_of("IOResources").len(), 1);
        let count = reg.service_count();
        assert!(!reg.publish_smc_endpoint());
        assert_eq!(reg.service_count(), count);
        assert_eq!(reg.find_by_class("AppleSMCKeysEndpoint").len(), 1);
    }

    #[test]
    fn probe_smc_endpoint_skipped_when_apple_smc_exists() {
        // Probe gate (verify/smc-endpoint): publishing is
        // skipped when a service conforming to AppleSMC is
        // already registered.
        let mut reg = IORegistry::new();
        reg.register(IOService::new("smc", "AppleSMC"));
        assert!(!reg.publish_smc_endpoint());
        assert!(reg.smc_endpoint().is_none());
        assert_eq!(reg.service_count(), 1);
    }

    #[test]
    fn probe_smc_index_walk_terminates_at_first_index() {
        // Probe gate (verify/smc-endpoint): a
        // GetKeyFromIndex walk from index 0 stops at the
        // first index with kSMCKeyIndexRangeError (0xb8),
        // so PerfPowerServices-style walks terminate.
        let mut client = SmcClient::new();
        client.call(SMC_SELECTOR_OPEN, &[], 0).unwrap();
        assert!(client.is_open());
        let mut walked = 0u32;
        loop {
            let reply = client
                .call(
                    SMC_SELECTOR_COMMAND,
                    &smc_block(SMC_CMD_GET_KEY_FROM_INDEX, walked),
                    SMC_PARAM_BLOCK_LEN,
                )
                .unwrap();
            walked += 1;
            if reply[SMC_RESULT_OFFSET] == SMC_KEY_INDEX_RANGE_ERROR {
                break;
            }
            assert!(walked < 1000, "index walk did not terminate");
        }
        assert_eq!(walked, 1);
    }

    #[test]
    fn probe_smc_keyed_command_answers_not_found() {
        // Probe gate (verify/smc-endpoint): a keyed command
        // (read key bytes, command 5) names a key the
        // endpoint does not have and answers
        // kSMCKeyNotFound (0x84).
        let mut client = SmcClient::new();
        let reply = client
            .call(SMC_SELECTOR_COMMAND, &smc_block(5, 0), SMC_PARAM_BLOCK_LEN)
            .unwrap();
        assert_eq!(reply[SMC_RESULT_OFFSET], SMC_KEY_NOT_FOUND);
    }

    #[test]
    fn probe_smc_selector_and_block_refusals() {
        // Probe gate (verify/smc-endpoint): selector above
        // 2 is kIOReturnUnsupported; a block shorter than
        // 0xa8 in or out is kIOReturnBadArgument.
        let mut client = SmcClient::new();
        assert_eq!(
            client.call(3, &smc_block(8, 0), SMC_PARAM_BLOCK_LEN),
            Err(KIO_RETURN_UNSUPPORTED)
        );
        let short = vec![0u8; SMC_PARAM_BLOCK_LEN - 1];
        assert_eq!(
            client.call(SMC_SELECTOR_COMMAND, &short, SMC_PARAM_BLOCK_LEN),
            Err(KIO_RETURN_BAD_ARGUMENT)
        );
        assert_eq!(
            client.call(
                SMC_SELECTOR_COMMAND,
                &smc_block(8, 0),
                SMC_PARAM_BLOCK_LEN - 1
            ),
            Err(KIO_RETURN_BAD_ARGUMENT)
        );
    }

    #[test]
    fn probe_smc_reply_is_full_block_preserved() {
        // Probe gate (verify/smc-endpoint): the reply is
        // the full 0xa8-byte block with every byte but the
        // result preserved.
        let mut client = SmcClient::new();
        let input = smc_block(SMC_CMD_GET_KEY_FROM_INDEX, 7);
        let reply = client
            .call(SMC_SELECTOR_COMMAND, &input, SMC_PARAM_BLOCK_LEN)
            .unwrap();
        assert_eq!(reply.len(), SMC_PARAM_BLOCK_LEN);
        assert_eq!(reply[SMC_RESULT_OFFSET], SMC_KEY_INDEX_RANGE_ERROR);
        for (i, (got, want)) in reply.iter().zip(input.iter()).enumerate() {
            if i != SMC_RESULT_OFFSET {
                assert_eq!(got, want, "byte {i} changed");
            }
        }
        client.call(SMC_SELECTOR_CLOSE, &[], 0).unwrap();
        assert!(!client.is_open());
    }

    #[test]
    fn probe_iosurface_stride_alignment_is_64() {
        // Probe gate (verify/mach-notify): IOSurface
        // answers 64-byte masks for plane offset and
        // bytes-per-row, so aligned strides and offsets
        // are multiples of 64.
        assert_eq!(iosurface_property_alignment(), (63, 63));
        for width in [1usize, 3, 17, 100, 333, 1920] {
            for bpe in [1usize, 2, 4, 8] {
                assert_eq!(iosurface_bytes_per_row(width, bpe) % 64, 0);
                assert!(iosurface_bytes_per_row(width, bpe) >= width * bpe);
            }
        }
        assert_eq!(iosurface_plane_offset(1), 64);
        assert_eq!(iosurface_plane_offset(4096), 4096);
        assert_eq!(iosurface_align_property(65, 63), 128);
    }
}
