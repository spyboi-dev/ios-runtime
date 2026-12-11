//! Probe gate for metallib ingestion (`verify/metallib-air`):
//! MTLB container parse, `0x0B17C0DE` wrapper extraction,
//! Air metadata census, and typed refusals. All fixtures
//! are synthetic containers built in-test; no Apple assets
//! and no real metallib files. Semantics follow
//! `docs/reference/air2glsl-metallib.md` (MPL-2.0, oracle
//! only): extraction is a parse, stage comes from Air
//! metadata, failures are counted with reasons.

use metal_compat::metallib::{
    parse_metallib, AirStage, CensusStatus, MetallibError, NameSource,
    BITCODE_MAGIC, BITCODE_WRAPPER_MAGIC, MAX_FUNCTIONS,
};
use metal_compat::MTLLibrary;

fn bitcode_with(name: &str, stage_marker: &str) -> Vec<u8> {
    let mut bitcode = BITCODE_MAGIC.to_vec();
    bitcode.extend_from_slice(&[0, 1, 2, 3]);
    bitcode.extend_from_slice(name.as_bytes());
    bitcode.push(0);
    bitcode.extend_from_slice(b"!");
    bitcode.extend_from_slice(stage_marker.as_bytes());
    bitcode.extend_from_slice(&[0, 0, 0, 0]);
    bitcode
}

fn wrap(bitcode: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&BITCODE_WRAPPER_MAGIC.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    payload.extend_from_slice(&20u32.to_le_bytes());
    payload.extend_from_slice(&(bitcode.len() as u32).to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(bitcode);
    payload
}

fn tag_record(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut record = Vec::new();
    record.extend_from_slice(tag);
    record.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    record.extend_from_slice(payload);
    record
}

struct FixtureFunction {
    name: Option<String>,
    payload: Vec<u8>,
}

/// Build a synthetic MTLB container: header, tagged
/// function list, then payload area.
fn build_container(functions: &[FixtureFunction]) -> Vec<u8> {
    // First pass with placeholder offsets to size the list.
    let list_size = |offsets: &[usize]| -> usize {
        let mut size = 0;
        for (index, function) in functions.iter().enumerate() {
            if let Some(name) = &function.name {
                size += tag_record(b"NAME", name.as_bytes()).len();
            }
            size += tag_record(b"OFFT", &(offsets[index] as u64).to_le_bytes()).len();
            size += tag_record(b"SIZE", &(function.payload.len() as u64).to_le_bytes()).len();
            size += tag_record(b"ENDT", &[]).len();
        }
        size
    };
    let placeholder: Vec<usize> = vec![0; functions.len()];
    let list_len = list_size(&placeholder);
    let payload_base = 20 + list_len;
    let mut offsets = Vec::new();
    let mut cursor = payload_base;
    for function in functions {
        offsets.push(cursor);
        cursor += function.payload.len();
    }
    assert_eq!(list_size(&offsets), list_len);

    let mut out = Vec::new();
    out.extend_from_slice(b"MTLB");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(functions.len() as u32).to_le_bytes());
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&(list_len as u32).to_le_bytes());
    for (index, function) in functions.iter().enumerate() {
        if let Some(name) = &function.name {
            out.extend_from_slice(&tag_record(b"NAME", name.as_bytes()));
        }
        out.extend_from_slice(&tag_record(b"OFFT", &(offsets[index] as u64).to_le_bytes()));
        out.extend_from_slice(&tag_record(
            b"SIZE",
            &(function.payload.len() as u64).to_le_bytes(),
        ));
        out.extend_from_slice(&tag_record(b"ENDT", &[]));
    }
    for function in functions {
        out.extend_from_slice(&function.payload);
    }
    out
}

fn wrapped_function(name: &str, marker: &str) -> FixtureFunction {
    FixtureFunction {
        name: Some(name.to_string()),
        payload: wrap(&bitcode_with(name, marker)),
    }
}

