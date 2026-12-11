//! Mach VM calls: `mach_vm_allocate`, `mach_vm_protect`,
//! `mach_vm_deallocate`, `mach_vm_map`.
//!
//! Milestone 43. These are the Mach-port forms of the `vm_*`
//! calls in `lib.rs`: same regions, same caller-controlled
//! backing, but addressed through a task port the way a Mach
//! client calls them. The task port here is only a handle: the
//! runtime has one task, and a port that was never allocated is
//! a typed error. `mach_vm_map` allocates at any address the
//! way `vm_allocate` does; a caller asking for a specific
//! address gets `NotImplemented`, because the underlying
//! `mmap` ignores its address hint and silently mapping
//! somewhere else would be worse than refusing.

use super::{DarwinError, DarwinLayer, MachPort};

impl DarwinLayer {
    /// `mach_vm_allocate`: allocate a zeroed anonymous region
    /// for the task named by `task`. Unknown task port is an
    /// error.
    pub fn mach_vm_allocate(
        &mut self,
        task: MachPort,
        size: usize,
    ) -> Result<u64, DarwinError> {
        self.check_task_port(task)?;
        self.vm_allocate(size)
    }

    /// `mach_vm_protect`: change protections on a whole live
    /// mapping owned by the task.
    pub fn mach_vm_protect(
        &mut self,
        task: MachPort,
        addr: u64,
        size: usize,
        prot: u32,
    ) -> Result<(), DarwinError> {
        self.check_task_port(task)?;
        self.vm_protect(addr, size, prot)
    }

    /// `mach_vm_deallocate`: release a whole live mapping owned
    /// by the task.
    pub fn mach_vm_deallocate(
        &mut self,
        task: MachPort,
        addr: u64,
        size: usize,
    ) -> Result<(), DarwinError> {
        self.check_task_port(task)?;
        self.vm_deallocate(addr, size)
    }

    /// `mach_vm_map`: map a new region. `address` of `None`
    /// allocates anywhere, like `mach_vm_allocate`; `Some`
    /// asks for a specific address and is refused, because the
    /// backing `mmap` cannot place a mapping at a chosen
    /// address.
    pub fn mach_vm_map(
        &mut self,
        task: MachPort,
        address: Option<u64>,
        size: usize,
        prot: u32,
    ) -> Result<u64, DarwinError> {
        self.check_task_port(task)?;
        match address {
            Some(_) => Err(DarwinError::NotImplemented(
                "mach_vm_map at a fixed address",
            )),
            None => {
                let addr = self.vm_allocate(size)?;
                if prot != super::VM_PROT_READ | super::VM_PROT_WRITE {
                    self.vm_protect(addr, size, prot)?;
                }
                Ok(addr)
            }
        }
    }

    /// The runtime's own task port. Mach calls that name a
    /// task use this port; any other port is not a task here.
    pub fn self_task_port(&self) -> MachPort {
        MachPort(0)
    }

    fn check_task_port(&self, task: MachPort) -> Result<(), DarwinError> {
        if task == self.self_task_port() {
            Ok(())
        } else {
            Err(DarwinError::InvalidArgument {
                call: "mach_vm unknown task port",
                value: task.0 as u64,
            })
        }
    }

    // ------------------------------------------------------------ IOKit

    /// Register an IOKit service in the device registry.
    pub fn io_register_service(&mut self, service: super::iokit::IOService) {
        self.io_registry.register(service);
    }

    /// Register a service as a child of an existing parent.
    /// Returns false when the parent is not registered.
    pub fn io_register_child(&mut self, parent: &str, service: super::iokit::IOService) -> bool {
        self.io_registry.register_child(parent, service)
    }

    /// Look an IOKit service up by name.
    pub fn io_find_service(&self, name: &str) -> Option<&super::iokit::IOService> {
        self.io_registry.find_service(name)
    }

    /// Every registered service of one IOKit class.
    pub fn io_services_by_class(&self, class_name: &str) -> Vec<&super::iokit::IOService> {
        self.io_registry.find_by_class(class_name)
    }

    /// The children of a registered service.
    pub fn io_children_of(&self, name: &str) -> Vec<&super::iokit::IOService> {
        self.io_registry.children_of(name)
    }

