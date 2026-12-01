//! CoreML round 3: model packages, a mock Neural Engine,
//! model conversion, and model deployment.
//!
//! Milestone 43. A real `.mlmodel` is a protobuf bundle with
//! metadata, a model, and a compiled artifact; a real Neural
//! Engine is silicon. This module keeps the package shape
//! without pretending to be either: a package is metadata plus
//! one of the models this crate already runs (linear or the
//! two-layer network), the Neural Engine compiles that model
//! through the same `compiled()` path and records the compile,
//! conversion re-emits a package in canonical form, and
//! deployment tracks versions and download progress. The
//! predictions are the real models' predictions; the engine,
//! conversion, and deployment are mocks, and the docs say so.

use super::{CompiledModel, MLError, MLModel, MLNeuralNetwork};
use std::collections::HashMap;

/// The metadata a model package carries: name, version,
/// author, and what goes in and out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MLModelDescription {
    pub name: String,
    pub version: String,
    pub author: String,
    pub input_description: String,
    pub output_description: String,
    pub input_size: usize,
    pub output_size: usize,
}

impl MLModelDescription {
    pub fn new(name: &str, version: &str) -> Self {
        Self {
            name: name.to_string(),
            version: version.to_string(),
            author: String::new(),
            input_description: String::new(),
            output_description: String::new(),
            input_size: 0,
            output_size: 0,
        }
    }
}

/// The model inside a package: linear or neural.
#[derive(Debug, Clone, PartialEq)]
pub enum PackageKind {
    Linear(MLModel),
    Neural(MLNeuralNetwork),
}

/// A model package: description plus a runnable model.
#[derive(Debug, Clone, PartialEq)]
pub struct MLModelPackage {
    pub description: MLModelDescription,
    pub kind: PackageKind,
}

