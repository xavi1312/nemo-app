//! Real [`Engine`] on the pure-Rust `tract` (macOS Intel, where ONNX Runtime
//! has no prebuilt binaries). It runs the same INT8 model package as `ort`.
//!
//! Errors from the library are dropped and replaced by fixed [`NerError`]
//! variants, because their messages could quote the input.

use std::path::Path;
use std::sync::Arc;

use tract_onnx::prelude::*;
use tract_onnx::tract_hir::internal::DimLike;

use super::{ATTENTION_MASK, Engine, INPUT_IDS, NerError};

/// `tract` plan for the token classification model, specialized to one
/// window of fixed length.
///
/// `tract` runs on one thread here: its multithreaded matrix multiplication
/// needs the `multithread-mm` feature of `tract-linalg`, which `tract-onnx`
/// does not expose and which would need `rayon` as an extra dependency.
pub(crate) struct TractEngine {
    plan: Arc<TypedRunnableModel>,
    /// Position of `input_ids` among the model inputs (`attention_mask` has
    /// the other one).
    ids_position: usize,
    window: usize,
}

impl TractEngine {
    /// Loads and optimizes the model for windows of `window` tokens. Checks
    /// that its inputs are `input_ids` and `attention_mask` and that the
    /// output has `labels` values per token.
    pub(crate) fn load(path: &Path, labels: usize, window: usize) -> Result<Self, NerError> {
        let mut model = tract_onnx::onnx()
            .model_for_path(path)
            .map_err(|_| NerError::SessionCreation)?;
        let names = input_names(&model)?;
        let ids_position = match names.as_slice() {
            [first, second] if first == INPUT_IDS && second == ATTENTION_MASK => 0,
            [first, second] if first == ATTENTION_MASK && second == INPUT_IDS => 1,
            _ => return Err(NerError::ModelInputs),
        };
        for position in 0..2 {
            model
                .set_input_fact(
                    position,
                    InferenceFact::dt_shape(i64::datum_type(), tvec![1, window]),
                )
                .map_err(|_| NerError::SessionCreation)?;
        }
        let typed = model.into_typed().map_err(|_| NerError::SessionCreation)?;
        if typed.outputs.len() != 1 {
            return Err(NerError::ModelOutputs);
        }
        let last = typed
            .output_fact(0)
            .map_err(|_| NerError::ModelOutputs)?
            .shape
            .last()
            .and_then(|dim| dim.to_isize().ok())
            .and_then(|n| usize::try_from(n).ok());
        if last != Some(labels) {
            return Err(NerError::ModelOutputs);
        }
        let plan = typed
            .into_optimized()
            .and_then(TypedModel::into_runnable)
            .map_err(|_| NerError::SessionCreation)?;
        Ok(Self {
            plan,
            ids_position,
            window,
        })
    }
}

/// Names of the model inputs, in input order.
fn input_names(model: &InferenceModel) -> Result<Vec<String>, NerError> {
    model
        .input_outlets()
        .map_err(|_| NerError::ModelInputs)?
        .iter()
        .map(|outlet| model.node(outlet.node).name.clone())
        .map(Ok)
        .collect()
}

impl Engine for TractEngine {
    fn logits(&mut self, ids: &[i64], mask: &[i64]) -> Result<Vec<f32>, NerError> {
        if ids.len() != self.window || mask.len() != self.window {
            return Err(NerError::Inference);
        }
        let tensor = |values: &[i64]| {
            Tensor::from_shape(&[1, self.window], values)
                .map(TValue::from)
                .map_err(|_| NerError::Inference)
        };
        let (ids, mask) = (tensor(ids)?, tensor(mask)?);
        let inputs = if self.ids_position == 0 {
            tvec![ids, mask]
        } else {
            tvec![mask, ids]
        };
        let outputs = self.plan.run(inputs).map_err(|_| NerError::Inference)?;
        let logits = outputs
            .first()
            .ok_or(NerError::Inference)?
            .to_plain_array_view::<f32>()
            .map_err(|_| NerError::Inference)?;
        // Logical (row-major) order, whatever the layout of the output.
        Ok(logits.iter().copied().collect())
    }
}

#[cfg(test)]
mod tests {
    use tract_onnx::pb::tensor_shape_proto::{Dimension, dimension};
    use tract_onnx::pb::{
        AttributeProto, GraphProto, ModelProto, NodeProto, OperatorSetIdProto, TensorProto,
        TensorShapeProto, TypeProto, ValueInfoProto, type_proto,
    };

    use super::super::manifest::tests::TempDir;
    use super::*;

    const INT64: i32 = 7;
    const FLOAT: i32 = 1;
    const ATTRIBUTE_INT: i32 = 2;