#[test]
fn valid_container_extracts_and_classifies_all_stages() {
    let container = build_container(&[
        wrapped_function("tri_vertex", "air.vertex"),
        wrapped_function("tri_fragment", "air.fragment"),
        wrapped_function("blur_kernel", "air.kernel"),
    ]);
    let library = parse_metallib(&container).expect("valid container parses");
    let census = library.census();
    assert_eq!(census.functions_total, 3);
    assert_eq!(census.extracted, 3);
    assert_eq!(census.classified, 3);
    assert_eq!(census.vertex, 1);
    assert_eq!(census.fragment, 1);
    assert_eq!(census.kernel, 1);
    assert_eq!(census.refused, 0);
    assert_eq!(census.compile_refused, 3);
    assert_eq!(census.entries.len(), 3);

    assert_eq!(
        library.function_names(),
        vec!["tri_vertex", "tri_fragment", "blur_kernel"]
    );
    let vertex = library.function("tri_vertex").expect("vertex present");
    assert_eq!(vertex.stage, AirStage::Vertex);
    assert_eq!(vertex.name_source, NameSource::AirMetadata);
    assert!(vertex.wrapped);
    assert_eq!(&vertex.bitcode[..4], &BITCODE_MAGIC);
    assert_eq!(
        library.function("blur_kernel").map(|f| f.stage),
        Some(AirStage::Kernel)
    );

    // SPIR-V emission is the follow-on slice: typed refusal,
    // counted in the census.
    assert_eq!(
        library.make_function_spirv("tri_vertex"),
        Err(MetallibError::SpirvEmissionNotImplemented {
            name: "tri_vertex".to_string()
        })
    );
    assert_eq!(
        library.make_function_spirv("missing"),
        Err(MetallibError::UnknownFunction {
            name: "missing".to_string()
        })
    );
    for entry in &census.entries {
        match &entry.status {
            CensusStatus::Extracted {
                compile_refusal, ..
            } => assert!(compile_refusal.contains("not implemented")),
            other => panic!("expected extracted entry, got {other:?}"),
        }
    }
}

#[test]
fn mtllibrary_from_metallib_matches_parser() {
    let container = build_container(&[wrapped_function("only_vertex", "air.vertex")]);
    let library = MTLLibrary::from_metallib(&container).expect("from_metallib parses");
    assert_eq!(library.census().classified, 1);
    assert_eq!(library.function_names(), vec!["only_vertex"]);
}

#[test]
fn bad_magic_refuses_typed() {
    let mut container = build_container(&[wrapped_function("v", "air.vertex")]);
    container[0] = b'X';
    match parse_metallib(&container) {
        Err(MetallibError::BadMagic { found }) => assert_eq!(&found, b"XTLB"),
        other => panic!("expected BadMagic, got {other:?}"),
    }
}

#[test]
fn truncated_header_refuses_typed() {
    match parse_metallib(b"MTLB\x01\x00") {
        Err(MetallibError::Truncated {
            structure,
            needed,
            available,
        }) => {
            assert_eq!(structure, "MTLB header");
            assert_eq!(needed, 20);
            assert_eq!(available, 6);
        }
        other => panic!("expected Truncated, got {other:?}"),
    }
}

#[test]
fn truncated_section_refuses_typed() {
    // NAME record claims a payload far past the list end.
    let mut list = Vec::new();
    list.extend_from_slice(b"NAME");
    list.extend_from_slice(&10_000u64.to_le_bytes());
    list.extend_from_slice(b"short");
    let mut container = Vec::new();
    container.extend_from_slice(b"MTLB");
    container.extend_from_slice(&1u32.to_le_bytes());
    container.extend_from_slice(&1u32.to_le_bytes());
    container.extend_from_slice(&20u32.to_le_bytes());
    container.extend_from_slice(&(list.len() as u32).to_le_bytes());
    container.extend_from_slice(&list);
    match parse_metallib(&container) {
        Err(MetallibError::TruncatedSection { tag, size, .. }) => {
            assert_eq!(tag, "NAME");
            assert_eq!(size, 10_000);
        }
        other => panic!("expected TruncatedSection, got {other:?}"),
    }
}

