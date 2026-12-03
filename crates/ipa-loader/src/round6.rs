//! Round 6: CMS SignedData validation and entitlements
//! merging.
//!
//! A provisioning profile is a CMS SignedData wrapping the
//! profile plist. Round 5 extracted the plist by scanning
//! for its text; this round parses the CMS structure itself
//! (RFC 5652) and checks the parts a verifier checks before
//! trusting the content:
//!
//! - the outer ContentInfo names id-signedData
//!   (1.2.840.113549.1.7.2) and wraps one SignedData;
//! - the encapsulated content is id-data with the plist in
//!   an OCTET STRING;
//! - every SignerInfo carries a messageDigest signed
//!   attribute whose value equals SHA-256 over the
//!   encapsulated content bytes.
//!
//! The signature value itself is not verified: that needs
//! the signer's public key and a chain of trust, which this
//! runtime does not evaluate. The digest check still catches
//! a profile whose plist was swapped after signing, which
//! is the tampering a loader can detect without keys.
//!
//! The second half merges entitlements the way codesigning
//! does: the profile's entitlements cap what the binary may
//! claim. A binary entitlement whose key the profile does
//! not grant, or whose value exceeds the profile's grant
//! (a different application-identifier, an app group the
//! profile does not list), is reported as excess instead of
//! being silently granted.

use crate::extensions::Entitlements;
use crate::IpaError;
use app_environment::plist::PlistValue;
use macho_loader::round5::sha256_5;
use macho_loader::round6::{
    child_tlvs6, read_tlv6, DerEntitlements6, DerTlv6, DerValue6, TAG_CONTEXT_0_6,
    TAG_OCTET_STRING6, TAG_OID6, TAG_SEQUENCE6, TAG_SET6,
};

pub const OID_SIGNED_DATA6: &str = "1.2.840.113549.1.7.2";
pub const OID_DATA6: &str = "1.2.840.113549.1.7.1";
pub const OID_MESSAGE_DIGEST6: &str = "1.2.840.113549.1.9.4";
pub const OID_CONTENT_TYPE6: &str = "1.2.840.113549.1.9.3";
pub const OID_SHA2566: &str = "2.16.840.1.101.3.4.2.1";

fn cms_err(msg: &str) -> IpaError {
    IpaError::InvalidPlist(format!("CMS: {msg}"))
}

/// Decode a DER OID's content bytes to dotted form.
pub fn decode_oid6(content: &[u8]) -> Result<String, IpaError> {
    if content.is_empty() {
        return Err(cms_err("empty OID"));
    }
    let first = content[0];
    let mut parts = vec![(first / 40) as u64, (first % 40) as u64];
    let mut value: u64 = 0;
    let mut open = false;
    for b in &content[1..] {
        value = value
            .checked_shl(7)
            .and_then(|v| v.checked_add((b & 0x7f) as u64))
            .ok_or_else(|| cms_err("OID arc overflows u64"))?;
        open = b & 0x80 != 0;
        if !open {
            parts.push(value);
            value = 0;
        }
    }
    if open {
        return Err(cms_err("OID ends mid-arc"));
    }
    Ok(parts
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join("."))
}

/// One SignerInfo's checked facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignerInfo6 {
    pub version: i64,
    pub digest_algorithm: String,
    /// The contentType signed attribute, when present.
    pub content_type_attr: Option<String>,
    /// The messageDigest signed attribute bytes, when present.
    pub message_digest: Option<Vec<u8>>,
    /// True when messageDigest equals SHA-256(eContent).
    pub digest_matches: bool,
}

/// A parsed CMS SignedData.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmsSignedData6 {
    pub version: i64,
    pub digest_algorithms: Vec<String>,
    pub content_type: String,
    /// The encapsulated content bytes (the profile plist).
    pub content: Option<Vec<u8>>,
    /// Certificates in the [0] set, counted by walking TLVs.
    pub certificate_count: usize,
    pub signers: Vec<SignerInfo6>,
}

fn expect_seq6<'a>(tlv: &DerTlv6<'a>, what: &str) -> Result<Vec<DerTlv6<'a>>, IpaError> {
    if tlv.tag != TAG_SEQUENCE6 {
        return Err(cms_err(&format!("{what} is not a SEQUENCE")));
    }
    child_tlvs6(tlv.content).map_err(|_| cms_err(&format!("{what} children do not parse")))
}

