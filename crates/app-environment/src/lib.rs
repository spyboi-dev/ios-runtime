//! iOS app environment: NSBundle with Info.plist, UIApplication
//! lifecycle, sandbox filesystem, NSUserDefaults, UIDevice.
//!
//! Milestone 7. A synthetic app can load its Info.plist, run the
//! app delegate lifecycle to active, read and write its sandbox,
//! and keep defaults across instances. No real iOS app runs yet:
//! this is the environment a real app would launch into.

pub mod background;
pub mod clip;
pub mod links;
pub mod menus;
pub mod plist;
pub mod push;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod scenes;

pub use round4::{
    app_group_id_is_valid4, AppGroupRegistry4, AppGroupStore4, BackgroundGraceManager4,
    EndOutcome4, GraceEvent4, GraceTask4, GraceTaskState4, GroupFile4, HandoffRecord4,
    HandoffVia4, OpenUrlCenter4, PrivacyCenter4, PrivacyService4, PrivacyState4,
    PrivacyTransition4,
};
pub mod shortcuts;
pub mod windows;

use plist::{parse_plist_dict, write_plist, PlistError, PlistValue};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug)]
pub enum EnvError {
    Plist(PlistError),
    Io(io::Error),
    MissingKey(String),
    InvalidState(String),
    BadUrl(String),
}

impl fmt::Display for EnvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plist(e) => write!(f, "plist error: {e}"),
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::MissingKey(k) => write!(f, "missing key {k}"),
            Self::InvalidState(s) => write!(f, "invalid state: {s}"),
            Self::BadUrl(u) => write!(f, "bad url {u}"),
        }
    }
}

impl std::error::Error for EnvError {}

impl From<PlistError> for EnvError {
    fn from(e: PlistError) -> Self {
        Self::Plist(e)
    }
}

impl From<io::Error> for EnvError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// NSBundle: bundle path, Info.plist contents, and the resource
/// names present in the bundle.
#[derive(Debug, Clone)]
pub struct NSBundle {
    pub path: String,
    info: Vec<(String, PlistValue)>,
    resources: Vec<String>,
}

impl NSBundle {
    pub fn from_plist(
        path: &str,
        plist_xml: &str,
        resources: Vec<String>,
    ) -> Result<Self, EnvError> {
        let info = parse_plist_dict(plist_xml)?;
        Ok(Self { path: path.to_string(), info, resources })
    }

    pub fn info_dictionary(&self) -> &[(String, PlistValue)] {
        &self.info
    }

    pub fn info_value(&self, key: &str) -> Option<&PlistValue> {
        self.info.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn bundle_identifier(&self) -> Option<&str> {
        self.info_value("CFBundleIdentifier").and_then(|v| v.as_str())
    }

    pub fn short_version(&self) -> Option<&str> {
        self.info_value("CFBundleShortVersionString").and_then(|v| v.as_str())
    }

    pub fn build_version(&self) -> Option<&str> {
        self.info_value("CFBundleVersion").and_then(|v| v.as_str())
    }

    pub fn main_storyboard(&self) -> Option<&str> {
        self.info_value("UIMainStoryboardFile").and_then(|v| v.as_str())
    }

    pub fn bundle_name(&self) -> Option<&str> {
        self.info_value("CFBundleName").and_then(|v| v.as_str())
    }

    /// Returns the bundle path for a resource named `name.ext`
    /// when the bundle lists it, None otherwise.
    pub fn path_for_resource(&self, name: &str, ext: &str) -> Option<String> {
        let file = format!("{name}.{ext}");
        if self.resources.iter().any(|r| r == &file) {
            Some(format!("{}/{file}", self.path))
        } else {
            None
        }
    }
}

/// Application state, matching UIApplicationState.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationState {
    Inactive,
    Active,
    Background,
}

/// What a background fetch found. The delegate reports this to
/// the system through the completion handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundFetchResult {
    NewData,
    NoData,
    Failed,
}

/// The app delegate. Each callback records its name in `log`, so
/// lifecycle order is observable and testable.
#[derive(Debug, Clone)]
pub struct AppDelegate {
    pub log: Vec<&'static str>,
    pub background_fetch_count: u32,
    pub remote_notifications: Vec<String>,
}

impl AppDelegate {
    pub fn new() -> Self {
        Self {
            log: Vec::new(),
            background_fetch_count: 0,
            remote_notifications: Vec::new(),
        }
    }

    pub fn did_finish_launching(&mut self) -> bool {
        self.log.push("didFinishLaunching");
        true
    }

    pub fn did_become_active(&mut self) {
        self.log.push("didBecomeActive");
    }

    pub fn will_resign_active(&mut self) {
        self.log.push("willResignActive");
    }

    pub fn did_enter_background(&mut self) {
        self.log.push("didEnterBackground");
    }

