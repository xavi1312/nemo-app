#!/usr/bin/env python3
"""Build the NER model package `nemo-ner-<N>.tar.xz` that `nemo model install` installs.

Usage: python3 -I model/ner/package.py --version <N> --out <dir> [--cache <dir>]

The logic is shared with the other model; see model/common/package_lib.py.
"""

import importlib.util
from pathlib import Path

HERE = Path(__file__).resolve().parent

# Run with `python3 -I`, which keeps the script's directory off sys.path, so
# the shared module is loaded by path.
_spec = importlib.util.spec_from_file_location(
    "package_lib", HERE.parent / "common" / "package_lib.py"
)
package_lib = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(package_lib)

if __name__ == "__main__":
    package_lib.main(HERE)