impl MLModelPackage {
    /// Parse a package file. Metadata lines first, then the
    /// model body in the same text format `MLModel::from_text`
    /// and `MLNeuralNetwork::from_text` read:
    ///
    /// ```text
    /// name: Adder
    /// version: 1
    /// author: test
    /// input: 2 numbers
    /// output: 1 number
    /// model: linear
    /// weights: 2.0 1.0
    /// bias: 0.0
    /// ```
    pub fn from_text(text: &str) -> Result<Self, MLError> {
        let mut name = None;
        let mut version = None;
        let mut author = String::new();
        let mut input_description = String::new();
        let mut output_description = String::new();
        let mut model_lines: Vec<&str> = Vec::new();
        let mut model_kind = None;
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once(':').ok_or_else(|| {
                MLError::InvalidModel(format!("line {} has no ':'", index + 1))
            })?;
            let value = value.trim();
            match key.trim() {
                "name" => name = Some(value.to_string()),
                "version" => version = Some(value.to_string()),
                "author" => author = value.to_string(),
                "input" => input_description = value.to_string(),
                "output" => output_description = value.to_string(),
                "model" => {
                    model_kind = Some(value.to_string());
                    model_lines.push(raw);
                }
                _ => model_lines.push(raw),
            }
        }
        let name = name.ok_or_else(|| MLError::InvalidModel("package has no name".to_string()))?;
        let version = version
            .ok_or_else(|| MLError::InvalidModel("package has no version".to_string()))?;
        let kind_name = model_kind
            .ok_or_else(|| MLError::InvalidModel("package has no model line".to_string()))?;
        let model_text = model_lines.join("\n");
        let (kind, input_size, output_size) = match kind_name.as_str() {
            "linear" => {
                let model = MLModel::from_text(&model_text)?;
                let input_size = model.weights.len();
                (PackageKind::Linear(model), input_size, 1)
            }
            "neural" => {
                let net = MLNeuralNetwork::from_text(&model_text)?;
                let (input_size, output_size) = (net.input_size, net.output_size);
                (PackageKind::Neural(net), input_size, output_size)
            }
            other => return Err(MLError::UnsupportedLayer(other.to_string())),
        };
        Ok(Self {
            description: MLModelDescription {
                name,
                version,
                author,
                input_description,
                output_description,
                input_size,
                output_size,
            },
            kind,
        })
    }

    /// Predict through the packaged model. A linear model
    /// returns one value; a neural network returns one per
    /// output unit.
    pub fn predict(&self, input: &[f64]) -> Result<Vec<f64>, MLError> {
        match &self.kind {
            PackageKind::Linear(model) => Ok(vec![model.predict(input)?]),
            PackageKind::Neural(net) => net.predict(input),
        }
    }

    /// Compile the packaged model through the same `compiled()`
    /// path the bare models use.
    pub fn compiled(&self) -> CompiledModel {
        match &self.kind {
            PackageKind::Linear(model) => model.compiled(),
            PackageKind::Neural(net) => net.compiled(),
        }
    }

    /// Re-emit the package in canonical form: metadata lines,
    /// then the model body with weights in fixed order.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("name: {}\n", self.description.name));
        out.push_str(&format!("version: {}\n", self.description.version));
        if !self.description.author.is_empty() {
            out.push_str(&format!("author: {}\n", self.description.author));
        }
        if !self.description.input_description.is_empty() {
            out.push_str(&format!("input: {}\n", self.description.input_description));
        }
        if !self.description.output_description.is_empty() {
            out.push_str(&format!("output: {}\n", self.description.output_description));
        }
        match &self.kind {
            PackageKind::Linear(model) => {
                out.push_str("model: linear\n");
                let weights: Vec<String> =
                    model.weights.iter().map(|w| format!("{w}")).collect();
                out.push_str(&format!("weights: {}\n", weights.join(" ")));
                out.push_str(&format!("bias: {}\n", model.bias));
            }
            PackageKind::Neural(net) => {
                out.push_str("model: neural\n");
                let rows: Vec<String> = net
                    .hidden_weights
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|w| format!("{w}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .collect();
                out.push_str(&format!("hidden_weights: {}\n", rows.join("; ")));
                let bias: Vec<String> =
                    net.hidden_bias.iter().map(|b| format!("{b}")).collect();
                out.push_str(&format!("hidden_bias: {}\n", bias.join(" ")));
                let rows: Vec<String> = net
                    .output_weights
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|w| format!("{w}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .collect();
                out.push_str(&format!("output_weights: {}\n", rows.join("; ")));
                let bias: Vec<String> =
                    net.output_bias.iter().map(|b| format!("{b}")).collect();
                out.push_str(&format!("output_bias: {}\n", bias.join(" ")));
            }
        }
        out
    }
}

/// A mock Neural Engine. It has no silicon behind it: `compile`
/// runs the package through the real `compiled()` path and
/// records the compile, and `execute` runs the compiled
/// model's real prediction. `available` is true because the
/// mock is always present; a real engine would report the
/// device's ANE.
#[derive(Debug)]
pub struct NeuralEngine {
    pub available: bool,
    pub compute_units: u32,
    compile_log: Vec<String>,
}

impl NeuralEngine {
    pub fn new() -> Self {
        Self {
            available: true,
            compute_units: 16,
            compile_log: Vec::new(),
        }
    }

    /// True when the mock engine is present, which it always is.
    pub fn is_available(&self) -> bool {
        self.available
    }

    /// Compile a package for the engine. Records the model
    /// name in the compile log.
    pub fn compile(&mut self, package: &MLModelPackage) -> Result<CompiledModel, MLError> {
        if !self.available {
            return Err(MLError::InvalidModel(
                "Neural Engine is not available".to_string(),
            ));
        }
        self.compile_log
            .push(format!("compiled {}", package.description.name));
        Ok(package.compiled())
    }

    /// Run a compiled model on the engine.
    pub fn execute(&self, compiled: &CompiledModel, input: &[f64]) -> Result<Vec<f64>, MLError> {
        compiled.predict(input)
    }

    /// Model names compiled so far, in order.
    pub fn compile_log(&self) -> &[String] {
        &self.compile_log
    }
}

impl Default for NeuralEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// One step of a model conversion, recorded in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionStep {
    pub name: String,
    pub detail: String,
}

