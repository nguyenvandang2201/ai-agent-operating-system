#!/usr/bin/env bash
# Runs a command (usually cargo) with the project's environment: scripts/c.sh cargo test
cd "$(dirname "$0")/.." && . scripts/env.sh && exec "$@"
