//! Audit session propagation across `posix_spawn` and into
//! Mach message audit trailers.
//!
//! A process carries an audit session identified by its
//! auid (`getauid`/`setauid`). The session is inherited
//! across spawn, and a spawn attribute of type
//! `PSPA_AU_SESSION` (2, set through
//! `posix_spawnattr_setauditsessionport_np` on Darwin)
//! replaces it for the child. The session auid stamps word
//! 0 of the `audit_token_t` the kernel puts in the audit
//! element of a Mach message trailer; XPC services check
//! that word and reject callers whose trailer carries no
//! real session. A process that never joined a session
//! keeps `AU_DEFAUDITID` (`(uid_t)-1`) in the stamp: the
//! default shape is preserved, never an invented identity.
//!
//! Spawn attributes travel as a typed entry list. Each
//! entry is `[type: u32 LE][payload_len: u32 LE][payload]`;
//! a type-2 payload is the session auid as one `u32`. Other
//! entry types pass through untouched for their own
//! consumers. When several type-2 entries appear the last
//! one wins, matching repeated setter calls on one attr
//! object.
//!
//! Helper spawn also passes `executable_path=<path>`;
//! deep `.app`/`.xpc` bundle paths overflow a 256-byte
//! buffer, so the argument buffer is 512 bytes and a path
//! that still does not fit fails with `ENAMETOOLONG`
//! instead of truncating silently.

use crate::round11::AuditToken11;
use crate::round13::{encode_trailer13, TrailerError13, TRAILER_AUDIT_13};
use crate::DarwinError;

const EINVAL: i32 = 22;
const ENAMETOOLONG: i32 = 63;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

/// `AU_DEFAUDITID`: the auid of a process with no audit
/// session, `(uid_t)-1`.
pub const AU_DEFAUDITID: u32 = u32::MAX;

/// Spawn attribute entry types (`pspa_type_t`).
pub const PSPA_NONE: u32 = 0;
pub const PSPA_FLAGS: u32 = 1;
pub const PSPA_AU_SESSION: u32 = 2;

/// Byte size of the `executable_path=` argument buffer,
/// including the terminating NUL.
pub const EXECUTABLE_PATH_ARG_BUF: usize = 512;

/// One process's audit session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditSession {
    auid: u32,
}

impl Default for AuditSession {
    fn default() -> Self {
        Self::unset()
    }
}

impl AuditSession {
    /// No session: the auid reads `AU_DEFAUDITID`.
    pub fn unset() -> Self {
        Self {
            auid: AU_DEFAUDITID,
        }
    }

    pub fn new(auid: u32) -> Self {
        Self { auid }
    }

    /// `getauid`.
    pub fn auid(&self) -> u32 {
        self.auid
    }

    /// `setauid`.
    pub fn set_auid(&mut self, auid: u32) {
        self.auid = auid;
    }

    pub fn is_set(&self) -> bool {
        self.auid != AU_DEFAUDITID
    }

    /// The type-2 spawn attribute entry that hands this
    /// session to a spawned helper.
    pub fn spawn_attr_entry(&self) -> SpawnAttrEntry {
        SpawnAttrEntry {
            attr_type: PSPA_AU_SESSION,
            payload: self.auid.to_le_bytes().to_vec(),
        }
    }
}

/// One typed entry of a `posix_spawn` attribute list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnAttrEntry {
    pub attr_type: u32,
    pub payload: Vec<u8>,
}

impl SpawnAttrEntry {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.payload.len());
        out.extend_from_slice(&self.attr_type.to_le_bytes());
        out.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.payload);
        out
    }
}

/// Encode a whole attribute entry list.
pub fn encode_spawn_attr_list(entries: &[SpawnAttrEntry]) -> Vec<u8> {
    entries.iter().flat_map(|entry| entry.encode()).collect()
}