/// The result of converting a package: the canonical text and
/// the steps taken to get there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversion {
    pub package_text: String,
    pub steps: Vec<ConversionStep>,
}

/// A mock model converter. It parses a package, validates its
/// dimensions, and re-emits it in canonical form. It converts
/// text to text; it does not read `.mlmodel` protobufs and does
/// not quantize weights.
#[derive(Debug, Default)]
pub struct MLModelConverter;

impl MLModelConverter {
    pub fn new() -> Self {
        Self
    }

    /// Convert a package text into canonical form, recording
    /// each step.
    pub fn convert_from_text(&self, text: &str) -> Result<Conversion, MLError> {
        let package = MLModelPackage::from_text(text)?;
        let mut steps = Vec::new();
        steps.push(ConversionStep {
            name: "parsed".to_string(),
            detail: format!("model {}", package.description.name),
        });
        steps.push(ConversionStep {
            name: "validated".to_string(),
            detail: format!(
                "input {} output {}",
                package.description.input_size, package.description.output_size
            ),
        });
        let package_text = package.to_text();
        steps.push(ConversionStep {
            name: "converted".to_string(),
            detail: format!("{} bytes", package_text.len()),
        });
        Ok(Conversion {
            package_text,
            steps,
        })
    }
}

/// One deployed model version: version string, status, and
/// download progress from 0.0 to 1.0.
#[derive(Debug, Clone, PartialEq)]
pub struct Deployment {
    pub version: String,
    pub status: DeploymentStatus,
    pub progress: f64,
}

/// The deployment states a mock download moves through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeploymentStatus {
    Downloading,
    Deployed,
}

/// A mock model deployment store. `deploy` marks a version
/// deployed at once; `begin_download` plus `advance_download`
/// model a download in steps, the way an on-demand model
/// arrives. Nothing is fetched over the network.
#[derive(Debug, Default)]
pub struct ModelDeployment {
    deployments: HashMap<String, Deployment>,
}

impl ModelDeployment {
    pub fn new() -> Self {
        Self::default()
    }

    /// Deploy a version at once, fully downloaded.
    pub fn deploy(&mut self, version: &str) -> Deployment {
        let deployment = Deployment {
            version: version.to_string(),
            status: DeploymentStatus::Deployed,
            progress: 1.0,
        };
        self.deployments
            .insert(version.to_string(), deployment.clone());
        deployment
    }

    /// Start a download for a version, at 0 progress.
    pub fn begin_download(&mut self, version: &str) -> Deployment {
        let deployment = Deployment {
            version: version.to_string(),
            status: DeploymentStatus::Downloading,
            progress: 0.0,
        };
        self.deployments
            .insert(version.to_string(), deployment.clone());
        deployment
    }

    /// Advance a download by `step` (0.0 to 1.0). Reaching 1.0
    /// marks the version deployed. Returns the new progress.
    pub fn advance_download(&mut self, version: &str, step: f64) -> Result<f64, MLError> {
        let deployment = self.deployments.get_mut(version).ok_or_else(|| {
            MLError::InvalidModel(format!("no deployment for version {version}"))
        })?;
        if deployment.status == DeploymentStatus::Deployed {
            return Ok(1.0);
        }
        deployment.progress = (deployment.progress + step).min(1.0);
        if deployment.progress >= 1.0 {
            deployment.status = DeploymentStatus::Deployed;
        }
        Ok(deployment.progress)
    }

    /// Look a deployment up by version.
    pub fn deployment(&self, version: &str) -> Option<&Deployment> {
        self.deployments.get(version)
    }

    /// True when the version is fully deployed.
    pub fn is_deployed(&self, version: &str) -> bool {
        self.deployments
            .get(version)
            .map(|d| d.status == DeploymentStatus::Deployed)
            .unwrap_or(false)
    }

