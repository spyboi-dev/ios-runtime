//! Audit-session probe: a spawned helper inherits the
//! session auid through the type-2 (`PSPA_AU_SESSION`)
//! spawn attribute, the Mach trailer it sends carries
//! that auid, and an unset session stays
//! `AU_DEFAUDITID`-shaped. Deep `.app`/`.xpc`
//! `executable_path=` arguments fit the 512-byte buffer.

use darwin_kernel::audit_session::{
    audit_auid_from_entries, child_audit_session, encode_sender_trailer, encode_spawn_attr_list,
    executable_path_arg, parse_spawn_attr_list, AuditSession, SpawnAttrEntry, AU_DEFAUDITID,
    EXECUTABLE_PATH_ARG_BUF, PSPA_AU_SESSION, PSPA_FLAGS,
};
use darwin_kernel::files::GuestFdTable;
use darwin_kernel::round13::{
    validate_trailer13, TrailerExpectation13, TRAILER_AUDIT_13, TRAILER_SENDER_13, TRAILER_SEQNO_13,
};
use darwin_kernel::round7::{plan_spawn7, SpawnAttrs7};

#[test]
fn audit_session_probe() {
    // Parent session auid 501 rides a type-2 entry beside
    // an unrelated flags entry; the helper inherits it.
    let parent = AuditSession::new(501);
    let wire = encode_spawn_attr_list(&[
        SpawnAttrEntry {
            attr_type: PSPA_FLAGS,
            payload: vec![0x80, 0],
        },
        parent.spawn_attr_entry(),
    ]);
    let entries = parse_spawn_attr_list(&wire).unwrap();
    assert_eq!(entries[1].attr_type, PSPA_AU_SESSION);
    assert_eq!(entries[1].attr_type, 2);
    assert_eq!(audit_auid_from_entries(&entries).unwrap(), Some(501));
    let child = child_audit_session(&AuditSession::unset(), &entries).unwrap();
    assert_eq!(child.auid(), 501);

    // The spawn plan stamps the resolved auid on the child.
    let table = GuestFdTable::new();
    let attrs = SpawnAttrs7 {
        audit_session_auid: Some(child.auid()),
        ..Default::default()
    };
    let outcome = plan_spawn7(&table, &[], 100, 0, 4242, &[], &attrs).unwrap();
    assert_eq!(outcome.auid, 501);
    println!(
        "helper auid={} (inherited via PSPA_AU_SESSION type 2)",
        outcome.auid
    );

    // No attribute: inheritance from the parent session,
    // and an unset parent stays AU_DEFAUDITID-shaped in
    // both the child session and the spawn outcome.
    assert_eq!(child_audit_session(&parent, &[]).unwrap().auid(), 501);
    let unset_child = child_audit_session(&AuditSession::unset(), &[]).unwrap();
    assert_eq!(unset_child.auid(), AU_DEFAUDITID);
    let outcome = plan_spawn7(&table, &[], 100, 0, 4243, &[], &SpawnAttrs7::default()).unwrap();
    assert_eq!(outcome.auid, AU_DEFAUDITID);
    println!("unset auid={:#010x} (AU_DEFAUDITID shape)", outcome.auid);

    // The trailer the helper sends carries auid 501 in
    // audit word 0 even when the base token carried junk.
    let base = [999, 501, 20, 501, 20, 4242, 0, 3];
    let trailer = encode_sender_trailer(
        &child,
        TRAILER_SEQNO_13 | TRAILER_SENDER_13,
        7,
        [11, 22],
        base,
        0,
        0,
    )
    .unwrap();
    let mut buffer = vec![0u8; 24];
    buffer.extend_from_slice(&trailer);
    let mask = TRAILER_SEQNO_13 | TRAILER_SENDER_13 | TRAILER_AUDIT_13;
    let expectation = TrailerExpectation13 {
        requested_mask: mask,
        required_mask: TRAILER_AUDIT_13,
        audit: Some([501, 501, 20, 501, 20, 4242, 0, 3]),
        ..Default::default()
    };
    let parsed = validate_trailer13(24, &buffer, mask, &expectation).unwrap();
    assert_eq!(parsed.audit.unwrap()[0], 501);
    println!(
        "trailer audit word0={} seqno={:?}",
        parsed.audit.unwrap()[0],
        parsed.seqno
    );

    // Unset sender: trailer word 0 is AU_DEFAUDITID, not
    // an invented identity.
    let trailer = encode_sender_trailer(&unset_child, 0, 1, [0, 0], base, 0, 0).unwrap();
    let mut buffer = vec![0u8; 24];
    buffer.extend_from_slice(&trailer);
    let expectation = TrailerExpectation13 {
        requested_mask: TRAILER_AUDIT_13,
        required_mask: TRAILER_AUDIT_13,
        audit: Some([AU_DEFAUDITID, 501, 20, 501, 20, 4242, 0, 3]),
        ..Default::default()
    };
    let parsed = validate_trailer13(24, &buffer, TRAILER_AUDIT_13, &expectation).unwrap();
    assert_eq!(parsed.audit.unwrap()[0], AU_DEFAUDITID);

    // Deep .app/.xpc executable_path= fits 512, overflows
    // refuse instead of truncating.
    let deep = format!(
        "/private/var/containers/Bundle/Application/{}/Example.app/PlugIns/{}/ExampleExtension.appex/XPCServices/com.example.helper.xpc/Contents/MacOS/com.example.helper",
        "A".repeat(36),
        "B".repeat(80)
    );
    let arg = executable_path_arg(&deep).unwrap();
    assert!(deep.len() > 256 && arg.len() <= EXECUTABLE_PATH_ARG_BUF);
    println!(
        "executable_path arg {} bytes in {}-byte buffer (path {} bytes)",
        arg.len(),
        EXECUTABLE_PATH_ARG_BUF,
        deep.len()
    );
    assert!(executable_path_arg(&format!("/{}", "C".repeat(600))).is_err());
}