/// Parse an attribute entry list. A truncated header or
/// payload is `EINVAL`, as a malformed attr object fails
/// the spawn without creating a child.
pub fn parse_spawn_attr_list(bytes: &[u8]) -> Result<Vec<SpawnAttrEntry>, DarwinError> {
    let mut entries = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if bytes.len() - cursor < 8 {
            return Err(errno("posix_spawn", EINVAL));
        }
        let attr_type = u32::from_le_bytes(bytes[cursor..cursor + 4].try_into().unwrap());
        let len = u32::from_le_bytes(bytes[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
        cursor += 8;
        if bytes.len() - cursor < len {
            return Err(errno("posix_spawn", EINVAL));
        }
        entries.push(SpawnAttrEntry {
            attr_type,
            payload: bytes[cursor..cursor + len].to_vec(),
        });
        cursor += len;
    }
    Ok(entries)
}

/// The auid a type-2 entry in `entries` assigns, if any.
/// The last type-2 entry wins; a payload that is not one
/// `u32` is `EINVAL`.
pub fn audit_auid_from_entries(entries: &[SpawnAttrEntry]) -> Result<Option<u32>, DarwinError> {
    let mut auid = None;
    for entry in entries {
        if entry.attr_type == PSPA_AU_SESSION {
            let bytes: [u8; 4] = entry
                .payload
                .as_slice()
                .try_into()
                .map_err(|_| errno("posix_spawn", EINVAL))?;
            auid = Some(u32::from_le_bytes(bytes));
        }
    }
    Ok(auid)
}

/// Resolve a spawned child's audit session: a type-2
/// attribute assigns the session, otherwise the child
/// inherits the parent's. An unset parent with no
/// attribute leaves the child `AU_DEFAUDITID`-shaped.
pub fn child_audit_session(
    parent: &AuditSession,
    entries: &[SpawnAttrEntry],
) -> Result<AuditSession, DarwinError> {
    Ok(match audit_auid_from_entries(entries)? {
        Some(auid) => AuditSession::new(auid),
        None => *parent,
    })
}

/// Stamp the session auid into audit-token words (word 0),
/// leaving the credential and pid words untouched.
pub fn stamp_audit_words(session: &AuditSession, mut words: [u32; 8]) -> [u32; 8] {
    words[0] = session.auid();
    words
}

/// Stamp the session auid into an audit token.
pub fn stamp_audit_token(session: &AuditSession, token: AuditToken11) -> AuditToken11 {
    AuditToken11 {
        auid: session.auid(),
        ..token
    }
}

/// Encode the trailer for a message this process sends:
/// the audit element is always present and its word 0 is
/// the sender's session auid (`AU_DEFAUDITID` when unset),
/// whatever `base_audit` carried there.
#[allow(clippy::too_many_arguments)]
pub fn encode_sender_trailer(
    session: &AuditSession,
    present_mask: u32,
    seqno: u32,
    sender: [u32; 2],
    base_audit: [u32; 8],
    context: u64,
    labels: u32,
) -> Result<Vec<u8>, TrailerError13> {
    encode_trailer13(
        present_mask | TRAILER_AUDIT_13,
        seqno,
        sender,
        stamp_audit_words(session, base_audit),
        context,
        labels,
    )
}

/// The `executable_path=<path>` spawn argument, NUL
/// terminated, in a 512-byte buffer. Deep `.app`/`.xpc`
/// paths fit; one that still overflows is `ENAMETOOLONG`,
/// never a silent truncation.
pub fn executable_path_arg(path: &str) -> Result<Vec<u8>, DarwinError> {
    let mut arg = Vec::with_capacity(EXECUTABLE_PATH_ARG_BUF);
    arg.extend_from_slice(b"executable_path=");
    arg.extend_from_slice(path.as_bytes());
    arg.push(0);
    if arg.len() > EXECUTABLE_PATH_ARG_BUF {
        return Err(errno("posix_spawn", ENAMETOOLONG));
    }
    Ok(arg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round13::{
        validate_trailer13, TrailerExpectation13, TRAILER_SENDER_13, TRAILER_SEQNO_13,
    };

    #[test]
    fn type2_entry_carries_session_to_child() {
        let parent = AuditSession::new(501);
        let entries = parse_spawn_attr_list(&encode_spawn_attr_list(&[
            SpawnAttrEntry {
                attr_type: PSPA_FLAGS,
                payload: vec![0x80, 0],
            },
            parent.spawn_attr_entry(),
        ]))
        .unwrap();
        assert_eq!(entries[1].attr_type, 2);
        let child = child_audit_session(&AuditSession::unset(), &entries).unwrap();
        assert_eq!(child.auid(), 501);
        assert!(child.is_set());
    }

    #[test]
    fn inheritance_and_unset_default_shape() {
        let parent = AuditSession::new(501);
        assert_eq!(child_audit_session(&parent, &[]).unwrap().auid(), 501);
        let child = child_audit_session(&AuditSession::unset(), &[]).unwrap();
        assert_eq!(child.auid(), AU_DEFAUDITID);
        assert!(!child.is_set());
        // An explicit default-shaped entry stays default.
        let entries = vec![AuditSession::unset().spawn_attr_entry()];
        assert_eq!(
            child_audit_session(&parent, &entries).unwrap().auid(),
            AU_DEFAUDITID
        );
    }

    #[test]
    fn last_type2_wins_and_malformed_fails() {
        let entries = vec![
            AuditSession::new(501).spawn_attr_entry(),
            AuditSession::new(502).spawn_attr_entry(),
        ];
        assert_eq!(
            child_audit_session(&AuditSession::unset(), &entries)
                .unwrap()
                .auid(),
            502
        );
        let bad = vec![SpawnAttrEntry {
            attr_type: PSPA_AU_SESSION,
            payload: vec![1, 2, 3],
        }];
        assert!(child_audit_session(&AuditSession::unset(), &bad).is_err());
        assert!(parse_spawn_attr_list(&[2, 0, 0]).is_err());
        let mut truncated = AuditSession::new(501).spawn_attr_entry().encode();
        truncated.pop();
        assert!(parse_spawn_attr_list(&truncated).is_err());
    }

    #[test]
    fn trailer_carries_session_auid() {
        let session = AuditSession::new(501);
        let base = [999, 501, 20, 501, 20, 4242, 0, 3];
        let trailer = encode_sender_trailer(
            &session,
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
        let expectation = TrailerExpectation13 {
            requested_mask: TRAILER_SEQNO_13 | TRAILER_SENDER_13 | TRAILER_AUDIT_13,
            required_mask: TRAILER_AUDIT_13,
            audit: Some([501, 501, 20, 501, 20, 4242, 0, 3]),
            ..Default::default()
        };
        let parsed = validate_trailer13(
            24,
            &buffer,
            TRAILER_SEQNO_13 | TRAILER_SENDER_13 | TRAILER_AUDIT_13,
            &expectation,
        )
        .unwrap();
        assert_eq!(parsed.audit.unwrap()[0], 501);

        // Unset session stamps the default shape.
        let words = stamp_audit_words(&AuditSession::unset(), base);
        assert_eq!(words[0], AU_DEFAUDITID);
        assert_eq!(&words[1..], &base[1..]);
        let token = stamp_audit_token(&session, AuditToken11::from_words11(base));
        assert_eq!(token.auid, 501);
        assert_eq!(token.pid, 4242);
    }

    #[test]
    fn executable_path_buffer_holds_deep_bundle_path() {
        let deep = format!(
            "/private/var/containers/Bundle/Application/{}/Example.app/PlugIns/{}/ExampleExtension.appex/XPCServices/com.example.helper.xpc/Contents/MacOS/com.example.helper",
            "A".repeat(36),
            "B".repeat(80)
        );
        assert!(deep.len() > 256);
        let arg = executable_path_arg(&deep).unwrap();
        assert!(arg.len() <= EXECUTABLE_PATH_ARG_BUF);
        assert_eq!(arg.last(), Some(&0));
        assert!(arg.starts_with(b"executable_path=/private/"));
        let too_deep = format!("/{}", "C".repeat(600));
        assert!(executable_path_arg(&too_deep).is_err());
    }
}