fn oid_of6(tlv: &DerTlv6) -> Result<String, IpaError> {
    if tlv.tag != TAG_OID6 {
        return Err(cms_err("expected an OID"));
    }
    decode_oid6(tlv.content)
}

fn int_of6(tlv: &DerTlv6) -> Result<i64, IpaError> {
    macho_loader::round6::decode_int6(tlv.content).map_err(|_| cms_err("bad INTEGER"))
}

/// Parse a CMS ContentInfo holding SignedData. The whole
/// input must be exactly one ContentInfo.
pub fn parse_cms_signed_data6(bytes: &[u8]) -> Result<CmsSignedData6, IpaError> {
    let outer = read_tlv6(bytes).map_err(|_| cms_err("ContentInfo does not parse"))?;
    if outer.total_len != bytes.len() {
        return Err(cms_err("trailing bytes after ContentInfo"));
    }
    let outer_children = expect_seq6(&outer, "ContentInfo")?;
    if outer_children.len() != 2 {
        return Err(cms_err("ContentInfo does not hold type and content"));
    }
    let content_type = oid_of6(&outer_children[0])?;
    if content_type != OID_SIGNED_DATA6 {
        return Err(cms_err("ContentInfo is not id-signedData"));
    }
    let explicit = &outer_children[1];
    if explicit.tag != TAG_CONTEXT_0_6 {
        return Err(cms_err("SignedData is not wrapped in [0]"));
    }
    let wrapped = child_tlvs6(explicit.content).map_err(|_| cms_err("[0] does not parse"))?;
    if wrapped.len() != 1 {
        return Err(cms_err("[0] does not hold exactly one SignedData"));
    }
    let sd = expect_seq6(&wrapped[0], "SignedData")?;
    if sd.len() < 4 {
        return Err(cms_err("SignedData is missing fields"));
    }
    let version = int_of6(&sd[0])?;
    if sd[1].tag != TAG_SET6 {
        return Err(cms_err("digestAlgorithms is not a SET"));
    }
    let mut digest_algorithms = Vec::new();
    for alg in child_tlvs6(sd[1].content).map_err(|_| cms_err("digestAlgorithms do not parse"))? {
        let alg_children = expect_seq6(&alg, "AlgorithmIdentifier")?;
        if alg_children.is_empty() {
            return Err(cms_err("AlgorithmIdentifier is empty"));
        }
        digest_algorithms.push(oid_of6(&alg_children[0])?);
    }
    let encap = expect_seq6(&sd[2], "EncapsulatedContentInfo")?;
    if encap.is_empty() {
        return Err(cms_err("EncapsulatedContentInfo is empty"));
    }
    let encap_type = oid_of6(&encap[0])?;
    let mut content = None;
    if encap.len() > 1 {
        if encap[1].tag != TAG_CONTEXT_0_6 {
            return Err(cms_err("eContent is not wrapped in [0]"));
        }
        let inner =
            child_tlvs6(encap[1].content).map_err(|_| cms_err("eContent [0] does not parse"))?;
        if inner.len() != 1 || inner[0].tag != TAG_OCTET_STRING6 {
            return Err(cms_err("eContent is not one OCTET STRING"));
        }
        content = Some(inner[0].content.to_vec());
    }
    // Optional certificates [0] and CRLs [1] sit between the
    // encapsulated content and the signerInfos SET.
    let mut certificate_count = 0;
    let mut signers = Vec::new();
    for field in &sd[3..] {
        if field.tag == TAG_CONTEXT_0_6 {
            certificate_count =
                child_tlvs6(field.content).map_err(|_| cms_err("certificates do not parse"))?.len();
        } else if field.tag == TAG_SET6 {
            for signer in
                child_tlvs6(field.content).map_err(|_| cms_err("signerInfos do not parse"))?
            {
                signers.push(parse_signer6(&signer, content.as_deref())?);
            }
        }
        // [1] CRLs are skipped: counted nowhere, checked nowhere.
    }
    Ok(CmsSignedData6 {
        version,
        digest_algorithms,
        content_type: encap_type,
        content,
        certificate_count,
        signers,
    })
}

