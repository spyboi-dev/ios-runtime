//! IPA loader round 14: asset catalog validation with
//! trait-based variant selection, and app extension point
//! matching.
//!
//! An asset catalog ships image sets whose variants are
//! keyed by device traits: idiom (universal, iPhone, iPad,
//! Mac, watch, TV), scale (1x, 2x, 3x), and appearance
//! (any, light, dark). A malformed catalog (a missing app
//! icon size, two variants claiming the same traits, a
//! scale gap at the device's own scale) renders wrong or
//! blank artwork at runtime, so `validate_catalog14`
//! collects every defect before install. `select_variant14`
//! then resolves the variant a device actually receives:
//! exact idiom beats universal, exact scale beats the
//! nearest higher scale, the nearest higher beats the
//! largest lower, and appearance falls back to the
//! unthemed variant. App icon sets must cover every size
//! the platform requests.
//!
//! App extensions declare an extension point identifier
//! and load only where the host supports that point.
//! `match_extensions14` checks each extension against the
//! host: the point must be known and supported, UI points
//! need a principal class, some points require the
//! extension's version to match the host's, the extension
//! bundle identifier must extend the host's, app groups
//! must be shared with the host, and the extension's
//! minimum OS must not exceed the host's deployment
//! target. Every refusal names its reason.

/// Device idiom an asset variant targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Idiom14 {
    Universal,
    IPhone,
    IPad,
    Mac,
    Watch,
    Tv,
}

/// Appearance a variant targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Appearance14 {
    Any,
    Light,
    Dark,
}

/// One image variant inside an asset set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetVariant14 {
    pub filename: String,
    pub idiom: Idiom14,
    /// Scale factor: 1, 2, or 3.
    pub scale: u8,
    pub appearance: Appearance14,
    /// Pixel size of the artwork (width, height).
    pub pixels: (u32, u32),
}

/// One named asset set (an imageset or icon set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetSet14 {
    pub name: String,
    /// True for the app icon set, which must cover every
    /// required icon size.
    pub is_app_icon: bool,
    pub variants: Vec<AssetVariant14>,
}

/// Required app icon pixel sizes (iPhone and iPad,
/// including the 1024 marketing icon).
pub const REQUIRED_ICON_SIZES14: &[(u32, u32)] = &[
    (40, 40),
    (58, 58),
    (60, 60),
    (80, 80),
    (87, 87),
    (120, 120),
    (152, 152),
    (167, 167),
    (180, 180),
    (1024, 1024),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogIssue14 {
    /// Two variants claim the same traits.
    DuplicateVariant {
        set: String,
        idiom: Idiom14,
        scale: u8,
        appearance: Appearance14,
    },
    /// A scale outside 1..=3.
    BadScale { set: String, filename: String, scale: u8 },
    /// A variant with zero pixel size.
    EmptyArtwork { set: String, filename: String },
    /// A filename that does not start with the set name.
    FilenameMismatch { set: String, filename: String },
    /// An app icon set missing a required size.
    MissingIconSize { size: (u32, u32) },
    /// A set with no variants at all.
    EmptySet { set: String },
    /// Two sets share a name.
    DuplicateSet { name: String },
}

/// Validate an asset catalog, collecting every issue.
pub fn validate_catalog14(sets: &[AssetSet14]) -> Vec<CatalogIssue14> {
    let mut issues = Vec::new();
    let mut seen_names: Vec<&str> = Vec::new();
    for set in sets {
        if seen_names.contains(&set.name.as_str()) {
            issues.push(CatalogIssue14::DuplicateSet {
                name: set.name.clone(),
            });
        }
        seen_names.push(set.name.as_str());
        if set.variants.is_empty() {
            issues.push(CatalogIssue14::EmptySet {
                set: set.name.clone(),
            });
            continue;
        }
        // Icon sets key variants by size as well as traits:
        // one size at several scales is normal there.
        let mut seen_traits: Vec<(Idiom14, u8, Appearance14, (u32, u32))> = Vec::new();
        for v in &set.variants {
            let key = if set.is_app_icon {
                (v.idiom, v.scale, v.appearance, v.pixels)
            } else {
                (v.idiom, v.scale, v.appearance, (0, 0))
            };
            if seen_traits.contains(&key) {
                issues.push(CatalogIssue14::DuplicateVariant {
                    set: set.name.clone(),
                    idiom: v.idiom,
                    scale: v.scale,
                    appearance: v.appearance,
                });
            }
            seen_traits.push(key);
            if !(1..=3).contains(&v.scale) {
                issues.push(CatalogIssue14::BadScale {
                    set: set.name.clone(),
                    filename: v.filename.clone(),
                    scale: v.scale,
                });
            }
            if v.pixels.0 == 0 || v.pixels.1 == 0 {
                issues.push(CatalogIssue14::EmptyArtwork {
                    set: set.name.clone(),
                    filename: v.filename.clone(),
                });
            }
            if !v.filename.starts_with(&set.name) {
                issues.push(CatalogIssue14::FilenameMismatch {
                    set: set.name.clone(),
                    filename: v.filename.clone(),
                });
            }
        }
        if set.is_app_icon {
            for &size in REQUIRED_ICON_SIZES14 {
                if !set.variants.iter().any(|v| v.pixels == size) {
                    issues.push(CatalogIssue14::MissingIconSize { size });
                }
            }
        }
    }
    issues
}

/// Traits of the device asking for artwork.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceTraits14 {
    pub idiom: Idiom14,
    pub scale: u8,
    pub appearance: Appearance14,
}