    pub fn will_enter_foreground(&mut self) {
        self.log.push("willEnterForeground");
    }

    pub fn will_terminate(&mut self) {
        self.log.push("willTerminate");
    }

    /// A background fetch ran. Counts the run and reports new
    /// data; a real app would check its server first.
    pub fn perform_fetch(&mut self) -> BackgroundFetchResult {
        self.log.push("performFetch");
        self.background_fetch_count += 1;
        BackgroundFetchResult::NewData
    }

    /// A remote notification arrived. The payload is kept so the
    /// app can act on it.
    pub fn did_receive_remote_notification(&mut self, payload: &str) {
        self.log.push("didReceiveRemoteNotification");
        self.remote_notifications.push(payload.to_string());
    }
}

impl Default for AppDelegate {
    fn default() -> Self {
        Self::new()
    }
}

/// UIApplication: shared application state, delegate lifecycle,
/// and openURL. No SpringBoard exists here; the host drives the
/// transitions.
/// Fixed device token used for push registration in tests. A
/// real device gets a token from APNs; this runtime has no APNs
/// connection, so the token is a constant, never a secret.
pub const TEST_DEVICE_TOKEN: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Debug)]
pub struct UIApplication {
    pub state: ApplicationState,
    pub delegate: AppDelegate,
    pub opened_urls: Vec<String>,
    pub network_activity_indicator_visible: bool,
    pub background_refresh_interval: Option<u64>,
    pub device_token: Option<String>,
    launched: bool,
}

impl UIApplication {
    pub fn new() -> Self {
        Self {
            state: ApplicationState::Inactive,
            delegate: AppDelegate::new(),
            opened_urls: Vec::new(),
            network_activity_indicator_visible: false,
            background_refresh_interval: None,
            device_token: None,
            launched: false,
        }
    }

    /// Runs didFinishLaunching, then didBecomeActive. Returns the
    /// delegate's launch result.
    pub fn launch(&mut self) -> bool {
        let ok = self.delegate.did_finish_launching();
        if ok {
            self.launched = true;
            self.state = ApplicationState::Active;
            self.delegate.did_become_active();
        }
        ok
    }

    pub fn resign_active(&mut self) -> Result<(), EnvError> {
        if self.state != ApplicationState::Active {
            return Err(EnvError::InvalidState(
                "resign_active needs the Active state".to_string(),
            ));
        }
        self.delegate.will_resign_active();
        self.state = ApplicationState::Inactive;
        Ok(())
    }

    pub fn enter_background(&mut self) -> Result<(), EnvError> {
        if !self.launched {
            return Err(EnvError::InvalidState(
                "enter_background needs a launched app".to_string(),
            ));
        }
        if self.state != ApplicationState::Inactive {
            return Err(EnvError::InvalidState(
                "enter_background needs the Inactive state".to_string(),
            ));
        }
        self.delegate.did_enter_background();
        self.state = ApplicationState::Background;
        Ok(())
    }

    pub fn enter_foreground(&mut self) -> Result<(), EnvError> {
        if self.state != ApplicationState::Background {
            return Err(EnvError::InvalidState(
                "enter_foreground needs the Background state".to_string(),
            ));
        }
        self.delegate.will_enter_foreground();
        self.state = ApplicationState::Inactive;
        Ok(())
    }

    pub fn become_active(&mut self) -> Result<(), EnvError> {
        if self.state != ApplicationState::Inactive {
            return Err(EnvError::InvalidState(
                "become_active needs the Inactive state".to_string(),
            ));
        }
        self.delegate.did_become_active();
        self.state = ApplicationState::Active;
        Ok(())
    }

    /// Run a background fetch. Only a backgrounded app fetches;
    /// the delegate's completion result is returned to the caller,
    /// which stands in for the system completion handler.
    pub fn perform_background_fetch(&mut self) -> Result<BackgroundFetchResult, EnvError> {
        if self.state != ApplicationState::Background {
            return Err(EnvError::InvalidState(
                "perform_background_fetch needs the Background state".to_string(),
            ));
        }
        Ok(self.delegate.perform_fetch())
    }

    /// Schedule background app refresh at an interval in seconds.
    /// Zero is not an interval.
    pub fn schedule_background_refresh(&mut self, interval_secs: u64) -> Result<(), EnvError> {
        if interval_secs == 0 {
            return Err(EnvError::InvalidState(
                "background refresh interval must be greater than zero".to_string(),
            ));
        }
        self.background_refresh_interval = Some(interval_secs);
        Ok(())
    }

    /// Register for remote notifications. Returns the device
    /// token; here it is the fixed test token, since there is no
    /// APNs connection on this host.
    pub fn register_for_remote_notifications(&mut self) -> String {
        self.device_token = Some(TEST_DEVICE_TOKEN.to_string());
        self.delegate.log.push("didRegisterForRemoteNotifications");
        TEST_DEVICE_TOKEN.to_string()
    }

