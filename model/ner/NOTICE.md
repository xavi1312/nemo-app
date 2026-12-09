# NER model notice

This package contains a named-entity recognition model that Nemo runs locally.
Nemo does not train or change the model; it only repackages it.

- **Model**: [Davlan/xlm-roberta-base-ner-hrl](https://huggingface.co/Davlan/xlm-roberta-base-ner-hrl),
  by David Ifeoluwa Adelani, licensed under the Academic Free License v3.0
  (`LICENSE-AFL-3.0.txt`).
- **Base model**: XLM-RoBERTa base, by Facebook AI, licensed under the MIT
  License (`LICENSE-MIT-XLM-RoBERTa.txt`).
- **ONNX export and INT8 quantization**: `model.onnx` is
  `onnx/model_quantized.onnx` and `tokenizer.json` is `tokenizer.json` from
  [tjruesch/xlm-roberta-base-ner-hrl-onnx](https://huggingface.co/tjruesch/xlm-roberta-base-ner-hrl-onnx)
  at revision `c460d3b8fedc898fed4e6f4b879cb67ad4fb04f9`, published under the
  MIT License.

`manifest.json` lists the SHA-256 of every file. Nemo checks them when it
installs the package.
