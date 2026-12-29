#!/bin/sh
set -eu
version=$(awk '/^name = "wasm-bindgen"$/ {getline; gsub(/"/,"",$3); print $3}' Cargo.lock)
echo "$version" | grep -Eq '^0\.[0-9]+\.[0-9]+$'
cargo install wasm-bindgen-cli --version "=$version" --locked