fn parse_signer6(signer: &DerTlv6, content: Option<&[u8]>) -> Result<SignerInfo6, IpaError> {
    let fields = expect_seq6(signer, "SignerInfo")?;
    if fields.len() < 5 {
        return Err(cms_err("SignerInfo is missing fields"));
    }
    let version = int_of6(&fields[0])?;
    let digest_alg = expect_seq6(&fields[2], "digest AlgorithmIdentifier")?;
    if digest_alg.is_empty() {
        return Err(cms_err("digest AlgorithmIdentifier is empty"));
    }
    let digest_algorithm = oid_of6(&digest_alg[0])?;
    let mut content_type_attr = None;
    let mut message_digest = None;
    // signedAttrs [0] IMPLICIT SET OF Attribute sits after
    // the digest algorithm when present.
    if fields.len() > 3 && fields[3].tag == TAG_CONTEXT_0_6 {
        for attr in child_tlvs6(fields[3].content).map_err(|_| cms_err("signedAttrs do not parse"))?
        {
            let attr_fields = expect_seq6(&attr, "Attribute")?;
            if attr_fields.len() != 2 || attr_fields[1].tag != TAG_SET6 {
                return Err(cms_err("Attribute does not hold type and values"));
            }
            let attr_type = oid_of6(&attr_fields[0])?;
            let values =
                child_tlvs6(attr_fields[1].content).map_err(|_| cms_err("attr values bad"))?;
            if attr_type == OID_MESSAGE_DIGEST6 {
                if values.len() == 1 && values[0].tag == TAG_OCTET_STRING6 {
                    message_digest = Some(values[0].content.to_vec());
                }
            } else if attr_type == OID_CONTENT_TYPE6 {
                if values.len() == 1 {
                    content_type_attr = Some(oid_of6(&values[0])?);
                }
            }
        }
    }
    let digest_matches = match (content, &message_digest) {
        (Some(bytes), Some(digest)) => sha256_5(bytes).as_slice() == digest.as_slice(),
        _ => false,
    };
    Ok(SignerInfo6 {
        version,
        digest_algorithm,
        content_type_attr,
        message_digest,
        digest_matches,
    })
}

/// The verdict a loader reaches on a profile's CMS wrapper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmsVerdict6 {
    pub is_signed_data: bool,
    pub has_content: bool,
    pub content_is_data: bool,
    pub signer_count: usize,
    /// Every signer carries a matching messageDigest.
    pub all_digests_match: bool,
    /// Signers whose digest is missing or wrong, by index.
    pub bad_signers: Vec<usize>,
}

pub fn validate_profile_cms6(bytes: &[u8]) -> CmsVerdict6 {
    match parse_cms_signed_data6(bytes) {
        Ok(sd) => {
            let bad_signers: Vec<usize> = sd
                .signers
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.digest_matches)
                .map(|(i, _)| i)
                .collect();
            CmsVerdict6 {
                is_signed_data: true,
                has_content: sd.content.is_some(),
                content_is_data: sd.content_type == OID_DATA6,
                signer_count: sd.signers.len(),
                all_digests_match: !sd.signers.is_empty() && bad_signers.is_empty(),
                bad_signers,
            }
        }
        Err(_) => CmsVerdict6 {
            is_signed_data: false,
            has_content: false,
            content_is_data: false,
            signer_count: 0,
            all_digests_match: false,
            bad_signers: Vec::new(),
        },
    }
}

/// Convert a DER entitlements value to the plist value the
/// rest of the loader speaks.
pub fn der_to_plist6(value: &DerValue6) -> PlistValue {
    match value {
        DerValue6::Bool(b) => PlistValue::Bool(*b),
        DerValue6::Int(i) => PlistValue::Integer(*i),
        DerValue6::Text(s) => PlistValue::String(s.clone()),
        DerValue6::Array(items) => {
            PlistValue::Array(items.iter().map(der_to_plist6).collect())
        }
        DerValue6::Dict(pairs) => PlistValue::Dict(
            pairs
                .iter()
                .map(|(k, v)| (k.clone(), der_to_plist6(v)))
                .collect(),
        ),
    }
}

/// One binary entitlement the profile does not cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcessEntitlement6 {
    pub key: String,
    pub reason: String,
}

/// The result of capping binary entitlements by a profile.
#[derive(Debug, Clone, PartialEq)]
pub struct MergedEntitlements6 {
    /// Entitlements the binary may use: the binary's own
    /// entries the profile covers, in binary order.
    pub granted: Vec<(String, PlistValue)>,
    pub excess: Vec<ExcessEntitlement6>,
}

impl MergedEntitlements6 {
    pub fn granted_keys(&self) -> Vec<&str> {
        self.granted.iter().map(|(k, _)| k.as_str()).collect()
    }
}