fn scale_rank14(variant_scale: u8, device_scale: u8) -> (u8, u8) {
    // Lower is better: exact first, then nearest higher,
    // then largest lower.
    if variant_scale == device_scale {
        (0, 0)
    } else if variant_scale > device_scale {
        (1, variant_scale - device_scale)
    } else {
        (2, device_scale - variant_scale)
    }
}

/// Select the variant a device receives from a set:
/// exact idiom beats universal (other idioms never
/// match), exact appearance beats `Any`, and scale ranks
/// exact, then nearest higher, then largest lower.
pub fn select_variant14<'a>(
    set: &'a AssetSet14,
    traits: &DeviceTraits14,
) -> Option<&'a AssetVariant14> {
    let mut best: Option<(&AssetVariant14, (u8, u8, (u8, u8)))> = None;
    for v in &set.variants {
        let idiom_rank = if v.idiom == traits.idiom {
            0
        } else if v.idiom == Idiom14::Universal {
            1
        } else {
            continue;
        };
        let appearance_rank = if v.appearance == traits.appearance {
            0
        } else if v.appearance == Appearance14::Any {
            1
        } else {
            continue;
        };
        let rank = (idiom_rank, appearance_rank, scale_rank14(v.scale, traits.scale));
        if best.as_ref().map_or(true, |(_, r)| rank < *r) {
            best = Some((v, rank));
        }
    }
    best.map(|(v, _)| v)
}

/// Properties of a known extension point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtensionPoint14 {
    pub identifier: &'static str,
    /// The point presents UI and needs a principal class.
    pub requires_ui: bool,
    /// The extension version must equal the host version.
    pub version_must_match_host: bool,
}

/// Extension points this runtime recognizes.
pub const EXTENSION_POINTS14: &[ExtensionPoint14] = &[
    ExtensionPoint14 {
        identifier: "com.apple.share-services",
        requires_ui: true,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.widgetkit-extension",
        requires_ui: true,
        version_must_match_host: true,
    },
    ExtensionPoint14 {
        identifier: "com.apple.callkit.call-directory",
        requires_ui: false,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.intents-service",
        requires_ui: false,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.fileprovider-nonui",
        requires_ui: false,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.broadcast-services-upload",
        requires_ui: false,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.message-payload-provider",
        requires_ui: true,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.authentication-services-credential-provider-ui",
        requires_ui: true,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.Safari.content-blocker",
        requires_ui: false,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.quicklook.preview",
        requires_ui: true,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.photo-editing",
        requires_ui: true,
        version_must_match_host: false,
    },
    ExtensionPoint14 {
        identifier: "com.apple.networkextension.packet-tunnel",
        requires_ui: false,
        version_must_match_host: false,
    },
];

/// Look up a known extension point by identifier.
pub fn extension_point14(identifier: &str) -> Option<&'static ExtensionPoint14> {
    EXTENSION_POINTS14
        .iter()
        .find(|p| p.identifier == identifier)
}

