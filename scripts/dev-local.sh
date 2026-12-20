#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

# Local development launcher for Ember Hub against Firebase Auth + Firestore Emulators.
#
# Prerequisites:
#   - Firebase CLI (`firebase`) or Node/npx (`npx -y firebase-tools@latest`) + Java runtime
#   - Rust toolchain (1.99.1) with `wasm32-unknown-unknown` target
#
# Ports, each with its default: EMBER_PORT (3000), EMBER_AUTH_EMULATOR_PORT (9099),
# EMBER_FIRESTORE_EMULATOR_PORT (8080), EMBER_EMULATOR_UI_PORT (4000),
# EMBER_EMULATOR_HUB_PORT (4400), EMBER_EMULATOR_LOGGING_PORT (4500),
# EMBER_FIRESTORE_WEBSOCKET_PORT (9150). The script stops if one is in use.
#
# Usage:
#   ./scripts/dev-local.sh

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HUB_DIR="${ROOT_DIR}/examples/hub"
# shellcheck source=scripts/emulator-lib.sh
source "${ROOT_DIR}/scripts/emulator-lib.sh"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/cargo-target/ember}"
export EMBER_PROJECT_ID="${EMBER_PROJECT_ID:-demo-ember}"
setup_ports 3000
export EMBER_ALLOWED_UIDS="${EMBER_ALLOWED_UIDS:-demo-user-a,demo-user-b}"
export EMBER_LOCAL_DATA_DIR="${EMBER_LOCAL_DATA_DIR:-${ROOT_DIR}/.ember-data}"
export WEAVE_PUBLIC_DIR="${WEAVE_PUBLIC_DIR:-${HUB_DIR}/public}"
export RUST_LOG="${RUST_LOG:-info,ember=debug}"

require_free_ports

if command -v firebase >/dev/null 2>&1; then
  FIREBASE_CMD=(firebase)
elif command -v npx >/dev/null 2>&1; then
  FIREBASE_CMD=(npx -y firebase-tools@latest)
else
  echo "error: neither 'firebase' nor 'npx' found in PATH. Install firebase-tools or Node.js." >&2
  exit 1
fi

mkdir -p "${EMBER_LOCAL_DATA_DIR}"

TMP_DIR=""
EMULATOR_PID=""
HUB_PID=""
cleanup() {
  trap '' HUP INT TERM
  if [[ -n "${HUB_PID}" ]]; then
    echo "Stopping Ember Hub (pid=${HUB_PID})..."
    stop_group "${HUB_PID}"
  fi
  if [[ -n "${EMULATOR_PID}" ]]; then
    echo "Stopping Firebase emulators (pid=${EMULATOR_PID})..."
    stop_group "${EMULATOR_PID}"
  fi
  [[ -z "${TMP_DIR}" ]] || rm -rf "${TMP_DIR}"
}
trap cleanup EXIT
exit_on_signals
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/ember-dev.XXXXXX")"
write_firebase_config "${HUB_DIR}" "${TMP_DIR}"

if [[ -z "${WEAVE_PKG_DIR:-}" ]] && command -v weave >/dev/null 2>&1; then
  echo "Building Ember Hub server and WASM islands via weave-cli..."
  weave build --locked --manifest-path "${HUB_DIR}/Cargo.toml"
  export WEAVE_PKG_DIR="${CARGO_TARGET_DIR}/weave/ember-hub/pkg"
else
  echo "Building Ember Hub server (no 'weave' in PATH: the browser package is not built, see README.md)..."
  (cd "${ROOT_DIR}" && cargo build -p ember-hub)
fi

EMBER_HUB="${CARGO_TARGET_DIR}/debug/ember-hub"
if [[ ! -x "${EMBER_HUB}" ]]; then
  echo "error: built ember-hub binary not found at ${EMBER_HUB}" >&2
  exit 1
fi

# The build takes long: check again.
require_free_ports

echo "Starting Firebase Emulators (project=${EMBER_PROJECT_ID})..."
# Its own process group: Ctrl-C reaches only this script, which then stops it.
set -m
"${FIREBASE_CMD[@]}" emulators:start \
  --only auth,firestore \
  --project "${EMBER_PROJECT_ID}" \
  --config "${FIREBASE_CONFIG_FILE}" \
  </dev/null > >(tee -i "${TMP_DIR}/emulators.log") 2>&1 &
EMULATOR_PID=$!
set +m

wait_for_log "${EMULATOR_PID}" "${TMP_DIR}/emulators.log" "All emulators ready" "Firebase Emulators"

echo "Firebase Emulator UI: http://127.0.0.1:${EMBER_EMULATOR_UI_PORT}"
echo "Starting Ember Hub on http://127.0.0.1:${EMBER_PORT}..."

set -m
(cd "${ROOT_DIR}" && exec "${EMBER_HUB}") </dev/null &
HUB_PID=$!
set +m

while kill -0 "${HUB_PID}" 2>/dev/null; do
  if ! kill -0 "${EMULATOR_PID}" 2>/dev/null; then
    echo "error: the Firebase emulators stopped" >&2
    exit 1
  fi
  sleep 1
done
wait "${HUB_PID}"