#[test]
fn bad_wrapper_refuses_per_function_and_is_counted() {
    let mut bad_payload = wrap(&bitcode_with("bad_fn", "air.vertex"));
    bad_payload[0..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    let container = build_container(&[
        FixtureFunction {
            name: Some("bad_fn".to_string()),
            payload: bad_payload,
        },
        wrapped_function("good_fn", "air.fragment"),
    ]);
    let library = parse_metallib(&container).expect("container still parses");
    let census = library.census();
    assert_eq!(census.functions_total, 2);
    assert_eq!(census.extracted, 1);
    assert_eq!(census.classified, 1);
    assert_eq!(census.refused, 1);
    assert_eq!(library.function_names(), vec!["good_fn"]);
    match &census.entries[0].status {
        CensusStatus::Refused(MetallibError::UnsupportedWrapper {
            function_index,
            found,
        }) => {
            assert_eq!(*function_index, 0);
            assert_eq!(*found, 0xDEAD_BEEF);
        }
        other => panic!("expected UnsupportedWrapper refusal, got {other:?}"),
    }
}

#[test]
fn wrapper_range_out_of_bounds_refuses_typed() {
    let mut payload = wrap(&bitcode_with("oob_fn", "air.kernel"));
    // Claim a bitcode size far past the payload.
    payload[12..16].copy_from_slice(&999_999u32.to_le_bytes());
    let container = build_container(&[FixtureFunction {
        name: Some("oob_fn".to_string()),
        payload,
    }]);
    let library = parse_metallib(&container).expect("container parses");
    assert_eq!(library.census().refused, 1);
    match &library.census().entries[0].status {
        CensusStatus::Refused(MetallibError::WrapperOutOfRange { .. }) => {}
        other => panic!("expected WrapperOutOfRange, got {other:?}"),
    }
}

#[test]
fn missing_air_metadata_refuses_classification() {
    let mut bitcode = BITCODE_MAGIC.to_vec();
    bitcode.extend_from_slice(&[0, 0, 0, 0]);
    bitcode.extend_from_slice(b"mystery_fn");
    bitcode.extend_from_slice(&[0, 0, 0, 0]);
    let container = build_container(&[FixtureFunction {
        name: Some("mystery_fn".to_string()),
        payload: wrap(&bitcode),
    }]);
    let library = parse_metallib(&container).expect("container parses");
    let census = library.census();
    assert_eq!(census.extracted, 1);
    assert_eq!(census.classified, 0);
    assert_eq!(census.refused, 1);
    match &census.entries[0].status {
        CensusStatus::Refused(MetallibError::NoAirStageMetadata { function_index }) => {
            assert_eq!(*function_index, 0)
        }
        other => panic!("expected NoAirStageMetadata, got {other:?}"),
    }
}

#[test]
fn mixed_library_census_counts_match() {
    let mut bad_payload = wrap(&bitcode_with("bad", "air.vertex"));
    bad_payload[0] ^= 0xFF;
    let mut no_meta = BITCODE_MAGIC.to_vec();
    no_meta.extend_from_slice(&[0; 8]);
    let container = build_container(&[
        wrapped_function("ok_vertex", "air.vertex"),
        FixtureFunction {
            name: Some("bad".to_string()),
            payload: bad_payload,
        },
        FixtureFunction {
            name: Some("no_meta".to_string()),
            payload: wrap(&no_meta),
        },
        wrapped_function("ok_kernel", "air.kernel"),
    ]);
    let library = parse_metallib(&container).expect("container parses");
    let census = library.census();
    assert_eq!(census.functions_total, 4);
    assert_eq!(census.extracted, 3);
    assert_eq!(census.classified, 2);
    assert_eq!(census.vertex, 1);
    assert_eq!(census.kernel, 1);
    assert_eq!(census.refused, 2);
    assert_eq!(census.compile_refused, 2);
    assert_eq!(census.entries.len(), 4);
    assert_eq!(library.function_names(), vec!["ok_vertex", "ok_kernel"]);
}

#[test]
fn bare_bitcode_payload_is_accepted_unwrapped() {
    let container = build_container(&[FixtureFunction {
        name: Some("bare_fn".to_string()),
        payload: bitcode_with("bare_fn", "air.fragment"),
    }]);
    let library = parse_metallib(&container).expect("container parses");
    let function = library.function("bare_fn").expect("bare function present");
    assert!(!function.wrapped);
    assert_eq!(function.stage, AirStage::Fragment);
}

#[test]
fn container_name_is_fallback_when_scan_window_misses() {
    let mut bitcode = BITCODE_MAGIC.to_vec();
    bitcode.extend_from_slice(&[0; 4]);
    bitcode.extend_from_slice(b"!air.vertex");
    // Identifier far beyond the scan window.
    bitcode.extend_from_slice(&[0; 600]);
    bitcode.extend_from_slice(b"far_away_name");
    bitcode.extend_from_slice(&[0; 4]);
    let container = build_container(&[FixtureFunction {
        name: Some("container_named".to_string()),
        payload: wrap(&bitcode),
    }]);
    let library = parse_metallib(&container).expect("container parses");
    let function = library
        .function("container_named")
        .expect("fallback name present");
    assert_eq!(function.name_source, NameSource::ContainerName);
    assert_eq!(function.stage, AirStage::Vertex);
}

#[test]
fn multi_entry_payload_yields_one_entry_per_marker() {
    let mut bitcode = BITCODE_MAGIC.to_vec();
    bitcode.extend_from_slice(&[0; 4]);
    bitcode.extend_from_slice(b"first_fn");
    bitcode.push(0);
    bitcode.extend_from_slice(b"!air.vertex");
    bitcode.extend_from_slice(&[0; 4]);
    bitcode.extend_from_slice(b"second_fn");
    bitcode.push(0);
    bitcode.extend_from_slice(b"!air.fragment");
    bitcode.extend_from_slice(&[0; 4]);
    let container = build_container(&[FixtureFunction {
        name: None,
        payload: wrap(&bitcode),
    }]);
    let library = parse_metallib(&container).expect("container parses");
    assert_eq!(library.census().functions_total, 1);
    assert_eq!(library.census().classified, 2);
    assert_eq!(library.function_names(), vec!["first_fn", "second_fn"]);
}

#[test]
fn duplicate_entry_names_refuse_the_second() {
    let container = build_container(&[
        wrapped_function("same_name", "air.vertex"),
        wrapped_function("same_name", "air.fragment"),
    ]);
    let library = parse_metallib(&container).expect("container parses");
    let census = library.census();
    assert_eq!(census.classified, 1);
    assert_eq!(census.refused, 1);
    match &census.entries[1].status {
        CensusStatus::Refused(MetallibError::DuplicateEntryName { name }) => {
            assert_eq!(name, "same_name")
        }
        other => panic!("expected DuplicateEntryName, got {other:?}"),
    }
}

#[test]
fn declared_function_count_is_bounded() {
    let mut container = build_container(&[wrapped_function("v", "air.vertex")]);
    container[8..12].copy_from_slice(&((MAX_FUNCTIONS + 1) as u32).to_le_bytes());
    match parse_metallib(&container) {
        Err(MetallibError::TooManyFunctions { declared, max }) => {
            assert_eq!(declared, MAX_FUNCTIONS + 1);
            assert_eq!(max, MAX_FUNCTIONS);
        }
        other => panic!("expected TooManyFunctions, got {other:?}"),
    }
}

#[test]
fn empty_input_refuses_without_panicking() {
    assert!(matches!(
        parse_metallib(&[]),
        Err(MetallibError::Truncated { .. })
    ));
    assert!(matches!(
        parse_metallib(&[0xFF; 64]),
        Err(MetallibError::BadMagic { .. })
    ));
}