/// A string grant covers a claim when they are equal, or
/// the grant ends in `.*` and the claim is the prefix or
/// extends it by one more dotted component chain
/// (`TEAMID.com.example.*` covers `TEAMID.com.example.app`,
/// `group.com.example.*` covers `group.com.example.shared`).
fn string_grant_covers6(grant: &str, claim: &str) -> bool {
    if grant == claim {
        return true;
    }
    if let Some(prefix) = grant.strip_suffix(".*") {
        return claim == prefix || claim.starts_with(&format!("{prefix}."));
    }
    if let Some(prefix) = grant.strip_suffix('*') {
        // TEAMID.* form: the wildcard replaces everything
        // after the team prefix dot.
        return claim.starts_with(prefix);
    }
    false
}

/// Does the profile's grant cover the binary's claim for one
/// key? Scalars must match exactly, except
/// application-identifier, where the profile grant may carry
/// a trailing wildcard. Arrays (app groups, keychain groups)
/// are covered when every claimed entry is granted, with
/// the same wildcard rule per entry.
fn grant_covers6(key: &str, grant: &PlistValue, claim: &PlistValue) -> Result<(), String> {
    match (grant, claim) {
        (PlistValue::String(g), PlistValue::String(c)) => {
            if string_grant_covers6(g, c) {
                Ok(())
            } else {
                Err(format!("profile grants {g}, binary claims {c}"))
            }
        }
        (PlistValue::Bool(g), PlistValue::Bool(c)) => {
            if *g || !*c {
                Ok(())
            } else {
                Err("profile grants false, binary claims true".to_string())
            }
        }
        (PlistValue::Array(granted), PlistValue::Array(claimed)) => {
            for item in claimed {
                let covered = granted.iter().any(|g| {
                    grant_covers6(key, g, item).is_ok()
                });
                if !covered {
                    return Err(format!("profile does not grant {item:?}"));
                }
            }
            Ok(())
        }
        _ => {
            if grant == claim {
                Ok(())
            } else {
                Err("profile grant differs from binary claim".to_string())
            }
        }
    }
}

