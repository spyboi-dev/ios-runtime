//! App thinning: pick the slices of a universal app that fit
//! one device. A real App Store app ships one binary per device
//! family and architecture plus per-device asset catalogs; the
//! store strips everything the downloading device cannot use.
//! This is the selection step only: given a catalog of slices
//! and a device, it returns the slices that device keeps.
//! No download happens here.

/// Device family a slice targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFamily {
    IPhone,
    IPad,
}

/// CPU slice a binary covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceArch {
    Arm64,
    Arm64e,
}

/// One slice of a thinned app: a binary or asset variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSlice {
    /// Slice identifier, e.g. `iphone-arm64-ios18`.
    pub id: String,
    pub family: DeviceFamily,
    pub arch: SliceArch,
    /// Minimum iOS version the slice needs, (major, minor).
    pub min_ios: (u16, u16),
    /// Bytes the slice occupies.
    pub size_bytes: u64,
}

impl AppSlice {
    pub fn new(id: &str, family: DeviceFamily, arch: SliceArch, min_ios: (u16, u16), size_bytes: u64) -> Self {
        Self {
            id: id.to_string(),
            family,
            arch,
            min_ios,
            size_bytes,
        }
    }
}

/// The device asking for slices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceSpec {
    pub family: DeviceFamily,
    pub arch: SliceArch,
    /// Device iOS version, (major, minor).
    pub ios: (u16, u16),
}

impl DeviceSpec {
    pub fn new(family: DeviceFamily, arch: SliceArch, ios: (u16, u16)) -> Self {
        Self { family, arch, ios }
    }

    /// iPhone, arm64, iOS 18.0: the device the launcher targets.
    pub fn iphone_18() -> Self {
        Self::new(DeviceFamily::IPhone, SliceArch::Arm64, (18, 0))
    }
}

/// A catalog of slices for one app. `select` keeps the slices
/// that match the device family and architecture and whose
/// minimum iOS is no newer than the device's.
#[derive(Debug, Default)]
pub struct ThinningCatalog {
    slices: Vec<AppSlice>,
}

impl ThinningCatalog {
    pub fn new(slices: Vec<AppSlice>) -> Self {
        Self { slices }
    }

    pub fn slices(&self) -> &[AppSlice] {
        &self.slices
    }

    pub fn add(&mut self, slice: AppSlice) {
        self.slices.push(slice);
    }

    pub fn select(&self, device: &DeviceSpec) -> Vec<&AppSlice> {
        self.slices
            .iter()
            .filter(|s| {
                s.family == device.family
                    && s.arch == device.arch
                    && s.min_ios <= device.ios
            })
            .collect()
    }

    /// Bytes the device keeps, and bytes it drops.
    pub fn sizes(&self, device: &DeviceSpec) -> (u64, u64) {
        let kept: u64 = self.select(device).iter().map(|s| s.size_bytes).sum();
        let total: u64 = self.slices.iter().map(|s| s.size_bytes).sum();
        (kept, total - kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> ThinningCatalog {
        let mut slices = Vec::new();
        for i in 0..21 {
            slices.push(AppSlice::new(
                &format!("iphone-arm64-{i}"),
                DeviceFamily::IPhone,
                SliceArch::Arm64,
                (15, 0),
                1024,
            ));
        }
        for i in 0..21 {
            slices.push(AppSlice::new(
                &format!("ipad-arm64e-{i}"),
                DeviceFamily::IPad,
                SliceArch::Arm64e,
                (15, 0),
                2048,
            ));
        }
        ThinningCatalog::new(slices)
    }

    #[test]
    fn iphone_keeps_iphone_slices_only() {
        let catalog = catalog();
        let kept = catalog.select(&DeviceSpec::iphone_18());
        assert_eq!(kept.len(), 21);
        assert!(kept.iter().all(|s| s.family == DeviceFamily::IPhone));
        let (kept_bytes, dropped) = catalog.sizes(&DeviceSpec::iphone_18());
        assert_eq!(kept_bytes, 21 * 1024);
        assert_eq!(dropped, 21 * 2048);
    }

    #[test]
    fn newer_min_ios_is_dropped() {
        let mut catalog = catalog();
        catalog.add(AppSlice::new(
            "iphone-arm64-ios19",
            DeviceFamily::IPhone,
            SliceArch::Arm64,
            (19, 0),
            512,
        ));
        assert_eq!(catalog.select(&DeviceSpec::iphone_18()).len(), 21);
        let device = DeviceSpec::new(DeviceFamily::IPhone, SliceArch::Arm64, (19, 0));
        assert_eq!(catalog.select(&device).len(), 22);
    }

    #[test]
    fn ipad_keeps_ipad_slices_only() {
        let catalog = catalog();
        let device = DeviceSpec::new(DeviceFamily::IPad, SliceArch::Arm64e, (18, 0));
        let kept = catalog.select(&device);
        assert_eq!(kept.len(), 21);
        assert!(kept.iter().all(|s| s.family == DeviceFamily::IPad));
    }
}