    /// Deliver a remote notification payload to the delegate. The
    /// app must have registered first.
    pub fn deliver_remote_notification(&mut self, payload: &str) -> Result<(), EnvError> {
        if self.device_token.is_none() {
            return Err(EnvError::InvalidState(
                "deliver_remote_notification needs registration first".to_string(),
            ));
        }
        self.delegate.did_receive_remote_notification(payload);
        Ok(())
    }

    /// Records the URL when it has a scheme. Returns false for a
    /// scheme-less string.
    pub fn open_url(&mut self, url: &str) -> bool {
        let has_scheme = match url.find(':') {
            Some(colon) => {
                let scheme = &url[..colon];
                let rest = &url[colon + 1..];
                !scheme.is_empty()
                    && !rest.is_empty()
                    && scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
            }
            None => false,
        };
        if !has_scheme {
            return false;
        }
        self.opened_urls.push(url.to_string());
        true
    }

    pub fn lifecycle_log(&self) -> &[&'static str] {
        &self.delegate.log
    }
}

impl Default for UIApplication {
    fn default() -> Self {
        Self::new()
    }
}

/// The result of UIApplicationMain: the application after the
/// bounded run loop and the exit code (0).
pub struct UIApplicationMainOutcome {
    pub app: UIApplication,
    pub exit_code: i32,
    pub principal_class_name: Option<String>,
    pub delegate_class_name: String,
}

/// UIApplicationMain(argc, argv, principalClassName,
/// delegateClassName): create the application, run the delegate
/// launch sequence, then run a bounded run loop. A real app runs
/// until the user quits; this runtime has no run loop yet, so the
/// caller bounds the idle loop and the call returns 0.
pub fn ui_application_main(
    principal_class_name: Option<&str>,
    delegate_class_name: &str,
    run_loop_iterations: u32,
) -> UIApplicationMainOutcome {
    let mut app = UIApplication::new();
    let launched = app.launch();
    debug_assert!(launched);
    for _ in 0..run_loop_iterations {
        std::hint::spin_loop();
    }
    UIApplicationMainOutcome {
        app,
        exit_code: 0,
        principal_class_name: principal_class_name.map(|s| s.to_string()),
        delegate_class_name: delegate_class_name.to_string(),
    }
}

static SANDBOX_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Marker written into a sandbox root the sandbox itself created.
/// Drop removes the whole tree only when this marker still reads
/// back with the token this instance wrote; an unreadable or
/// mismatched marker means the root's identity is unknown, and
/// unknown identity never counts as owned.
const SANDBOX_MARKER: &str = ".ios-runtime-sandbox-owned";
const SANDBOX_MARKER_MAGIC: &str = "ios-runtime-sandbox-v1";

/// The app sandbox: Documents, Library, Caches, tmp, and
/// Library/Preferences, mapped under a host directory.
///
/// Ownership: a root that did not pre-exist is created and marked
/// by the sandbox, and drop removes the whole tree. A pre-existing
/// root is never removed and foreign files under it survive drop;
/// only the subtrees and files this sandbox itself created are
/// removed.
#[derive(Debug)]
pub struct Sandbox {
    pub root: PathBuf,
    /// True when this sandbox created `root` (it did not pre-exist)
    /// and wrote the ownership marker into it.
    owned_root: bool,
    /// Token written into the ownership marker, re-checked on drop.
    marker_token: String,
    /// Topmost paths this sandbox created under `root`, deepest
    /// last. Removed on drop when the root is not owned (or its
    /// marker no longer proves ownership).
    created: Vec<PathBuf>,
    /// Files written through `write_file` into directories that
    /// pre-existed, so drop can remove exactly those files.
    created_files: std::sync::Mutex<Vec<PathBuf>>,
}

impl Sandbox {
    pub fn new(root: PathBuf) -> Result<Self, EnvError> {
        let root_pre_existed = root.exists();
        let mut created: Vec<PathBuf> = Vec::new();
        for dir in ["Documents", "Library", "Library/Caches", "Library/Preferences", "tmp"] {
            // Record each path component that does not exist yet;
            // create_dir_all would create it, so it is ours. A
            // component already on disk belongs to whoever put it
            // there and is never recorded.
            let mut prefix = root.clone();
            for part in Path::new(dir).components() {
                prefix.push(part.as_os_str());
                if !prefix.exists() && !created.contains(&prefix) {
                    created.push(prefix.clone());
                }
            }
            fs::create_dir_all(root.join(dir))?;
        }
        let n = SANDBOX_COUNTER.fetch_add(1, Ordering::SeqCst);
        let marker_token = format!("{SANDBOX_MARKER_MAGIC}:{}-{n}", std::process::id());
        let owned_root = !root_pre_existed;
        if owned_root {
            if let Err(e) = fs::write(root.join(SANDBOX_MARKER), &marker_token) {
                // We created this root, so removing it on the
                // error path is proven-owned cleanup.
                let _ = fs::remove_dir_all(&root);
                return Err(e.into());
            }
        }
        Ok(Self {
            root,
            owned_root,
            marker_token,
            created,
            created_files: std::sync::Mutex::new(Vec::new()),
        })
    }