    /// How many services the registry holds.
    pub fn io_service_count(&self) -> usize {
        self.io_registry.service_count()
    }

    /// Publish `IONetworkStack` in the registry. Returns
    /// false when a network stack is already published.
    pub fn io_publish_network_stack(&mut self) -> bool {
        self.io_registry.publish_network_stack()
    }

    /// The published `IONetworkStack` service, when present.
    pub fn io_network_stack(&self) -> Option<&super::iokit::IOService> {
        self.io_registry.network_stack()
    }

    /// Publish `AppleSMCKeysEndpoint` in the registry.
    /// Returns false when an SMC service is already
    /// published.
    pub fn io_publish_smc_endpoint(&mut self) -> bool {
        self.io_registry.publish_smc_endpoint()
    }

    /// The published SMC keys endpoint, when present.
    pub fn io_smc_endpoint(&self) -> Option<&super::iokit::IOService> {
        self.io_registry.smc_endpoint()
    }

    /// One AppleSMCClient call against the published
    /// endpoint. Without an endpoint in the registry the
    /// call answers `kIOReturnNotFound`, the shape a guest
    /// sees when its AppleSMC match found nothing.
    pub fn io_smc_client_call(
        &mut self,
        selector: u32,
        input: &[u8],
        output_capacity: usize,
    ) -> Result<Vec<u8>, i32> {
        if self.io_registry.smc_endpoint().is_none() {
            return Err(super::iokit::KIO_RETURN_NOT_FOUND);
        }
        self.smc_client.call(selector, input, output_capacity)
    }

    // -------------------------------------------------- SystemConfiguration

    /// `SCDynamicStoreCopyValue`: the value for `key`, or
    /// `None` when the store holds no such key. Answers from
    /// the store as published at boot; never waits.
    pub fn sc_dynamic_store_copy_value(&self, key: &str) -> Option<&str> {
        self.dynamic_store.get(key)
    }

    /// Settle naming and publish the InterfaceNamer key:
    /// with `IONetworkStack` in the registry, InterfaceNamer
    /// publishes at once instead of waiting for the stack.
    fn sc_settle_interface_namer(&mut self) {
        self.io_registry.publish_network_stack();
        if self.configd.interface_namer_state().is_none() {
            self.configd.name_interfaces();
        }
        self.configd.publish_interface_namer(&mut self.dynamic_store);
    }

    /// `SCNetworkInterfaceCopyAll`: every interface this
    /// runtime provides. The InterfaceNamer key is terminal
    /// from boot, so the call returns promptly: no waiting,
    /// sleeping, or polling for a stack timeout.
    pub fn sc_network_interface_copy_all(
        &mut self,
    ) -> Vec<super::configd::NetworkInterface> {
        self.sc_settle_interface_namer();
        self.configd.sc_network_interface_copy_all()
    }

    /// `SCNetworkInterfaceCopyAllWithPreferences`: the same
    /// prompt, non-blocking list.
    pub fn sc_network_interface_copy_all_with_preferences(
        &mut self,
    ) -> Vec<super::configd::NetworkInterface> {
        self.sc_settle_interface_namer();
        self.configd
            .sc_network_interface_copy_all_with_preferences()
    }

    /// configd's interface configuration.
    pub fn configd(&self) -> &super::configd::Configd {
        &self.configd
    }

    /// `SCDynamicStoreSetNotificationKeys` shape: register a
    /// watcher on a key or `prefix*` pattern. The watcher
    /// drains the keys that changed since its last drain
    /// through [`DarwinLayer::sc_dynamic_store_drain_changes`].
    pub fn sc_dynamic_store_watch(&mut self, pattern: &str) -> u64 {
        self.dynamic_store.watch(pattern)
    }

    /// `SCDynamicStoreCopyNotifiedKeys` shape: the keys this
    /// watcher has been notified about since its last drain.
    pub fn sc_dynamic_store_drain_changes(&mut self, watcher: u64) -> Vec<String> {
        self.dynamic_store.drain_changes(watcher)
    }

    /// Whether guest network access is on.
    pub fn network_access(&self) -> bool {
        self.configd.network_access()
    }

