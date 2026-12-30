#!/usr/bin/env bash
# Prints the version of the protocol between the server and a bot computer.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
sed -n 's/^pub const PROTO_VERSION: u16 = \([0-9]*\);$/\1/p' crates/uggla-sandbox/src/protocol.rs