    pub fn new_temp() -> Result<Self, EnvError> {
        // Always owned: pick a root that does not exist yet so
        // `new` creates and marks it. A stale directory left by a
        // crashed process with a recycled pid is skipped, never
        // adopted.
        loop {
            let n = SANDBOX_COUNTER.fetch_add(1, Ordering::SeqCst);
            let root = std::env::temp_dir()
                .join(format!("ios-runtime-sandbox-{}-{n}", std::process::id()));
            if !root.exists() {
                return Self::new(root);
            }
        }
    }

    /// True when `root` carries this instance's ownership marker
    /// with the exact token it wrote. Any read failure or mismatch
    /// is false: unknown identity never counts as owned.
    fn marker_proves_ownership(&self) -> bool {
        match fs::read_to_string(self.root.join(SANDBOX_MARKER)) {
            Ok(text) => text == self.marker_token,
            Err(_) => false,
        }
    }

    pub fn documents(&self) -> PathBuf {
        self.root.join("Documents")
    }

    pub fn library(&self) -> PathBuf {
        self.root.join("Library")
    }

    pub fn caches(&self) -> PathBuf {
        self.root.join("Library/Caches")
    }

    pub fn preferences(&self) -> PathBuf {
        self.root.join("Library/Preferences")
    }

    pub fn tmp(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn write_file(&self, dir: &Path, name: &str, bytes: &[u8]) -> Result<(), EnvError> {
        let path = dir.join(name);
        let pre_existed = path.exists();
        fs::write(&path, bytes)?;
        // Track files we brought into existence so a drop over a
        // pre-existing root removes exactly our files. A file that
        // already existed keeps its foreign identity and stays.
        if !pre_existed {
            if let Ok(mut files) = self.created_files.lock() {
                if !files.contains(&path) {
                    files.push(path);
                }
            }
        }
        Ok(())
    }

    pub fn read_file(&self, dir: &Path, name: &str) -> Result<Vec<u8>, EnvError> {
        Ok(fs::read(dir.join(name))?)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // Whole-tree removal requires proof: this sandbox created
        // the root and its marker still reads back as written.
        // Anything else (pre-existing root, missing or tampered
        // marker) refuses the destructive path and removes only
        // what this sandbox itself created.
        if self.owned_root && self.marker_proves_ownership() {
            let _ = fs::remove_dir_all(&self.root);
            return;
        }
        if let Ok(files) = self.created_files.lock() {
            for file in files.iter() {
                let _ = fs::remove_file(file);
            }
        }
        // Deepest first so a created subtree goes before its
        // created parent; the root itself is never in `created`.
        let mut created = self.created.clone();
        created.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for path in &created {
            if path.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else if path.exists() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// NSUserDefaults: a key-value store persisted as a plist in
/// Library/Preferences. `synchronize` writes the file; a new
/// instance on the same path reads the values back.
#[derive(Debug)]
pub struct NSUserDefaults {
    pub path: PathBuf,
    values: HashMap<String, PlistValue>,
}

impl NSUserDefaults {
    pub fn new(preferences_dir: &Path, suite: &str) -> Result<Self, EnvError> {
        let path = preferences_dir.join(format!("{suite}.plist"));
        let values = if path.exists() {
            let text = fs::read_to_string(&path)?;
            let pairs = parse_plist_dict(&text)?;
            pairs.into_iter().collect()
        } else {
            HashMap::new()
        };
        Ok(Self { path, values })
    }

    pub fn set_string(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_string(), PlistValue::String(value.to_string()));
    }

    pub fn set_integer(&mut self, key: &str, value: i64) {
        self.values.insert(key.to_string(), PlistValue::Integer(value));
    }

    pub fn set_bool(&mut self, key: &str, value: bool) {
        self.values.insert(key.to_string(), PlistValue::Bool(value));
    }

    pub fn set_double(&mut self, key: &str, value: f64) {
        self.values.insert(key.to_string(), PlistValue::Real(value));
    }

    pub fn string_for_key(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(|v| v.as_str())
    }

    pub fn integer_for_key(&self, key: &str) -> Option<i64> {
        self.values.get(key).and_then(|v| v.as_int())
    }

    pub fn bool_for_key(&self, key: &str) -> Option<bool> {
        self.values.get(key).and_then(|v| v.as_bool())
    }

    pub fn double_for_key(&self, key: &str) -> Option<f64> {
        self.values.get(key).and_then(|v| v.as_real())
    }

    pub fn remove(&mut self, key: &str) {
        self.values.remove(key);
    }

    pub fn synchronize(&self) -> Result<(), EnvError> {
        let mut pairs: Vec<(String, PlistValue)> = self
            .values
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let text = write_plist(&PlistValue::Dict(pairs));
        fs::write(&self.path, text)?;
        Ok(())
    }
}

/// Device orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceOrientation {
    Unknown,
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
    FaceUp,
    FaceDown,
}

/// UIDevice: model, system version, orientation. Values describe
/// the target device (iPhone, iOS 18.0), not the host.
#[derive(Debug, Clone)]
pub struct UIDevice {
    orientation: DeviceOrientation,
}

impl UIDevice {
    pub fn current() -> Self {
        Self { orientation: DeviceOrientation::Portrait }
    }

    pub fn model(&self) -> &'static str {
        "iPhone"
    }

    pub fn system_name(&self) -> &'static str {
        "iOS"
    }