    /// Toggle guest network access. The running guest sees
    /// it at once: AirPort power/link events in the change
    /// log, store keys republished for watchers, and
    /// reachability and the lookup/connect gate following
    /// the new state. Returns false when already in that
    /// state.
    pub fn set_network_access(&mut self, on: bool) -> bool {
        self.configd.set_network_access(on, &mut self.dynamic_store)
    }

    /// The joined Wi-Fi state for en0.
    pub fn wifi_state(&self) -> super::configd::WifiState {
        self.configd.wifi_state()
    }

    /// `SCNetworkReachabilityGetFlags` for a target created
    /// with `SCNetworkReachabilityCreateWithName` or
    /// `SCNetworkReachabilityCreateWithAddress`.
    pub fn sc_network_reachability_get_flags(
        &self,
        target: &super::configd::ReachabilityTarget,
    ) -> u32 {
        self.configd.reachability_flags(target)
    }

    /// `SCNetworkCheckReachabilityByName`.
    pub fn sc_network_check_reachability_by_name(&self, name: &str) -> bool {
        self.configd.check_reachability_by_name(name)
    }

    /// `SCNetworkCheckReachabilityByAddress`.
    pub fn sc_network_check_reachability_by_address(&self, address: &str) -> bool {
        self.configd.check_reachability_by_address(address)
    }

    /// Gate a guest name lookup on the access state: past
    /// loopback it fails and is counted while access is off.
    pub fn gate_network_lookup(
        &mut self,
        name: &str,
    ) -> Result<(), super::configd::BlockedAttempt> {
        self.configd.gate_lookup(name)
    }

    /// Gate a guest connection on the access state, same
    /// rule as [`DarwinLayer::gate_network_lookup`].
    pub fn gate_network_connect(
        &mut self,
        target: &str,
    ) -> Result<(), super::configd::BlockedAttempt> {
        self.configd.gate_connect(target)
    }

