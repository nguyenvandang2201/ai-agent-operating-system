# Sourced by the other scripts. Everything the project writes outside the repository stays
# under one build directory, and every port is in 26000-26999.
export AO_BUILD="${AO_BUILD:-$HOME/build/agent-os}"
export AO_TOOLS="$AO_BUILD/tools"
export AO_RUN="$AO_BUILD/run"
export CARGO_HOME="$AO_BUILD/cargo"
export CARGO_TARGET_DIR="$AO_BUILD/target"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export TMPDIR="$AO_BUILD/tmp"
export PROTOC="$AO_TOOLS/protoc/bin/protoc"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export PATH="$HOME/.cargo/bin:$AO_TOOLS/pg/bin:$AO_TOOLS/temporal:$AO_TOOLS/nats:$PATH"
mkdir -p "$TMPDIR" "$AO_RUN" "$CARGO_HOME"

export AO_PG_PORT=26432
export AO_NATS_PORT=26422
export AO_NATS_HTTP_PORT=26822
export AO_TEMPORAL_PORT=26233
export AO_TEMPORAL_UI_PORT=26234
export AO_TEMPORAL_HTTP_PORT=26235
export AO_TEMPORAL_METRICS_PORT=26236
export AO_S3_PORT=26900
export AO_DATABASE_URL="postgres://ao:ao@127.0.0.1:$AO_PG_PORT/ao"
export AO_NATS_URL="nats://127.0.0.1:$AO_NATS_PORT"
export AO_TEMPORAL_URL="http://127.0.0.1:$AO_TEMPORAL_PORT"
