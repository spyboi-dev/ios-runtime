//! Runtime lifecycle, configuration and orchestration.

use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestArchitecture {
    Arm64,
    Arm64e,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostBackend {
    Android,
}

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub guest_arch: GuestArchitecture,
    pub host_backend: HostBackend,
    pub enable_validation: bool,
    pub enable_tracing: bool,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            guest_arch: GuestArchitecture::Arm64,
            host_backend: HostBackend::Android,
            enable_validation: true,
            enable_tracing: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuestApplication {
    pub bundle_id: String,
    pub executable: String,
    pub bundle_path: PathBuf,
}

#[derive(Debug, Clone)]
pub enum RuntimeEvent {
    ApplicationLoaded,
    ApplicationStarted,
    ApplicationExited(i32),
    FrameworkRequested(String),
    UnsupportedSymbol(String),
    GuestException(String),
}

#[derive(Debug)]
pub enum RuntimeError {
    NotInitialized,
    LoadFailed(String),
    LaunchFailed(String),
    Unsupported(String),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInitialized => write!(f, "runtime is not initialized"),
            Self::LoadFailed(m) => write!(f, "load failed: {m}"),
            Self::LaunchFailed(m) => write!(f, "launch failed: {m}"),
            Self::Unsupported(m) => write!(f, "unsupported: {m}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

pub trait Runtime {
    fn initialize(&mut self, config: RuntimeConfig) -> Result<(), RuntimeError>;
    fn load_application(&mut self, app: GuestApplication) -> Result<(), RuntimeError>;
    fn launch(&mut self) -> Result<(), RuntimeError>;
    fn shutdown(&mut self) -> Result<(), RuntimeError>;
}