    /// Guest attempts the access gate has refused.
    pub fn blocked_network_attempts(&self) -> &[super::configd::BlockedAttempt] {
        self.configd.blocked_attempts()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iokit::IOService;
    use crate::{VM_PROT_EXECUTE, VM_PROT_READ, VM_PROT_WRITE};

    #[test]
    fn mach_vm_allocate_protect_deallocate_round_trip() {
        let mut layer = DarwinLayer::new();
        let task = layer.self_task_port();
        let addr = layer.mach_vm_allocate(task, 4096).unwrap();
        assert_ne!(addr, 0);
        layer.mach_vm_protect(task, addr, 4096, VM_PROT_READ).unwrap();
        layer
            .mach_vm_protect(task, addr, 4096, VM_PROT_READ | VM_PROT_WRITE)
            .unwrap();
        layer.mach_vm_deallocate(task, addr, 4096).unwrap();
        // Deallocating twice is an error.
        assert!(layer.mach_vm_deallocate(task, addr, 4096).is_err());
    }

    #[test]
    fn mach_vm_map_allocates_anywhere_and_refuses_fixed() {
        let mut layer = DarwinLayer::new();
        let task = layer.self_task_port();
        let addr = layer
            .mach_vm_map(task, None, 8192, VM_PROT_READ | VM_PROT_WRITE)
            .unwrap();
        assert_ne!(addr, 0);
        layer.mach_vm_deallocate(task, addr, 8192).unwrap();
        assert!(matches!(
            layer.mach_vm_map(task, Some(0x1000_0000), 4096, VM_PROT_READ),
            Err(DarwinError::NotImplemented(_))
        ));
        // A read-only map is honored through protect.
        let addr = layer
            .mach_vm_map(task, None, 4096, VM_PROT_READ)
            .unwrap();
        assert!(layer.mprotect(addr, 4096, VM_PROT_READ).is_ok());
        layer.mach_vm_deallocate(task, addr, 4096).unwrap();
        let _ = VM_PROT_EXECUTE;
    }

    #[test]
    fn unknown_task_port_is_rejected() {
        let mut layer = DarwinLayer::new();
        let bad = MachPort(99);
        assert!(layer.mach_vm_allocate(bad, 4096).is_err());
        assert!(layer.mach_vm_protect(bad, 0, 4096, VM_PROT_READ).is_err());
        assert!(layer.mach_vm_deallocate(bad, 0, 4096).is_err());
        assert!(layer.mach_vm_map(bad, None, 4096, VM_PROT_READ).is_err());
    }

    #[test]
    fn iokit_registry_through_the_layer() {
        let mut layer = DarwinLayer::new();
        layer.io_register_service(IOService::new("Root", "IORegistryEntry"));
        layer.io_register_child("Root", IOService::new("AppleARMPE", "IOPlatformExpertDevice"));
        for i in 0..3 {
            layer.io_register_child(
                "AppleARMPE",
                IOService::new(&format!("usb-{i}"), "IOUSBDevice"),
            );
        }
        // Boot published IOResources + IONetworkStack +
        // AppleSMCKeysEndpoint before the five services
        // registered above.
        assert_eq!(layer.io_service_count(), 8);
        let pe = layer.io_find_service("AppleARMPE").unwrap();
        assert_eq!(pe.class_name, "IOPlatformExpertDevice");
        assert_eq!(layer.io_services_by_class("IOUSBDevice").len(), 3);
        assert_eq!(layer.io_children_of("AppleARMPE").len(), 3);
        assert!(layer.io_find_service("Missing").is_none());
    }

    #[test]
    fn probe_smc_endpoint_boot_and_index_walk() {
        // Probe gate (verify/smc-endpoint): the endpoint is
        // published at boot beside the network stack, a
        // second publish is skipped, and a GetKeyFromIndex
        // walk through the layer terminates at index 0.
        use crate::iokit::{
            SMC_CMD_GET_KEY_FROM_INDEX, SMC_COMMAND_OFFSET, SMC_INDEX_OFFSET,
            SMC_KEY_INDEX_RANGE_ERROR, SMC_PARAM_BLOCK_LEN, SMC_RESULT_OFFSET,
            SMC_SELECTOR_COMMAND,
        };
        let mut layer = DarwinLayer::new();
        let endpoint = layer.io_smc_endpoint().unwrap();
        assert_eq!(endpoint.class_name, "AppleSMCKeysEndpoint");
        assert_eq!(endpoint.parent.as_deref(), Some("IOResources"));
        assert_eq!(
            endpoint.property("IOUserClientClass"),
            Some("AppleSMCClient")
        );
        assert!(!layer.io_publish_smc_endpoint());
        assert_eq!(layer.io_services_by_class("AppleSMCKeysEndpoint").len(), 1);

        let mut block = vec![0u8; SMC_PARAM_BLOCK_LEN];
        block[SMC_COMMAND_OFFSET] = SMC_CMD_GET_KEY_FROM_INDEX;
        block[SMC_INDEX_OFFSET..SMC_INDEX_OFFSET + 4].copy_from_slice(&0u32.to_le_bytes());
        let reply = layer
            .io_smc_client_call(SMC_SELECTOR_COMMAND, &block, SMC_PARAM_BLOCK_LEN)
            .unwrap();
        assert_eq!(reply.len(), SMC_PARAM_BLOCK_LEN);
        assert_eq!(reply[SMC_RESULT_OFFSET], SMC_KEY_INDEX_RANGE_ERROR);
    }

    #[test]
    fn probe_network_stack_unblocks_sc_network_interface_copy_all() {
        // Probe gate (verify/network-stack): (a) IONetworkStack
        // is published at boot, (b) the InterfaceNamer key
        // answers a terminal state at once, (c) CopyAll returns
        // promptly with the interfaces we provide.
        use crate::configd::INTERFACE_NAMER_KEY;
        let mut layer = DarwinLayer::new();

        // (a) Registry entry exists, publish is idempotent.
        let stack = layer.io_network_stack().unwrap();
        assert_eq!(stack.class_name, "IONetworkStack");
        assert_eq!(stack.parent.as_deref(), Some("IOResources"));
        assert_eq!(
            stack.property("IOUserClientClass"),
            Some("IONetworkStackUserClient")
        );
        assert_eq!(layer.io_services_by_class("IONetworkStack").len(), 1);
        assert!(!layer.io_publish_network_stack());
        assert_eq!(layer.io_services_by_class("IONetworkStack").len(), 1);

        // (b) InterfaceNamer key holds a terminal state with
        // no waiting: the value is there on the first read.
        assert_eq!(
            layer.sc_dynamic_store_copy_value(INTERFACE_NAMER_KEY),
            Some("*COMPLETE*")
        );

        // (c) CopyAll is bounded and non-blocking: it returns
        // lo0 + en0 well inside any stack timeout (300 s in
        // the failure shape this fixes).
        let started = std::time::Instant::now();
        let all = layer.sc_network_interface_copy_all();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let names: Vec<&str> = all.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["lo0", "en0"]);
        assert!(all.iter().all(|i| i.up));
        assert_eq!(layer.sc_network_interface_copy_all_with_preferences(), all);
        // The key stays terminal after the copy.
        assert_eq!(
            layer.sc_dynamic_store_copy_value(INTERFACE_NAMER_KEY),
            Some("*COMPLETE*")
        );
    }

