#!/bin/sh
# Run cargo / cargo-leptos inside the builder container on the dev VM.
# Usage (on the VM): ~/poposta/deploy/dev/cargo.sh cargo build -p poposta-server
exec docker run --rm --network host \
  -v "$HOME/poposta:/work" \
  -v poposta-cargo-registry:/usr/local/cargo/registry \
  -v poposta-cargo-git:/usr/local/cargo/git \
  -v poposta-target:/work/target \
  -e CARGO_TERM_COLOR=never \
  -w /work poposta-builder "$@"