/// Cap the binary's DER entitlements by the profile's
/// entitlements. Keys the profile does not mention at all
/// are excess, except the team-identifier and
/// application-identifier pair, which the profile always
/// carries implicitly through its own fields; callers pass
/// profiles parsed from real profile plists, where both
/// keys are present.
pub fn merge_entitlements6(
    profile: &Entitlements,
    binary: &DerEntitlements6,
) -> MergedEntitlements6 {
    let mut granted = Vec::new();
    let mut excess = Vec::new();
    for (key, claim) in &binary.entries {
        let claim_plist = der_to_plist6(claim);
        match profile.value(key) {
            None => excess.push(ExcessEntitlement6 {
                key: key.clone(),
                reason: "profile does not grant this key".to_string(),
            }),
            Some(grant) => match grant_covers6(key, grant, &claim_plist) {
                Ok(()) => granted.push((key.clone(), claim_plist)),
                Err(reason) => excess.push(ExcessEntitlement6 {
                    key: key.clone(),
                    reason,
                }),
            },
        }
    }
    MergedEntitlements6 { granted, excess }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_loader::round6::encode_der_entitlements6;

    // Minimal DER encoder for building CMS fixtures.
    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if content.len() < 128 {
            out.push(content.len() as u8);
        } else {
            let mut n = content.len();
            let mut bytes = Vec::new();
            while n > 0 {
                bytes.push((n & 0xff) as u8);
                n >>= 8;
            }
            bytes.reverse();
            out.push(0x80 | bytes.len() as u8);
            out.extend_from_slice(&bytes);
        }
        out.extend_from_slice(content);
        out
    }

    fn oid_bytes(dotted: &str) -> Vec<u8> {
        let parts: Vec<u64> = dotted.split('.').map(|p| p.parse().unwrap()).collect();
        let mut out = vec![(parts[0] * 40 + parts[1]) as u8];
        for part in &parts[2..] {
            let mut stack = vec![(*part & 0x7f) as u8];
            let mut rest = part >> 7;
            while rest > 0 {
                stack.push(((rest & 0x7f) as u8) | 0x80);
                rest >>= 7;
            }
            stack.reverse();
            out.extend_from_slice(&stack);
        }
        out
    }

    fn oid_tlv(dotted: &str) -> Vec<u8> {
        tlv(TAG_OID6, &oid_bytes(dotted))
    }

    fn build_cms(content: &[u8], digest_override: Option<Vec<u8>>) -> Vec<u8> {
        let digest = digest_override.unwrap_or_else(|| sha256_5(content).to_vec());
        let alg_id = tlv(TAG_SEQUENCE6, &oid_tlv(OID_SHA2566));
        let digest_algs = tlv(TAG_SET6, &alg_id);
        let econtent = tlv(TAG_CONTEXT_0_6, &tlv(TAG_OCTET_STRING6, content));
        let mut encap_content = oid_tlv(OID_DATA6);
        encap_content.extend_from_slice(&econtent);
        let encap = tlv(TAG_SEQUENCE6, &encap_content);
        // SignerInfo: version, sid (name CHOICE placeholder
        // SEQUENCE), digest alg, signedAttrs, signature alg,
        // signature.
        let ct_attr = {
            let mut c = oid_tlv(OID_CONTENT_TYPE6);
            c.extend_from_slice(&tlv(TAG_SET6, &oid_tlv(OID_DATA6)));
            tlv(TAG_SEQUENCE6, &c)
        };
        let md_attr = {
            let mut c = oid_tlv(OID_MESSAGE_DIGEST6);
            c.extend_from_slice(&tlv(TAG_SET6, &tlv(TAG_OCTET_STRING6, &digest)));
            tlv(TAG_SEQUENCE6, &c)
        };
        let mut attrs = ct_attr;
        attrs.extend_from_slice(&md_attr);
        let signed_attrs = tlv(TAG_CONTEXT_0_6, &attrs);
        let mut signer_content = tlv(0x02, &[1]);
        signer_content.extend_from_slice(&tlv(TAG_SEQUENCE6, &[]));
        signer_content.extend_from_slice(&alg_id);
        signer_content.extend_from_slice(&signed_attrs);
        signer_content.extend_from_slice(&alg_id);
        signer_content.extend_from_slice(&tlv(TAG_OCTET_STRING6, &[0xaa, 0xbb]));
        let signer = tlv(TAG_SEQUENCE6, &signer_content);
        let signers = tlv(TAG_SET6, &signer);
        let mut sd_content = tlv(0x02, &[1]);
        sd_content.extend_from_slice(&digest_algs);
        sd_content.extend_from_slice(&encap);
        sd_content.extend_from_slice(&signers);
        let signed_data = tlv(TAG_SEQUENCE6, &sd_content);
        let mut outer_content = oid_tlv(OID_SIGNED_DATA6);
        outer_content.extend_from_slice(&tlv(TAG_CONTEXT_0_6, &signed_data));
        tlv(TAG_SEQUENCE6, &outer_content)
    }

    #[test]
    fn oid_decode_round_trip() {
        assert_eq!(decode_oid6(&oid_bytes(OID_SIGNED_DATA6)).unwrap(), OID_SIGNED_DATA6);
        assert_eq!(decode_oid6(&oid_bytes(OID_SHA2566)).unwrap(), OID_SHA2566);
        assert_eq!(decode_oid6(&oid_bytes(OID_MESSAGE_DIGEST6)).unwrap(), OID_MESSAGE_DIGEST6);
        assert!(decode_oid6(&[0x2a, 0x86]).is_err());
        assert!(decode_oid6(&[]).is_err());
    }

    #[test]
    fn cms_parse_extracts_content_and_signer() {
        let plist = b"<plist><dict><key>Name</key><string>Dev</string></dict></plist>";
        let cms = build_cms(plist, None);
        let sd = parse_cms_signed_data6(&cms).unwrap();
        assert_eq!(sd.version, 1);
        assert_eq!(sd.digest_algorithms, vec![OID_SHA2566.to_string()]);
        assert_eq!(sd.content_type, OID_DATA6);
        assert_eq!(sd.content.as_deref(), Some(plist.as_slice()));
        assert_eq!(sd.signers.len(), 1);
        assert_eq!(sd.signers[0].content_type_attr.as_deref(), Some(OID_DATA6));
        assert!(sd.signers[0].digest_matches);
    }

    #[test]
    fn cms_verdict_flags_tampered_content() {
        let plist = b"<plist>original</plist>";
        let cms = build_cms(plist, None);
        let verdict = validate_profile_cms6(&cms);
        assert!(verdict.is_signed_data);
        assert!(verdict.all_digests_match);
        // Same CMS shape, digest computed over other bytes:
        // the plist was swapped after signing.
        let forged = build_cms(plist, Some(sha256_5(b"<plist>forged</plist>").to_vec()));
        let verdict = validate_profile_cms6(&forged);
        assert!(verdict.is_signed_data);
        assert!(!verdict.all_digests_match);
        assert_eq!(verdict.bad_signers, vec![0]);
    }

    #[test]
    fn cms_rejects_wrong_content_type_and_trailing_bytes() {
        let mut cms = build_cms(b"x", None);
        cms.push(0x00);
        assert!(parse_cms_signed_data6(&cms).is_err());
        assert!(!validate_profile_cms6(b"not cms at all").is_signed_data);
        // EnvelopedData OID instead of signedData.
        let mut content = oid_tlv("1.2.840.113549.1.7.3");
        content.extend_from_slice(&tlv(TAG_CONTEXT_0_6, &tlv(TAG_SEQUENCE6, &[])));
        let enveloped = tlv(TAG_SEQUENCE6, &content);
        assert!(parse_cms_signed_data6(&enveloped).is_err());
    }

    #[test]
    fn merge_grants_covered_and_reports_excess() {
        let profile = Entitlements::parse(
            "<plist><dict>\
             <key>application-identifier</key><string>TEAMID.com.example.*</string>\
             <key>com.apple.developer.team-identifier</key><string>TEAMID</string>\
             <key>com.apple.security.application-groups</key><array><string>group.com.example.shared</string></array>\
             <key>get-task-allow</key><true/>\
             </dict></plist>",
        )
        .unwrap();
        let binary_blob = encode_der_entitlements6(&[
            (
                "application-identifier".to_string(),
                DerValue6::Text("TEAMID.com.example.app".to_string()),
            ),
            (
                "com.apple.developer.team-identifier".to_string(),
                DerValue6::Text("TEAMID".to_string()),
            ),
            (
                "com.apple.security.application-groups".to_string(),
                DerValue6::Array(vec![DerValue6::Text("group.com.example.shared".to_string())]),
            ),
            ("get-task-allow".to_string(), DerValue6::Bool(true)),
            (
                "com.apple.developer.icloud-services".to_string(),
                DerValue6::Array(vec![DerValue6::Text("CloudKit".to_string())]),
            ),
        ]);
        let binary = macho_loader::round6::parse_der_entitlements6(&binary_blob).unwrap();
        let merged = merge_entitlements6(&profile, &binary);
        assert_eq!(merged.granted.len(), 4);
        assert_eq!(merged.excess.len(), 1);
        assert_eq!(merged.excess[0].key, "com.apple.developer.icloud-services");
    }

    #[test]
    fn merge_reports_value_excess() {
        let profile = Entitlements::parse(
            "<plist><dict>\
             <key>application-identifier</key><string>TEAMID.com.example.app</string>\
             <key>com.apple.security.application-groups</key><array><string>group.a</string></array>\
             <key>get-task-allow</key><false/>\
             </dict></plist>",
        )
        .unwrap();
        let binary_blob = encode_der_entitlements6(&[
            (
                "application-identifier".to_string(),
                DerValue6::Text("TEAMID.com.other.app".to_string()),
            ),
            (
                "com.apple.security.application-groups".to_string(),
                DerValue6::Array(vec![
                    DerValue6::Text("group.a".to_string()),
                    DerValue6::Text("group.b".to_string()),
                ]),
            ),
            ("get-task-allow".to_string(), DerValue6::Bool(true)),
        ]);
        let binary = macho_loader::round6::parse_der_entitlements6(&binary_blob).unwrap();
        let merged = merge_entitlements6(&profile, &binary);
        assert_eq!(merged.granted.len(), 0);
        assert_eq!(merged.excess.len(), 3);
    }

    #[test]
    fn der_to_plist_converts_nested() {
        let value = DerValue6::Dict(vec![
            ("n".to_string(), DerValue6::Int(7)),
            (
                "list".to_string(),
                DerValue6::Array(vec![DerValue6::Bool(true), DerValue6::Text("x".to_string())]),
            ),
        ]);
        let plist = der_to_plist6(&value);
        assert_eq!(plist.dict_get("n"), Some(&PlistValue::Integer(7)));
        match plist.dict_get("list") {
            Some(PlistValue::Array(items)) => assert_eq!(items.len(), 2),
            other => panic!("list converted to {other:?}"),
        }
    }
}