    #[test]
    fn probe_network_state_joined_wifi_toggle_and_gate() {
        // Probe gate (verify/network-state): joined Wi-Fi
        // state readable at boot, a watcher notified on
        // toggle, reachability flipping with access, the
        // off-state gate failing and counting past loopback
        // while loopback still works, idle boot counting
        // nothing.
        use crate::configd::{
            reachability_flags, BlockedAttempt, ReachabilityTarget, EN0_AIRPORT_KEY, EN0_IPV4_KEY,
            GLOBAL_IPV4_KEY, JOINED_SSID,
        };
        let mut layer = DarwinLayer::new();

        // Joined at boot, nothing blocked yet.
        assert!(layer.network_access());
        assert_eq!(layer.wifi_state().ssid.as_deref(), Some(JOINED_SSID));
        assert!(layer.blocked_network_attempts().is_empty());
        assert!(layer
            .sc_dynamic_store_copy_value(EN0_IPV4_KEY)
            .unwrap()
            .contains("Addresses=192.168.1.2"));
        assert!(layer
            .sc_dynamic_store_copy_value(GLOBAL_IPV4_KEY)
            .unwrap()
            .contains("PrimaryInterface=en0"));
        assert!(layer
            .sc_dynamic_store_copy_value(EN0_AIRPORT_KEY)
            .unwrap()
            .contains(&format!("SSID_STR={JOINED_SSID}")));

        let internet = ReachabilityTarget::Name("example.com".to_string());
        assert!(
            layer.sc_network_reachability_get_flags(&internet) & reachability_flags::REACHABLE != 0
        );
        assert!(layer.sc_network_check_reachability_by_name("example.com"));

        // Toggle off: the watcher drains the changed keys,
        // reachability drops, and the gate refuses and counts.
        let watcher = layer.sc_dynamic_store_watch("State:/Network/*");
        assert!(layer.set_network_access(false));
        let notified = layer.sc_dynamic_store_drain_changes(watcher);
        assert!(notified.iter().any(|k| k == EN0_IPV4_KEY));
        assert!(notified.iter().any(|k| k == EN0_AIRPORT_KEY));
        assert_eq!(layer.sc_dynamic_store_copy_value(EN0_IPV4_KEY), None);
        assert_eq!(layer.sc_network_reachability_get_flags(&internet), 0);
        assert!(!layer.sc_network_check_reachability_by_address("93.184.216.34"));
        assert_eq!(
            layer.gate_network_lookup("example.com"),
            Err(BlockedAttempt::Lookup("example.com".to_string()))
        );
        assert_eq!(
            layer.gate_network_connect("93.184.216.34"),
            Err(BlockedAttempt::Connect("93.184.216.34".to_string()))
        );
        assert_eq!(layer.blocked_network_attempts().len(), 2);
        // Loopback still works while off.
        assert!(layer.gate_network_connect("127.0.0.1").is_ok());
        assert!(layer.sc_network_check_reachability_by_name("localhost"));
        assert_eq!(layer.blocked_network_attempts().len(), 2);

        // Toggle back on: joined again, gate passes.
        assert!(layer.set_network_access(true));
        assert!(layer.sc_dynamic_store_copy_value(EN0_IPV4_KEY).is_some());
        assert!(layer.gate_network_lookup("example.com").is_ok());
        assert_eq!(layer.blocked_network_attempts().len(), 2);
    }
}