    fn value_info(name: &str, elem_type: i32, last: Option<i64>) -> ValueInfoProto {
        let dim = |value| Dimension {
            value: Some(value),
            ..Dimension::default()
        };
        let mut dims = vec![
            dim(dimension::Value::DimParam("batch".into())),
            dim(dimension::Value::DimParam("sequence".into())),
        ];
        if let Some(last) = last {
            dims.push(dim(dimension::Value::DimValue(last)));
        }
        ValueInfoProto {
            name: name.into(),
            r#type: Some(TypeProto {
                value: Some(type_proto::Value::TensorType(type_proto::Tensor {
                    elem_type,
                    shape: Some(TensorShapeProto { dim: dims }),
                })),
                ..TypeProto::default()
            }),
            ..ValueInfoProto::default()
        }
    }

    fn node(op_type: &str, inputs: &[&str], output: &str, attrs: Vec<AttributeProto>) -> NodeProto {
        NodeProto {
            input: inputs.iter().map(|s| (*s).into()).collect(),
            output: vec![output.into()],
            name: output.into(),
            op_type: op_type.into(),
            attribute: attrs,
            ..NodeProto::default()
        }
    }

    fn int_attribute(name: &str, value: i64) -> AttributeProto {
        AttributeProto {
            name: name.into(),
            r#type: ATTRIBUTE_INT,
            i: value,
            ..AttributeProto::default()
        }
    }

    /// Invented model: `logits[0, t] = [id, -id, id * mask]` for each token
    /// `t`. The output is declared with `declared_labels` values per token.
    fn model_bytes(ids: &str, mask: &str, mask_first: bool, declared_labels: i64) -> Vec<u8> {
        use prost::Message;
        let axes = TensorProto {
            name: "axes".into(),
            dims: vec![1],
            data_type: INT64,
            int64_data: vec![2],
            ..TensorProto::default()
        };
        let graph = GraphProto {
            name: "invented".into(),
            node: vec![
                node("Cast", &[ids], "ids_f", vec![int_attribute("to", 1)]),
                node("Cast", &[mask], "mask_f", vec![int_attribute("to", 1)]),
                node("Unsqueeze", &["ids_f", "axes"], "x", vec![]),
                node("Unsqueeze", &["mask_f", "axes"], "m", vec![]),
                node("Neg", &["x"], "neg", vec![]),
                node("Mul", &["x", "m"], "masked", vec![]),
                node(
                    "Concat",
                    &["x", "neg", "masked"],
                    "logits",
                    vec![int_attribute("axis", 2)],
                ),
            ],
            initializer: vec![axes],
            input: if mask_first {
                vec![value_info(mask, INT64, None), value_info(ids, INT64, None)]
            } else {
                vec![value_info(ids, INT64, None), value_info(mask, INT64, None)]
            },
            output: vec![value_info("logits", FLOAT, Some(declared_labels))],
            ..GraphProto::default()
        };
        ModelProto {
            ir_version: 8,
            opset_import: vec![OperatorSetIdProto {
                domain: String::new(),
                version: 13,
            }],
            graph: Some(graph),
            ..ModelProto::default()
        }
        .encode_to_vec()
    }

    fn load(bytes: &[u8], labels: usize) -> Result<TractEngine, NerError> {
        let dir = TempDir::new();
        dir.write("model.onnx", bytes);
        TractEngine::load(&dir.path().join("model.onnx"), labels, 6)
    }

    #[test]
    fn runs_a_window_and_returns_row_major_logits() {
        let mut engine = load(&model_bytes("input_ids", "attention_mask", false, 3), 3).unwrap();
        let logits = engine
            .logits(&[0, 5, 7, 2, 9, 1], &[1, 1, 1, 1, 0, 0])
            .unwrap();
        #[rustfmt::skip]
        let expected = [
            0.0, -0.0, 0.0,
            5.0, -5.0, 5.0,
            7.0, -7.0, 7.0,
            2.0, -2.0, 2.0,
            9.0, -9.0, 0.0,
            1.0, -1.0, 0.0,
        ];
        assert_eq!(logits, expected);
    }

    #[test]
    fn inputs_are_matched_by_name_not_by_position() {
        let mut engine = load(&model_bytes("input_ids", "attention_mask", true, 3), 3).unwrap();
        let logits = engine
            .logits(&[4, 4, 4, 4, 4, 4], &[1, 0, 1, 0, 1, 0])
            .unwrap();
        assert_eq!(&logits[..6], [4.0, -4.0, 4.0, 4.0, -4.0, 0.0]);
    }

    #[test]
    fn wrong_label_count_is_a_model_outputs_error() {
        let error = load(&model_bytes("input_ids", "attention_mask", false, 3), 4)
            .err()
            .unwrap();
        assert!(matches!(error, NerError::ModelOutputs));
    }

    #[test]
    fn other_input_names_are_a_model_inputs_error() {
        let error = load(&model_bytes("tokens", "attention_mask", false, 3), 3)
            .err()
            .unwrap();
        assert!(matches!(error, NerError::ModelInputs));
    }

    #[test]
    fn garbage_is_a_session_creation_error() {
        let error = load(b"not a model", 3).err().unwrap();
        assert!(matches!(error, NerError::SessionCreation));
        assert_eq!(error.to_string(), "cannot create the inference session");
    }

    #[test]
    fn wrong_window_length_is_an_inference_error() {
        let mut engine = load(&model_bytes("input_ids", "attention_mask", false, 3), 3).unwrap();
        let error = engine.logits(&[1, 2], &[1, 1]).unwrap_err();
        assert!(matches!(error, NerError::Inference));
    }
}
