//! Probe gate for XNU ABI semantics (verify/abi-xnu-semantics).
//!
//! Discipline borrowed from the round 19 oracle
//! (`docs/reference/idroid.md`): each case records what
//! the kernel answered, one observation per case, and
//! the record is compared against the expected XNU
//! answers. Intended differences live in `DEVIATIONS`
//! with reasons, and the list is checked both ways: a
//! case whose observation differs from the expected
//! answer without a deviation entry fails, a deviation
//! entry for a case that now matches fails, and a
//! deviation naming a case that does not exist fails.

use crate::mach_ports::{
    MachPortError, MachPortRegistry, MachRight, MACH_NOTIFY_DEAD_NAME, MACH_NOTIFY_PORT_DELETED,
    MACH_NOTIFY_SEND_POSSIBLE, MACH_PORT_DEAD, MACH_PORT_NULL,
};
use crate::{
    DarwinCompat, DarwinError, DarwinLayer, MachMsgHeader, MachPort, MACH_SEND_INTERRUPTED,
    SYS_MMAP,
};

/// The XNU answers (macOS 27.2.1, arm64, via the round
/// 19 oracle), one per case.
const EXPECTED: &[(&str, &str)] = &[
    // Port sets: membership, not a count.
    ("pset_insert_twice", "kern 11"),
    ("pset_insert_into_non_set", "kern 17"),
    ("pset_insert_into_other_set", "kern 11"),
    ("pset_extract_non_member", "kern 12"),
    (
        "pset_move_to_non_set_keeps_membership",
        "kern 17 member=true",
    ),
    ("pset_membership_query", "member=true members=1"),
    // Dead names.
    ("deadname_request_on_dead_name", "kern 4"),
    ("deadname_request_on_mach_port_dead", "kern 4"),
    ("send_possible_on_dead_name", "delivered=1 kind=66"),
    ("deadname_take_back_from_dead_name", "ok previous=0"),
    ("deadname_notify_port_died_first", "delivered=1 kind=72"),
    ("port_deleted_to_dead_notify_dropped", "delivered=0"),
    // Semaphores.
    ("sem_create_negative", "kern 4"),
    ("sem_create_unknown_policy", "kern 4"),
    ("sem_signal_no_name", "kern 15"),
    ("sem_signal_dead_name", "kern 15"),
    ("sem_signal_receive_alone", "kern 17"),
    ("sem_signal_port_set", "kern 17"),
    ("sem_signal_send_to_other", "kern 20"),
    ("sem_wait_classification_matches", "kern 17"),
    ("sem_create_signal_wait", "ok value=0"),
    // mincore.
    ("mincore_unmapped_page", "ok [128]"),
    ("mincore_mixed_range", "ok [1, 128]"),
    ("mincore_zero_length", "ok"),
    ("mincore_wrap_by_length", "errno 22"),
    ("mincore_wrap_by_rounding", "errno 22"),
    ("mincore_vec_absent", "errno 14"),
    ("mincore_guest_memory_mixed", "ok [1, 128]"),
    // mach_msg send answers.
    ("send_without_send_right", "0x1000000a"),
    ("send_to_null", "0x10000009"),
    ("send_interrupted_constant", "0x10000007"),
    ("send_once_consumed", "ok refs=0 second=0x1000000a"),
    // getattrlist volume attributes pack in XNU's
    // order, not bit order.
    ("getattrlist_volattr_order", "xnu-order"),
];

/// Intended differences from the XNU answers, with
/// reasons. Checked both ways (see the module docs).
const DEVIATIONS: &[(&str, &str)] = &[(
    "getattrlist_volattr_order",
    "no volume-attribute surface exists: getattrlistat packs name/size/mode only, no ATTR_VOL_* handling to order",
)];

fn kern(e: &MachPortError) -> String {
    format!("kern {}", e.kern_return())
}

fn kern_of(r: &Result<impl Sized, DarwinError>) -> String {
    match r {
        Ok(_) => "ok".to_string(),
        Err(DarwinError::KernReturn { kern_return: code, .. }) => format!("kern {code}"),
        Err(e) => format!("other {e}"),
    }
}

fn errno_of(r: &Result<(), DarwinError>) -> String {
    match r {
        Ok(()) => "ok".to_string(),
        Err(DarwinError::SystemCall { errno, .. }) => format!("errno {errno}"),
        Err(e) => format!("other {e}"),
    }
}