    /// Deployed versions, in no particular order.
    pub fn deployed_versions(&self) -> Vec<&str> {
        self.deployments
            .values()
            .filter(|d| d.status == DeploymentStatus::Deployed)
            .map(|d| d.version.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINEAR_PACKAGE: &str = "name: Doubler\nversion: 1\nauthor: test\ninput: 1 number\noutput: 1 number\nmodel: linear\nweights: 2.0\nbias: 0.0\n";

    const NEURAL_PACKAGE: &str = "name: Identity2\nversion: 2\nmodel: neural\nhidden_weights: 1.0 0.0; 0.0 1.0\nhidden_bias: 0.0 0.0\noutput_weights: 1.0 0.0; 0.0 1.0\noutput_bias: 0.0 0.0\n";

    #[test]
    fn package_parses_metadata_and_predicts() {
        let package = MLModelPackage::from_text(LINEAR_PACKAGE).unwrap();
        assert_eq!(package.description.name, "Doubler");
        assert_eq!(package.description.version, "1");
        assert_eq!(package.description.author, "test");
        assert_eq!(package.description.input_size, 1);
        assert_eq!(package.description.output_size, 1);
        assert_eq!(package.predict(&[21.0]).unwrap(), vec![42.0]);
        assert!(package.predict(&[1.0, 2.0]).is_err());
    }

    #[test]
    fn neural_package_predicts_through_the_network() {
        let package = MLModelPackage::from_text(NEURAL_PACKAGE).unwrap();
        assert_eq!(package.description.input_size, 2);
        assert_eq!(package.description.output_size, 2);
        assert_eq!(package.predict(&[21.0, 0.0]).unwrap(), vec![21.0, 0.0]);
        // The canonical form parses back to the same package.
        let again = MLModelPackage::from_text(&package.to_text()).unwrap();
        assert_eq!(again, package);
    }

    #[test]
    fn package_without_name_or_model_is_rejected() {
        assert!(MLModelPackage::from_text("version: 1\nmodel: linear\nweights: 1.0\nbias: 0.0\n").is_err());
        assert!(MLModelPackage::from_text("name: X\nversion: 1\nweights: 1.0\nbias: 0.0\n").is_err());
        assert!(matches!(
            MLModelPackage::from_text("name: X\nversion: 1\nmodel: tree\nweights: 1.0\n"),
            Err(MLError::UnsupportedLayer(_))
        ));
    }

    #[test]
    fn neural_engine_compiles_and_executes() {
        let package = MLModelPackage::from_text(LINEAR_PACKAGE).unwrap();
        let mut engine = NeuralEngine::new();
        assert!(engine.is_available());
        let compiled = engine.compile(&package).unwrap();
        assert!(compiled.compiled);
        assert_eq!(compiled.input_size, 1);
        assert_eq!(engine.execute(&compiled, &[21.0]).unwrap(), vec![42.0]);
        assert_eq!(engine.compile_log(), &["compiled Doubler".to_string()]);
    }

    #[test]
    fn converter_re_emits_canonical_text() {
        let converter = MLModelConverter::new();
        let conversion = converter.convert_from_text(LINEAR_PACKAGE).unwrap();
        assert_eq!(conversion.steps.len(), 3);
        assert_eq!(conversion.steps[0].name, "parsed");
        assert_eq!(conversion.steps[1].name, "validated");
        assert_eq!(conversion.steps[2].name, "converted");
        let package = MLModelPackage::from_text(&conversion.package_text).unwrap();
        assert_eq!(package.predict(&[21.0]).unwrap(), vec![42.0]);
        assert!(converter.convert_from_text("not a package").is_err());
    }

    #[test]
    fn deployment_tracks_versions_and_progress() {
        let mut store = ModelDeployment::new();
        store.deploy("1");
        assert!(store.is_deployed("1"));
        assert_eq!(store.deployed_versions(), vec!["1"]);
        store.begin_download("2");
        assert!(!store.is_deployed("2"));
        assert_eq!(store.advance_download("2", 0.5).unwrap(), 0.5);
        assert_eq!(store.advance_download("2", 0.5).unwrap(), 1.0);
        assert!(store.is_deployed("2"));
        assert_eq!(store.advance_download("2", 0.5).unwrap(), 1.0);
        assert!(store.advance_download("missing", 0.5).is_err());
        assert!(store.deployment("missing").is_none());
    }
}