/// One app extension as declared in its bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppExtension14 {
    pub bundle_id: String,
    pub point: String,
    pub version: String,
    /// Minimum OS as (major, minor).
    pub min_os: (u32, u32),
    pub principal_class: Option<String>,
    pub app_groups: Vec<String>,
}

/// The host app extensions load into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostApp14 {
    pub bundle_id: String,
    pub version: String,
    /// Deployment target as (major, minor).
    pub deployment_target: (u32, u32),
    /// Extension points the host platform supports.
    pub supported_points: Vec<String>,
    pub app_groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionRefusal14 {
    /// The point identifier is not a known extension point.
    UnknownPoint { point: String },
    /// The host does not support this point.
    UnsupportedPoint { point: String },
    /// A UI point without a principal class.
    MissingPrincipalClass,
    /// The point requires the host's version.
    VersionMismatch { extension: String, host: String },
    /// The extension bundle id does not extend the host's.
    BundleIdOutsideHost { bundle_id: String },
    /// An app group the host does not share.
    UnsharedAppGroup { group: String },
    /// The extension needs a newer OS than the host targets.
    MinOsAboveHost { min_os: (u32, u32) },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionVerdict14 {
    pub bundle_id: String,
    pub loads: bool,
    pub refusals: Vec<ExtensionRefusal14>,
}

/// Match extensions against a host, collecting every
/// refusal per extension.
pub fn match_extensions14(
    host: &HostApp14,
    extensions: &[AppExtension14],
) -> Vec<ExtensionVerdict14> {
    extensions
        .iter()
        .map(|ext| {
            let mut refusals = Vec::new();
            match extension_point14(&ext.point) {
                None => refusals.push(ExtensionRefusal14::UnknownPoint {
                    point: ext.point.clone(),
                }),
                Some(point) => {
                    if !host.supported_points.iter().any(|p| p == &ext.point) {
                        refusals.push(ExtensionRefusal14::UnsupportedPoint {
                            point: ext.point.clone(),
                        });
                    }
                    if point.requires_ui && ext.principal_class.is_none() {
                        refusals.push(ExtensionRefusal14::MissingPrincipalClass);
                    }
                    if point.version_must_match_host && ext.version != host.version {
                        refusals.push(ExtensionRefusal14::VersionMismatch {
                            extension: ext.version.clone(),
                            host: host.version.clone(),
                        });
                    }
                }
            }
            let prefix = format!("{}.", host.bundle_id);
            if !ext.bundle_id.starts_with(&prefix) {
                refusals.push(ExtensionRefusal14::BundleIdOutsideHost {
                    bundle_id: ext.bundle_id.clone(),
                });
            }
            for group in &ext.app_groups {
                if !host.app_groups.contains(group) {
                    refusals.push(ExtensionRefusal14::UnsharedAppGroup {
                        group: group.clone(),
                    });
                }
            }
            if ext.min_os > host.deployment_target {
                refusals.push(ExtensionRefusal14::MinOsAboveHost {
                    min_os: ext.min_os,
                });
            }
            ExtensionVerdict14 {
                bundle_id: ext.bundle_id.clone(),
                loads: refusals.is_empty(),
                refusals,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant14(
        set: &str,
        idiom: Idiom14,
        scale: u8,
        appearance: Appearance14,
        pixels: (u32, u32),
    ) -> AssetVariant14 {
        AssetVariant14 {
            filename: format!("{set}@{}x.png", scale),
            idiom,
            scale,
            appearance,
            pixels,
        }
    }

    #[test]
    fn clean_catalog_passes() {
        let sets = vec![AssetSet14 {
            name: "hero".into(),
            is_app_icon: false,
            variants: vec![
                variant14("hero", Idiom14::Universal, 1, Appearance14::Any, (100, 100)),
                variant14("hero", Idiom14::Universal, 2, Appearance14::Any, (200, 200)),
                variant14("hero", Idiom14::Universal, 3, Appearance14::Any, (300, 300)),
            ],
        }];
        assert!(validate_catalog14(&sets).is_empty());
    }

    #[test]
    fn duplicate_variant_traits_are_flagged() {
        let sets = vec![AssetSet14 {
            name: "hero".into(),
            is_app_icon: false,
            variants: vec![
                variant14("hero", Idiom14::IPhone, 2, Appearance14::Any, (200, 200)),
                variant14("hero", Idiom14::IPhone, 2, Appearance14::Any, (200, 200)),
            ],
        }];
        assert!(validate_catalog14(&sets).contains(&CatalogIssue14::DuplicateVariant {
            set: "hero".into(),
            idiom: Idiom14::IPhone,
            scale: 2,
            appearance: Appearance14::Any,
        }));
    }

    #[test]
    fn bad_scale_and_empty_artwork_are_flagged() {
        let sets = vec![AssetSet14 {
            name: "hero".into(),
            is_app_icon: false,
            variants: vec![variant14("hero", Idiom14::Universal, 4, Appearance14::Any, (0, 10))],
        }];
        let issues = validate_catalog14(&sets);
        assert!(issues.iter().any(|i| matches!(i, CatalogIssue14::BadScale { .. })));
        assert!(issues
            .iter()
            .any(|i| matches!(i, CatalogIssue14::EmptyArtwork { .. })));
    }

    #[test]
    fn missing_icon_sizes_are_flagged() {
        let sets = vec![AssetSet14 {
            name: "AppIcon".into(),
            is_app_icon: true,
            variants: vec![variant14(
                "AppIcon",
                Idiom14::Universal,
                1,
                Appearance14::Any,
                (1024, 1024),
            )],
        }];
        let issues = validate_catalog14(&sets);
        assert!(issues.contains(&CatalogIssue14::MissingIconSize { size: (180, 180) }));
        assert!(!issues.contains(&CatalogIssue14::MissingIconSize { size: (1024, 1024) }));
    }

    #[test]
    fn complete_icon_set_passes() {
        let variants = REQUIRED_ICON_SIZES14
            .iter()
            .enumerate()
            .map(|(i, &size)| AssetVariant14 {
                filename: format!("AppIcon-{i}.png"),
                idiom: Idiom14::Universal,
                scale: 1,
                appearance: Appearance14::Any,
                pixels: size,
            })
            .collect::<Vec<_>>();
        let sets = vec![AssetSet14 {
            name: "AppIcon".into(),
            is_app_icon: true,
            variants,
        }];
        assert!(validate_catalog14(&sets).is_empty());
    }

    #[test]
    fn exact_idiom_beats_universal() {
        let set = AssetSet14 {
            name: "hero".into(),
            is_app_icon: false,
            variants: vec![
                variant14("hero", Idiom14::Universal, 2, Appearance14::Any, (200, 200)),
                variant14("hero", Idiom14::IPhone, 2, Appearance14::Any, (200, 200)),
            ],
        };
        let traits = DeviceTraits14 {
            idiom: Idiom14::IPhone,
            scale: 2,
            appearance: Appearance14::Light,
        };
        assert_eq!(select_variant14(&set, &traits).unwrap().idiom, Idiom14::IPhone);
    }

    #[test]
    fn scale_prefers_exact_then_higher_then_lower() {
        let set = AssetSet14 {
            name: "hero".into(),
            is_app_icon: false,
            variants: vec![
                variant14("hero", Idiom14::Universal, 1, Appearance14::Any, (100, 100)),
                variant14("hero", Idiom14::Universal, 3, Appearance14::Any, (300, 300)),
            ],
        };
        let traits = DeviceTraits14 {
            idiom: Idiom14::IPad,
            scale: 2,
            appearance: Appearance14::Any,
        };
        assert_eq!(select_variant14(&set, &traits).unwrap().scale, 3);
        let traits3 = DeviceTraits14 { scale: 3, ..traits };
        assert_eq!(select_variant14(&set, &traits3).unwrap().scale, 3);
        let set1 = AssetSet14 {
            variants: vec![variant14(
                "hero",
                Idiom14::Universal,
                1,
                Appearance14::Any,
                (100, 100),
            )],
            ..set.clone()
        };
        assert_eq!(select_variant14(&set1, &traits).unwrap().scale, 1);
    }

    #[test]
    fn appearance_falls_back_to_any() {
        let set = AssetSet14 {
            name: "hero".into(),
            is_app_icon: false,
            variants: vec![
                variant14("hero", Idiom14::Universal, 2, Appearance14::Any, (200, 200)),
                variant14("hero", Idiom14::Universal, 2, Appearance14::Light, (200, 200)),
            ],
        };
        let dark = DeviceTraits14 {
            idiom: Idiom14::IPhone,
            scale: 2,
            appearance: Appearance14::Dark,
        };
        assert_eq!(
            select_variant14(&set, &dark).unwrap().appearance,
            Appearance14::Any
        );
        let light = DeviceTraits14 {
            appearance: Appearance14::Light,
            ..dark
        };
        assert_eq!(
            select_variant14(&set, &light).unwrap().appearance,
            Appearance14::Light
        );
    }

    #[test]
    fn foreign_idiom_never_matches() {
        let set = AssetSet14 {
            name: "hero".into(),
            is_app_icon: false,
            variants: vec![variant14("hero", Idiom14::Watch, 2, Appearance14::Any, (200, 200))],
        };
        let traits = DeviceTraits14 {
            idiom: Idiom14::IPhone,
            scale: 2,
            appearance: Appearance14::Any,
        };
        assert!(select_variant14(&set, &traits).is_none());
    }

    fn host14() -> HostApp14 {
        HostApp14 {
            bundle_id: "com.example.app".into(),
            version: "1.2.0".into(),
            deployment_target: (16, 0),
            supported_points: vec![
                "com.apple.share-services".into(),
                "com.apple.widgetkit-extension".into(),
                "com.apple.callkit.call-directory".into(),
            ],
            app_groups: vec!["group.com.example".into()],
        }
    }

    fn extension14(point: &str) -> AppExtension14 {
        AppExtension14 {
            bundle_id: "com.example.app.ext".into(),
            point: point.into(),
            version: "1.2.0".into(),
            min_os: (15, 0),
            principal_class: Some("ExtMain".into()),
            app_groups: vec!["group.com.example".into()],
        }
    }

    #[test]
    fn well_formed_extension_loads() {
        let verdicts = match_extensions14(&host14(), &[extension14("com.apple.share-services")]);
        assert!(verdicts[0].loads);
        assert!(verdicts[0].refusals.is_empty());
    }

    #[test]
    fn unknown_point_is_refused() {
        let verdicts = match_extensions14(&host14(), &[extension14("com.apple.bogus")]);
        assert!(!verdicts[0].loads);
        assert!(verdicts[0].refusals.contains(&ExtensionRefusal14::UnknownPoint {
            point: "com.apple.bogus".into()
        }));
    }

    #[test]
    fn unsupported_point_is_refused() {
        let verdicts =
            match_extensions14(&host14(), &[extension14("com.apple.intents-service")]);
        assert!(verdicts[0]
            .refusals
            .contains(&ExtensionRefusal14::UnsupportedPoint {
                point: "com.apple.intents-service".into()
            }));
    }

    #[test]
    fn ui_point_needs_principal_class() {
        let mut ext = extension14("com.apple.share-services");
        ext.principal_class = None;
        let verdicts = match_extensions14(&host14(), &[ext]);
        assert!(verdicts[0]
            .refusals
            .contains(&ExtensionRefusal14::MissingPrincipalClass));
    }

    #[test]
    fn widget_version_must_match_host() {
        let mut ext = extension14("com.apple.widgetkit-extension");
        ext.version = "1.1.0".into();
        let verdicts = match_extensions14(&host14(), &[ext]);
        assert!(verdicts[0]
            .refusals
            .contains(&ExtensionRefusal14::VersionMismatch {
                extension: "1.1.0".into(),
                host: "1.2.0".into()
            }));
    }

    #[test]
    fn bundle_id_outside_host_is_refused() {
        let mut ext = extension14("com.apple.callkit.call-directory");
        ext.bundle_id = "com.other.ext".into();
        let verdicts = match_extensions14(&host14(), &[ext]);
        assert!(verdicts[0]
            .refusals
            .contains(&ExtensionRefusal14::BundleIdOutsideHost {
                bundle_id: "com.other.ext".into()
            }));
    }

    #[test]
    fn unshared_group_and_newer_os_are_refused() {
        let mut ext = extension14("com.apple.callkit.call-directory");
        ext.app_groups.push("group.secret".into());
        ext.min_os = (17, 0);
        let verdicts = match_extensions14(&host14(), &[ext]);
        assert!(verdicts[0]
            .refusals
            .contains(&ExtensionRefusal14::UnsharedAppGroup {
                group: "group.secret".into()
            }));
        assert!(verdicts[0]
            .refusals
            .contains(&ExtensionRefusal14::MinOsAboveHost { min_os: (17, 0) }));
    }
}