fn run_cases() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut rec = |case: &str, observed: String| {
        out.push((case.to_string(), observed));
    };

    // ---- port sets (registry) ----
    {
        let mut reg = MachPortRegistry::new();
        let a = reg.allocate();
        let set = reg.make_set();
        reg.insert_member(a, set).unwrap();
        let e = reg.insert_member(a, set).unwrap_err();
        rec("pset_insert_twice", kern(&e));
        let e = reg.insert_member(a, a).unwrap_err();
        rec("pset_insert_into_non_set", kern(&e));
        let set2 = reg.make_set();
        let e = reg.insert_member(a, set2).unwrap_err();
        rec("pset_insert_into_other_set", kern(&e));
        let b = reg.allocate();
        let e = reg.extract_member(b, set).unwrap_err();
        rec("pset_extract_non_member", kern(&e));
        let e = reg.move_member(a, b).unwrap_err();
        rec(
            "pset_move_to_non_set_keeps_membership",
            format!("{} member={}", kern(&e), reg.is_member(a, set)),
        );
        rec(
            "pset_membership_query",
            format!(
                "member={} members={}",
                reg.is_member(a, set),
                reg.set_members(set).unwrap().len()
            ),
        );
    }

    // ---- dead names (registry) ----
    {
        let mut reg = MachPortRegistry::new();
        let dead = reg.allocate_dead_name();
        let notify = reg.allocate();
        let e = reg
            .request_notification_sync(dead, MACH_NOTIFY_DEAD_NAME, 0, notify)
            .unwrap_err();
        rec("deadname_request_on_dead_name", kern(&e));
        let e = reg
            .request_notification_sync(MACH_PORT_DEAD, MACH_NOTIFY_DEAD_NAME, 0, notify)
            .unwrap_err();
        rec("deadname_request_on_mach_port_dead", kern(&e));
        reg.request_notification_sync(dead, MACH_NOTIFY_SEND_POSSIBLE, 0, notify)
            .unwrap();
        rec(
            "send_possible_on_dead_name",
            format!(
                "delivered={} kind={}",
                reg.delivered().len(),
                reg.delivered()[0].msgid
            ),
        );
        let prev = reg
            .request_notification_sync(dead, MACH_NOTIFY_DEAD_NAME, 0, MACH_PORT_NULL)
            .unwrap();
        rec(
            "deadname_take_back_from_dead_name",
            format!("ok previous={prev}"),
        );
    }
    {
        // The notify port is already a dead name when
        // the watched port dies.
        let mut reg = MachPortRegistry::new();
        let port = reg.allocate();
        let dead_notify = reg.allocate_dead_name();
        reg.request_notification_sync(port, MACH_NOTIFY_DEAD_NAME, 0, dead_notify)
            .unwrap();
        reg.deallocate(port).unwrap();
        rec(
            "deadname_notify_port_died_first",
            format!(
                "delivered={} kind={}",
                reg.delivered().len(),
                reg.delivered()[0].msgid
            ),
        );
        let port2 = reg.allocate();
        reg.request_notification_sync(port2, MACH_NOTIFY_PORT_DELETED, 0, dead_notify)
            .unwrap();
        reg.deallocate(port2).unwrap();
        rec(
            "port_deleted_to_dead_notify_dropped",
            format!("delivered={}", reg.delivered().len() - 1),
        );
    }

    // ---- semaphores (layer) ----
    {
        let mut layer = DarwinLayer::new();
        rec(
            "sem_create_negative",
            kern_of(&layer.semaphore_create(-1, 0)),
        );
        rec(
            "sem_create_unknown_policy",
            kern_of(&layer.semaphore_create(0, 99)),
        );
        rec(
            "sem_signal_no_name",
            kern_of(&layer.semaphore_signal(MachPort(9999))),
        );
        rec(
            "sem_signal_dead_name",
            kern_of(&layer.semaphore_signal(MachPort(MACH_PORT_DEAD))),
        );
        let recv_only = layer.mach_port_allocate().unwrap();
        rec(
            "sem_signal_receive_alone",
            kern_of(&layer.semaphore_signal(recv_only)),
        );
        let set = layer.make_port_set().unwrap();
        rec("sem_signal_port_set", kern_of(&layer.semaphore_signal(set)));
        let send_other = layer.mach_port_allocate().unwrap();
        layer
            .mach_port_insert_right(send_other, MachRight::Send)
            .unwrap();
        rec(
            "sem_signal_send_to_other",
            kern_of(&layer.semaphore_signal(send_other)),
        );
        rec(
            "sem_wait_classification_matches",
            kern_of(&layer.semaphore_wait(recv_only)),
        );
        let sem = layer.semaphore_create(0, 0).unwrap();
        layer.semaphore_signal(sem).unwrap();
        layer
            .semaphore_timedwait(sem, std::time::Duration::from_millis(10))
            .unwrap();
        rec("sem_create_signal_wait", "ok value=0".to_string());
    }

    // ---- mincore (layer) ----
    {
        let mut layer = DarwinLayer::new();
        let buf = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (crate::VM_PROT_READ | crate::VM_PROT_WRITE) as u64,
                    (crate::MAP_PRIVATE | crate::MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        let vec_buf = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (crate::VM_PROT_READ | crate::VM_PROT_WRITE) as u64,
                    (crate::MAP_PRIVATE | crate::MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        let read_vec = |n: usize| -> Vec<u8> {
            unsafe { std::slice::from_raw_parts(vec_buf as *const u8, n).to_vec() }
        };
        layer.mincore(0x1000, 0x1000, vec_buf).unwrap();
        rec("mincore_unmapped_page", format!("ok {:?}", read_vec(1)));
        // One mapped page, then the page after it,
        // which nothing maps: each judged by itself.
        layer.mincore(buf, 0x2000, vec_buf).unwrap();
        rec("mincore_mixed_range", format!("ok {:?}", read_vec(2)));
        rec("mincore_zero_length", errno_of(&layer.mincore(buf, 0, 0)));
        rec(
            "mincore_wrap_by_length",
            errno_of(&layer.mincore(u64::MAX - 0x100, 0x1000, vec_buf)),
        );
        rec(
            "mincore_wrap_by_rounding",
            errno_of(&layer.mincore(u64::MAX - 0x100, 0x100, vec_buf)),
        );
        rec(
            "mincore_vec_absent",
            errno_of(&layer.mincore(buf, 0x1000, 0)),
        );
    }
    {
        let mut mem = guest_memory::GuestMemory::new();
        let addr = mem.alloc(4096, guest_memory::PROT_READ, "__data").unwrap();
        let bytes = mem.mincore(addr.0, 8192).unwrap();
        rec("mincore_guest_memory_mixed", format!("ok {:?}", bytes));
    }

    // ---- mach_msg send answers (layer) ----
    {
        let mut layer = DarwinLayer::new();
        let port = layer.mach_port_allocate().unwrap();
        let header = MachMsgHeader {
            bits: 0,
            size: 8,
            remote_port: port,
            local_port: port,
            reserved: 0,
            id: 1,
        };
        let obs = match layer.mach_msg_send_data(&header, b"x") {
            Err(DarwinError::MachMsg(code)) => format!("0x{code:x}"),
            other => format!("other {other:?}"),
        };
        rec("send_without_send_right", obs);
        let null_header = MachMsgHeader {
            remote_port: MachPort(0),
            ..header
        };
        let obs = match layer.mach_msg_send_data(&null_header, b"x") {
            Err(DarwinError::MachMsg(code)) => format!("0x{code:x}"),
            other => format!("other {other:?}"),
        };
        rec("send_to_null", obs);
        rec(
            "send_interrupted_constant",
            format!("0x{MACH_SEND_INTERRUPTED:x}"),
        );
        let once_port = layer.mach_port_allocate().unwrap();
        layer
            .mach_port_insert_right(once_port, MachRight::SendOnce)
            .unwrap();
        let once_header = MachMsgHeader {
            remote_port: once_port,
            ..header
        };
        layer.mach_msg_send_data(&once_header, b"x").unwrap();
        let refs = layer
            .mach_port_get_refs(once_port, MachRight::SendOnce)
            .unwrap();
        let second = match layer.mach_msg_send_data(&once_header, b"x") {
            Err(DarwinError::MachMsg(code)) => format!("0x{code:x}"),
            other => format!("other {other:?}"),
        };
        rec(
            "send_once_consumed",
            format!("ok refs={refs} second={second}"),
        );
    }

    // ---- getattrlist volume attributes ----
    // No ATTR_VOL_* surface exists in the crate (the
    // round6 getattrlistat packs name/size/mode), so
    // the observation is the absence itself; the
    // deviation entry carries the reason.
    rec("getattrlist_volattr_order", "absent".to_string());

    out
}

#[test]
fn probe_abi_xnu_observations() {
    let observed = run_cases();
    let expected: std::collections::HashMap<&str, &str> = EXPECTED.iter().copied().collect();
    let deviations: std::collections::HashMap<&str, &str> = DEVIATIONS.iter().copied().collect();

    assert_eq!(
        observed.len(),
        EXPECTED.len(),
        "every case records exactly one observation"
    );

    let mut failures: Vec<String> = Vec::new();
    for (case, obs) in &observed {
        let Some(exp) = expected.get(case.as_str()) else {
            failures.push(format!("case {case} has no expected answer recorded"));
            continue;
        };
        if obs == exp {
            if deviations.contains_key(case.as_str()) {
                failures.push(format!(
                    "stale deviation: {case} now matches the XNU answer ({exp}); remove its deviation entry"
                ));
            }
        } else if !deviations.contains_key(case.as_str()) {
            failures.push(format!(
                "case {case}: observed {obs:?}, XNU answer {exp:?}, and no deviation entry explains it"
            ));
        }
    }
    for case in deviations.keys() {
        if !expected.contains_key(case) {
            failures.push(format!(
                "deviation names case {case}, which is not in the expected table"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "ABI observation mismatches:\n{}",
        failures.join("\n")
    );
}
