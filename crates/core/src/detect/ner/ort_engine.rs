//! Real [`Engine`] on ONNX Runtime (`ort`).
//!
//! Errors from the library are dropped and replaced by fixed [`NerError`]
//! variants, because their messages could quote the input.

use std::path::Path;
use std::sync::OnceLock;

use ort::logging::LogLevel;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{Tensor, ValueType};

use super::{ATTENTION_MASK, Engine, INPUT_IDS, NerError};

/// The only ONNX Runtime environment of the process (ONNX Runtime allows
/// one). `None` if it could not be created.
static ENVIRONMENT: OnceLock<Option<ort::environment::Environment>> = OnceLock::new();

/// Creates the environment once, with telemetry off, no logger and the
/// minimum log level, so ONNX Runtime never logs anything that could
/// contain values.
fn environment() -> Result<ort::environment::Environment, NerError> {
    ENVIRONMENT
        .get_or_init(|| {
            let environment = ort::init()
                .with_name("nemo")
                .with_telemetry(false)
                .build()
                .ok()?;
            environment.set_log_level(LogLevel::Fatal);
            Some(environment)
        })
        .clone()
        .ok_or(NerError::SessionCreation)
}

/// ONNX Runtime session over the INT8 token classification model.
pub(crate) struct OrtEngine {
    session: Session,
}

impl OrtEngine {
    /// Creates the session (optimization level 3, one intra-op thread per
    /// core) and checks its inputs and, when its shape is known, that the
    /// output has `labels` values per token.
    pub(crate) fn load(path: &Path, labels: usize) -> Result<Self, NerError> {
        let environment = environment()?;
        let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let session = Session::builder(&environment)
            .map_err(|_| NerError::SessionCreation)?
            .with_log_level(LogLevel::Fatal)
            .map_err(|_| NerError::SessionCreation)?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|_| NerError::SessionCreation)?
            .with_intra_threads(threads)
            .map_err(|_| NerError::SessionCreation)?
            .commit_from_file(path)
            .map_err(|_| NerError::SessionCreation)?;
        let mut inputs: Vec<&str> = session.inputs().iter().map(|input| input.name()).collect();
        inputs.sort_unstable();
        if inputs != [ATTENTION_MASK, INPUT_IDS] {
            return Err(NerError::ModelInputs);
        }
        let [output] = session.outputs() else {
            return Err(NerError::ModelOutputs);
        };
        if let ValueType::Tensor { shape, .. } = output.dtype() {
            let known = shape.last().copied().filter(|&n| n > 0);
            if known.is_some_and(|n| usize::try_from(n).ok() != Some(labels)) {
                return Err(NerError::ModelOutputs);
            }
        } else {
            return Err(NerError::ModelOutputs);
        }
        Ok(Self { session })
    }
}

impl Engine for OrtEngine {
    fn logits(&mut self, ids: &[i64], mask: &[i64]) -> Result<Vec<f32>, NerError> {
        let shape = [1usize, ids.len()];
        let ids = Tensor::from_array((shape, ids.to_vec())).map_err(|_| NerError::Inference)?;
        let mask = Tensor::from_array((shape, mask.to_vec())).map_err(|_| NerError::Inference)?;
        let outputs = self
            .session
            .run(ort::inputs![INPUT_IDS => ids, ATTENTION_MASK => mask])
            .map_err(|_| NerError::Inference)?;
        let (_, logits) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|_| NerError::Inference)?;
        Ok(logits.to_vec())
    }
}
