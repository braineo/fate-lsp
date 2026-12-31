#!/bin/sh
# Every test that needs no real language server. Run from the repository root.
set -e
cargo build --release
cargo test --release
python3 -m unittest tests/core_test.py
emacs -Q --batch -L . -l tests/file-ops.el
emacs -Q --batch -L . -l tests/emacs-fake.el
echo "all suites passed"