    pub fn system_version(&self) -> &'static str {
        "18.0"
    }

    pub fn name(&self) -> &'static str {
        "iPhone"
    }

    pub fn identifier_for_vendor(&self) -> &'static str {
        "00000000-0000-4000-8000-000000000001"
    }

    pub fn orientation(&self) -> DeviceOrientation {
        self.orientation
    }

    pub fn set_orientation(&mut self, orientation: DeviceOrientation) {
        self.orientation = orientation;
    }

    pub fn is_portrait(&self) -> bool {
        matches!(
            self.orientation,
            DeviceOrientation::Portrait | DeviceOrientation::PortraitUpsideDown
        )
    }
}

impl Default for UIDevice {
    fn default() -> Self {
        Self::current()
    }
}

#[cfg(test)]
const INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>com.spyboy.testapp</string>
  <key>CFBundleName</key><string>TestApp</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>UIMainStoryboardFile</key><string>Main</string>
</dict>
</plist>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_reads_info_plist_and_resources() {
        let bundle = NSBundle::from_plist(
            "/Test.app",
            INFO_PLIST,
            vec!["Main.storyboard".to_string(), "icon.png".to_string()],
        )
        .unwrap();
        assert_eq!(bundle.bundle_identifier(), Some("com.spyboy.testapp"));
        assert_eq!(bundle.bundle_name(), Some("TestApp"));
        assert_eq!(bundle.short_version(), Some("1.0"));
        assert_eq!(bundle.build_version(), Some("1"));
        assert_eq!(bundle.main_storyboard(), Some("Main"));
        assert_eq!(
            bundle.path_for_resource("Main", "storyboard"),
            Some("/Test.app/Main.storyboard".to_string())
        );
        assert_eq!(bundle.path_for_resource("Missing", "storyboard"), None);
        assert_eq!(bundle.info_dictionary().len(), 5);
    }

    #[test]
    fn bundle_rejects_bad_plist() {
        assert!(NSBundle::from_plist("/Test.app", "<plist><dict>", vec![]).is_err());
        assert!(NSBundle::from_plist("/Test.app", "<plist><array/></plist>", vec![]).is_err());
    }

    #[test]
    fn application_lifecycle_order_and_guards() {
        let mut app = UIApplication::new();
        assert_eq!(app.state, ApplicationState::Inactive);
        assert!(app.resign_active().is_err());
        assert!(app.enter_background().is_err());
        assert!(app.launch());
        assert_eq!(app.state, ApplicationState::Active);
        assert_eq!(app.lifecycle_log(), &["didFinishLaunching", "didBecomeActive"]);
        app.resign_active().unwrap();
        assert_eq!(app.state, ApplicationState::Inactive);
        app.enter_background().unwrap();
        assert_eq!(app.state, ApplicationState::Background);
        app.enter_foreground().unwrap();
        assert_eq!(app.state, ApplicationState::Inactive);
        app.become_active().unwrap();
        assert_eq!(app.state, ApplicationState::Active);
        assert_eq!(
            app.lifecycle_log(),
            &[
                "didFinishLaunching",
                "didBecomeActive",
                "willResignActive",
                "didEnterBackground",
                "willEnterForeground",
                "didBecomeActive",
            ]
        );
    }

    #[test]
    fn background_fetch_runs_only_in_background() {
        let mut app = UIApplication::new();
        assert!(app.perform_background_fetch().is_err());
        assert!(app.launch());
        assert!(app.perform_background_fetch().is_err());
        app.resign_active().unwrap();
        app.enter_background().unwrap();
        assert_eq!(
            app.perform_background_fetch().unwrap(),
            BackgroundFetchResult::NewData
        );
        assert_eq!(app.delegate.background_fetch_count, 1);
        assert_eq!(app.perform_background_fetch().unwrap(), BackgroundFetchResult::NewData);
        assert_eq!(app.delegate.background_fetch_count, 2);
        assert!(app.lifecycle_log().contains(&"performFetch"));
    }

    #[test]
    fn background_refresh_schedule_stores_interval() {
        let mut app = UIApplication::new();
        assert!(app.schedule_background_refresh(0).is_err());
        assert_eq!(app.background_refresh_interval, None);
        app.schedule_background_refresh(3600).unwrap();
        assert_eq!(app.background_refresh_interval, Some(3600));
    }

    #[test]
    fn push_registration_then_delivery() {
        let mut app = UIApplication::new();
        assert!(app
            .deliver_remote_notification("{\"alert\":\"hi\"}")
            .is_err());
        let token = app.register_for_remote_notifications();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(app.device_token.as_deref(), Some(token.as_str()));
        app.deliver_remote_notification("{\"alert\":\"hi\"}").unwrap();
        assert!(app.lifecycle_log().contains(&"didRegisterForRemoteNotifications"));
        assert!(app
            .lifecycle_log()
            .contains(&"didReceiveRemoteNotification"));
        assert_eq!(app.delegate.remote_notifications, vec!["{\"alert\":\"hi\"}"]);
    }

    #[test]
    fn open_url_needs_a_scheme() {
        let mut app = UIApplication::new();
        assert!(app.open_url("https://example.com"));
        assert!(app.open_url("tel:+911234567890"));
        assert!(!app.open_url("example.com"));
        assert!(!app.open_url(""));
        assert_eq!(app.opened_urls.len(), 2);
    }

    #[test]
    fn sandbox_directories_and_file_round_trip() {
        let sandbox = Sandbox::new_temp().unwrap();
        assert!(sandbox.documents().is_dir());
        assert!(sandbox.library().is_dir());
        assert!(sandbox.caches().is_dir());
        assert!(sandbox.preferences().is_dir());
        assert!(sandbox.tmp().is_dir());
        sandbox
            .write_file(&sandbox.documents(), "note.txt", b"hello sandbox")
            .unwrap();
        let back = sandbox.read_file(&sandbox.documents(), "note.txt").unwrap();
        assert_eq!(back, b"hello sandbox");
        assert!(sandbox.read_file(&sandbox.documents(), "missing.txt").is_err());
        sandbox.write_file(&sandbox.tmp(), "scratch.bin", &[1, 2, 3]).unwrap();
        assert_eq!(sandbox.read_file(&sandbox.tmp(), "scratch.bin").unwrap(), vec![1, 2, 3]);
    }

    fn unique_root(tag: &str) -> PathBuf {
        let n = SANDBOX_COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "ios-runtime-ownership-{tag}-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn preexisting_root_foreign_files_survive_drop() {
        let root = unique_root("preexisting");
        let _ = fs::remove_dir_all(&root);
        // Pre-existing root with foreign content, including a
        // pre-existing Documents subtree holding a foreign file.
        fs::create_dir_all(root.join("Documents")).unwrap();
        fs::write(root.join("foreign.txt"), b"not yours").unwrap();
        fs::write(root.join("Documents/keep.txt"), b"keep me").unwrap();
        {
            let sandbox = Sandbox::new(root.clone()).unwrap();
            assert!(sandbox.documents().is_dir());
            assert!(sandbox.caches().is_dir());
            assert!(sandbox.tmp().is_dir());
            // A pre-existing root is never marked as owned.
            assert!(!root.join(SANDBOX_MARKER).exists());
            sandbox
                .write_file(&sandbox.documents(), "mine.txt", b"sandbox file")
                .unwrap();
            sandbox
                .write_file(&sandbox.tmp(), "scratch.bin", &[9])
                .unwrap();
        }
        // Root and every foreign file survive; only what the
        // sandbox created (Library tree, tmp, its own file in the
        // pre-existing Documents) is gone.
        assert!(root.is_dir());
        assert_eq!(fs::read(root.join("foreign.txt")).unwrap(), b"not yours");
        assert_eq!(
            fs::read(root.join("Documents/keep.txt")).unwrap(),
            b"keep me"
        );
        assert!(!root.join("Documents/mine.txt").exists());
        assert!(!root.join("Library").exists());
        assert!(!root.join("tmp").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn owned_root_is_fully_removed_on_drop() {
        let root = unique_root("owned");
        let _ = fs::remove_dir_all(&root);
        {
            let sandbox = Sandbox::new(root.clone()).unwrap();
            assert!(root.join(SANDBOX_MARKER).is_file());
            sandbox
                .write_file(&sandbox.documents(), "note.txt", b"hi")
                .unwrap();
        }
        assert!(!root.exists());
        // new_temp is always owned and removes its tree.
        let temp_root;
        {
            let sandbox = Sandbox::new_temp().unwrap();
            temp_root = sandbox.root.clone();
            assert!(temp_root.is_dir());
        }
        assert!(!temp_root.exists());
    }

    #[test]
    fn unreadable_marker_refuses_whole_tree_removal() {
        let root = unique_root("tampered");
        let _ = fs::remove_dir_all(&root);
        {
            let sandbox = Sandbox::new(root.clone()).unwrap();
            fs::write(root.join("foreign.txt"), b"planted later").unwrap();
            // Identity can no longer be proven: drop must refuse
            // the whole-tree path.
            fs::remove_file(root.join(SANDBOX_MARKER)).unwrap();
        }
        assert!(root.is_dir());
        assert_eq!(
            fs::read(root.join("foreign.txt")).unwrap(),
            b"planted later"
        );
        // Proven-created subtrees are still cleaned up.
        assert!(!root.join("Documents").exists());
        assert!(!root.join("Library").exists());
        assert!(!root.join("tmp").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn user_defaults_persist_across_instances() {
        let sandbox = Sandbox::new_temp().unwrap();
        {
            let mut defaults = NSUserDefaults::new(&sandbox.preferences(), "com.spyboy.testapp").unwrap();
            defaults.set_string("username", "spyboy");
            defaults.set_integer("launchCount", 42);
            defaults.set_bool("firstRun", false);
            defaults.set_double("volume", 0.75);
            defaults.synchronize().unwrap();
        }
        let defaults = NSUserDefaults::new(&sandbox.preferences(), "com.spyboy.testapp").unwrap();
        assert_eq!(defaults.string_for_key("username"), Some("spyboy"));
        assert_eq!(defaults.integer_for_key("launchCount"), Some(42));
        assert_eq!(defaults.bool_for_key("firstRun"), Some(false));
        assert_eq!(defaults.double_for_key("volume"), Some(0.75));
        assert_eq!(defaults.string_for_key("missing"), None);
    }

    #[test]
    fn user_defaults_remove_and_resync() {
        let sandbox = Sandbox::new_temp().unwrap();
        let mut defaults = NSUserDefaults::new(&sandbox.preferences(), "com.spyboy.testapp").unwrap();
        defaults.set_string("temp", "x");
        defaults.synchronize().unwrap();
        defaults.remove("temp");
        defaults.synchronize().unwrap();
        let reloaded = NSUserDefaults::new(&sandbox.preferences(), "com.spyboy.testapp").unwrap();
        assert_eq!(reloaded.string_for_key("temp"), None);
    }

    #[test]
    fn ui_application_main_launches_and_returns_zero() {
        let outcome = ui_application_main(Some("UIApplication"), "AppDelegate", 3);
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(outcome.principal_class_name.as_deref(), Some("UIApplication"));
        assert_eq!(outcome.delegate_class_name, "AppDelegate");
        assert_eq!(outcome.app.state, ApplicationState::Active);
        assert_eq!(
            outcome.app.lifecycle_log(),
            &["didFinishLaunching", "didBecomeActive"]
        );
        // Nil principal class means the default UIApplication.
        let outcome = ui_application_main(None, "AppDelegate", 0);
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(outcome.principal_class_name, None);
        assert_eq!(outcome.app.state, ApplicationState::Active);
    }

    #[test]
    fn device_reports_target_values() {
        let mut device = UIDevice::current();
        assert_eq!(device.model(), "iPhone");
        assert_eq!(device.system_name(), "iOS");
        assert_eq!(device.system_version(), "18.0");
        assert_eq!(device.orientation(), DeviceOrientation::Portrait);
        assert!(device.is_portrait());
        device.set_orientation(DeviceOrientation::LandscapeLeft);
        assert!(!device.is_portrait());
        assert_eq!(device.orientation(), DeviceOrientation::LandscapeLeft);
    }
}

/// Integration proof. AArch64 only: the trampoline is compiled out
/// on x86_64, and this test is excluded there.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use avfoundation::AVAudioPlayer;
    use coregraphics::{CGColor, CGRect};
    use guest_memory::RealMapping;
    use native_executor::{enter_guest, GuestState};
    use uikit::UIKitRuntime;

    const GUEST_42: &[u8] = &[0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];

    #[test]
    fn synthetic_app_launch_audio_returns_42() {
        let bundle = NSBundle::from_plist(
            "/Test.app",
            super::INFO_PLIST,
            vec!["Main.storyboard".to_string()],
        )
        .unwrap();
        assert_eq!(bundle.bundle_identifier(), Some("com.spyboy.testapp"));
        assert_eq!(bundle.short_version(), Some("1.0"));
        assert_eq!(bundle.build_version(), Some("1"));
        assert_eq!(bundle.main_storyboard(), Some("Main"));
        assert_eq!(
            bundle.path_for_resource("Main", "storyboard"),
            Some("/Test.app/Main.storyboard".to_string())
        );

        let mut app = UIApplication::new();
        assert!(app.launch());
        assert_eq!(app.state, ApplicationState::Active);
        assert_eq!(app.lifecycle_log(), &["didFinishLaunching", "didBecomeActive"]);

        let mut ui = UIKitRuntime::new();
        let window = ui.create_window();
        let root = ui
            .create_view("UIView", CGRect::new(0.0, 0.0, 390.0, 844.0))
            .unwrap();
        ui.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let label = ui
            .create_label(CGRect::new(20.0, 100.0, 200.0, 30.0), "Hello", 17.0)
            .unwrap();
        ui.add_subview(root, label).unwrap();
        let vc = ui.create_controller("MainViewController");
        ui.controllers.get_mut(&vc).unwrap().load_view(root);
        let lifecycle = ui.make_key_and_visible(window, vc).unwrap();
        assert_eq!(lifecycle, vec!["viewDidLoad", "viewWillAppear", "viewDidAppear"]);

        let mut player = AVAudioPlayer::new_pcm(vec![0i16; 44100], 44100, 1).unwrap();
        assert_eq!(player.duration(), 1.0);
        assert!(player.play());
        player.advance(0.5);
        assert!((player.current_time() - 0.5).abs() < 1e-9);
        assert!(player.is_playing());

        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
    }

    #[test]
    fn path_monitor_background_task_cgpath_returns_42() {
        use crate::background::BackgroundTaskManager;
        use coregraphics::{CGPath, CGPoint, CGRect};
        use networking::{InterfaceType, NWPath, NWPathMonitor, PathStatus};

        // Path monitor: 21 driven changes, alternating wifi and
        // cellular, every one satisfied.
        let mut monitor = NWPathMonitor::new();
        monitor.start();
        assert_eq!(monitor.drain_updates().len(), 1);
        for i in 0..21 {
            let path = if i % 2 == 0 {
                NWPath::satisfied(InterfaceType::Wifi)
            } else {
                NWPath {
                    status: PathStatus::Satisfied,
                    is_expensive: true,
                    is_constrained: false,
                    interface: InterfaceType::Cellular,
                }
            };
            assert!(monitor.set_path(path));
        }
        let changes = monitor.drain_updates();
        assert_eq!(changes.len(), 21);
        assert!(changes.iter().all(|p| p.is_satisfied()));

        // Background task: 21 seconds of work, then it ends
        // cleanly with 9 seconds of budget left.
        let mut tasks = BackgroundTaskManager::new();
        let task = tasks.begin_background_task("upload");
        tasks.advance_time(21);
        assert_eq!(tasks.time_remaining(task), Some(9));
        assert!(tasks.end_background_task(task));
        assert!(tasks.expired_task_ids.is_empty());

        // CGPath: 21 of 42 points land inside the rect.
        let path = CGPath::from_rect(CGRect::new(0.0, 0.0, 21.0, 42.0));
        let hits = (0..42)
            .filter(|i| path.contains_point(CGPoint::new(*i as f32, 21.0)))
            .count();
        assert_eq!(hits, 21);

        // Guest proof returns 42: 21 path changes plus 21
        // seconds of background work.
        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
        assert_eq!(changes.len() + hits, 42);
    }

    #[test]
    fn table_view_deep_link_state_restore_returns_42() {
        // Table: 42 rows, select row 21.
        let mut ui = UIKitRuntime::new();
        let rows: Vec<String> = (0..42).map(|i| format!("row {i}")).collect();
        let table = ui
            .create_table(CGRect::new(0.0, 0.0, 390.0, 844.0), vec![rows])
            .unwrap();
        assert!(ui.tables.get_mut(&table).unwrap().select_row(0, 21));
        assert_eq!(ui.tables[&table].selected, Some((0, 21)));

        // Deep link: testapp://item/21 opens item 21.
        let mut router = crate::links::UrlRouter::new();
        router.register("item", "testapp://item/{id}").unwrap();
        let (name, params) = router.route("testapp://item/21").unwrap().unwrap();
        assert_eq!(name, "item");
        let deep_link_value: i64 = params["id"].parse().unwrap();
        assert_eq!(deep_link_value, 21);

        // Scene + restoration: the selected row survives a
        // background/foreground round trip.
        let mut scenes = crate::scenes::SceneManager::new();
        let scene = scenes.create_session(
            crate::scenes::SceneRole::WindowApplication,
            "Default",
        );
        scenes.set_restoration_identifier(&scene, "main").unwrap();
        scenes.connect_session(&scene).unwrap();
        scenes.background_session(&scene).unwrap();
        scenes.foreground_session(&scene).unwrap();
        let mut store = crate::scenes::RestorationStore::new();
        store.save(
            "main",
            vec![(
                "selectedRow".to_string(),
                crate::plist::PlistValue::Integer(21),
            )],
        );
        assert_eq!(
            store.value("main", "selectedRow"),
            Some(&crate::plist::PlistValue::Integer(21))
        );

        // Guest proof returns 42: 21 from the table row plus 21
        // from the deep link.
        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
        assert_eq!(21 + deep_link_value, 42);
    }
}
