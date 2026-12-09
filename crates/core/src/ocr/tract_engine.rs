//! Real [`Engine`] on the pure-Rust `tract`, on every platform and on one
//! thread (the multithreaded matrix multiplication of `tract` needs a
//! feature that `tract-onnx` does not expose).
//!
//! The recognizer is optimized once with a symbolic line width. The detector
//! cannot be: its feature pyramid concatenates upsampled maps, and `tract`
//! cannot prove symbolic sizes equal there, so it gets one plan per input
//! size, kept in a small cache. Input sizes are multiples of 32 with the long
//! side at most 1600, and scanned pages are mostly A4, so a run hits the
//! same plan for every page.
//!
//! Errors from the library are dropped and replaced by fixed [`OcrError`]
//! variants, because their messages could quote the input.

use std::path::Path;
use std::sync::Arc;

use tract_onnx::prelude::*;

use super::pipeline::REC_HEIGHT;
use super::{Engine, OcrError, Output};

/// Detector plans kept at the same time; the oldest one is dropped first.
const MAX_DET_PLANS: usize = 4;

pub(super) struct TractEngine {
    det_model: InferenceModel,
    det_plans: Vec<((usize, usize), Arc<TypedRunnableModel>)>,
    rec: Arc<TypedRunnableModel>,
}

impl TractEngine {
    /// Loads both models.
    pub(super) fn load(det: &Path, rec: &Path) -> Result<Self, OcrError> {
        let det_model = read_model(det)?;
        let mut rec_model = read_model(rec)?;
        let width = rec_model.symbols.sym("W").to_dim();
        rec_model
            .set_input_fact(
                0,
                InferenceFact::dt_shape(
                    f32::datum_type(),
                    tvec![1.to_dim(), 3.to_dim(), (REC_HEIGHT as i64).to_dim(), width],
                ),
            )
            .map_err(|_| OcrError::ModelInputs)?;
        let rec = rec_model
            .into_typed()
            .and_then(|typed| typed.into_optimized())
            .and_then(|typed| typed.into_runnable())
            .map_err(|_| OcrError::ModelLoad)?;
        Ok(Self {
            det_model,
            det_plans: Vec::new(),
            rec,
        })
    }

    /// The detector plan for a `[1, 3, height, width]` input.
    fn det_plan(
        &mut self,
        height: usize,
        width: usize,
    ) -> Result<Arc<TypedRunnableModel>, OcrError> {
        if let Some((_, plan)) = self
            .det_plans
            .iter()
            .find(|(size, _)| *size == (height, width))
        {
            return Ok(Arc::clone(plan));
        }
        let mut model = self.det_model.clone();
        model
            .set_input_fact(
                0,
                InferenceFact::dt_shape(f32::datum_type(), tvec![1, 3, height, width]),
            )
            .map_err(|_| OcrError::ModelInputs)?;
        let plan = model
            .into_typed()
            .and_then(|typed| typed.into_optimized())
            .and_then(|typed| typed.into_runnable())
            .map_err(|_| OcrError::ModelLoad)?;
        if self.det_plans.len() == MAX_DET_PLANS {
            self.det_plans.remove(0);
        }
        self.det_plans.push(((height, width), Arc::clone(&plan)));
        Ok(plan)
    }
}

/// Reads an ONNX model with a single input. `tract` has to ignore the output
/// shapes and intermediate shapes the files declare: they are wrong for
/// dynamic sizes.
fn read_model(path: &Path) -> Result<InferenceModel, OcrError> {
    let model = tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .with_ignore_value_info(true)
        .model_for_path(path)
        .map_err(|_| OcrError::ModelLoad)?;
    if model
        .input_outlets()
        .map_err(|_| OcrError::ModelInputs)?
        .len()
        != 1
    {
        return Err(OcrError::ModelInputs);
    }
    Ok(model)
}

fn run(
    plan: &Arc<TypedRunnableModel>,
    shape: [usize; 4],
    data: Vec<f32>,
) -> Result<Output, OcrError> {
    let input = Tensor::from_shape(&shape, &data).map_err(|_| OcrError::Inference)?;
    let outputs = plan
        .run(tvec![input.into()])
        .map_err(|_| OcrError::Inference)?;
    let first = outputs.first().ok_or(OcrError::ModelOutputs)?;
    let array = first
        .to_plain_array_view::<f32>()
        .map_err(|_| OcrError::ModelOutputs)?;
    // Logical (row-major) order, whatever the layout of the output.
    Ok(Output {
        shape: array.shape().to_vec(),
        data: array.iter().copied().collect(),
    })
}

impl Engine for TractEngine {
    fn run_det(&mut self, height: usize, width: usize, data: Vec<f32>) -> Result<Output, OcrError> {
        let plan = self.det_plan(height, width)?;
        run(&plan, [1, 3, height, width], data)
    }

    fn run_rec(&mut self, width: usize, data: Vec<f32>) -> Result<Output, OcrError> {
        run(&self.rec, [1, 3, REC_HEIGHT as usize, width], data)
    }
}
