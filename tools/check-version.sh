#!/bin/sh
# Fail unless the version is the same wherever it is written, and that of
# the tag $1 (vX.Y.Z) if one is given.
cd "$(dirname "$0")/.." || exit 1
crate=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
header=$(sed -n 's/^;; Version: //p' fate-lsp-mode.el)
program=$(sed -n 's/^(defconst fate-lsp-program-version "\(.*\)"/\1/p' fate-lsp-mode.el)
echo "Cargo.toml $crate, package header $header, fate-lsp-program-version $program, tag ${1:-none}"
[ -n "$crate" ] && [ "$crate" = "$header" ] && [ "$crate" = "$program" ] &&
  { [ -z "$1" ] || [ "$1" = "v$crate" ]; } && exit 0
echo "The versions differ." >&2
exit 1
