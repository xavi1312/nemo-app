# OCR model notice

This package contains optical character recognition models that Nemo runs
locally. Nemo does not train or change the models; it only repackages them.

- **Models**: PP-OCRv5 mobile text detection and Latin text recognition, from
  [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR), by the PaddlePaddle
  Authors, licensed under the Apache License 2.0
  (`LICENSE-Apache-2.0-PaddleOCR.txt`).
- **ONNX conversion**: the three files come from the
  [GreatV/oar-ocr](https://github.com/GreatV/oar-ocr) release `v0.3.0`, also
  licensed under the Apache License 2.0 (`LICENSE-Apache-2.0-oar-ocr.txt`):
  - `det.onnx` is
    `https://github.com/GreatV/oar-ocr/releases/download/v0.3.0/pp-ocrv5_mobile_det.onnx`
  - `rec.onnx` is
    `https://github.com/GreatV/oar-ocr/releases/download/v0.3.0/latin_pp-ocrv5_mobile_rec.onnx`
  - `dict.txt` is
    `https://github.com/GreatV/oar-ocr/releases/download/v0.3.0/ppocrv5_latin_dict.txt`
- **Known limitation**: the Latin dictionary does not contain the character `¡`.

`manifest.json` lists the SHA-256 of every file. Nemo checks them when it
installs the package.
