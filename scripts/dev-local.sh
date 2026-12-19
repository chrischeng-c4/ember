#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

# Local development launcher for Ember Hub against Firebase Auth + Firestore Emulators.
#
# Prerequisites:
#   - Firebase CLI (`firebase`) or Node/npx (`npx -y firebase-tools@latest`) + Java runtime
#   - Rust toolchain (1.99.1) with `wasm32-unknown-unknown` target
#
# Usage:
#   ./scripts/dev-local.sh

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HUB_DIR="${ROOT_DIR}/examples/hub"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/cargo-target/ember}"
export EMBER_PROJECT_ID="${EMBER_PROJECT_ID:-demo-ember}"
export FIREBASE_AUTH_EMULATOR_HOST="${FIREBASE_AUTH_EMULATOR_HOST:-127.0.0.1:9099}"
export FIRESTORE_EMULATOR_HOST="${FIRESTORE_EMULATOR_HOST:-127.0.0.1:8080}"
export EMBER_PORT="${EMBER_PORT:-3000}"
export PORT="${EMBER_PORT}"
export EMBER_ALLOWED_UIDS="${EMBER_ALLOWED_UIDS:-demo-user-a,demo-user-b}"
export EMBER_LOCAL_DATA_DIR="${EMBER_LOCAL_DATA_DIR:-${ROOT_DIR}/.ember-data}"
export WEAVE_PUBLIC_DIR="${WEAVE_PUBLIC_DIR:-${HUB_DIR}/public}"
export RUST_LOG="${RUST_LOG:-info,ember=debug}"

if command -v firebase >/dev/null 2>&1; then
  FIREBASE_CMD=(firebase)
elif command -v npx >/dev/null 2>&1; then
  FIREBASE_CMD=(npx -y firebase-tools@latest)
else
  echo "error: neither 'firebase' nor 'npx' found in PATH. Install firebase-tools or Node.js." >&2
  exit 1
fi

mkdir -p "${EMBER_LOCAL_DATA_DIR}"

EMULATOR_PID=""
HUB_PID=""
cleanup() {
  if [[ -n "${HUB_PID}" ]] && kill -0 "${HUB_PID}" 2>/dev/null; then
    echo "Stopping Ember Hub (pid=${HUB_PID})..."
    kill "${HUB_PID}" 2>/dev/null || true
    wait "${HUB_PID}" 2>/dev/null || true
  fi
  if [[ -n "${EMULATOR_PID}" ]] && kill -0 "${EMULATOR_PID}" 2>/dev/null; then
    echo "Stopping Firebase emulators (pid=${EMULATOR_PID})..."
    kill "${EMULATOR_PID}" 2>/dev/null || true
    wait "${EMULATOR_PID}" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

wait_for_port() {
  local host="$1"
  local port="$2"
  local name="$3"
  local retries="${4:-60}"
  for _ in $(seq 1 "${retries}"); do
    if (echo >/dev/tcp/"${host}"/"${port}") 2>/dev/null; then
      echo "${name} is ready on ${host}:${port}"
      return 0
    fi
    sleep 1
  done
  echo "error: timed out waiting for ${name} on ${host}:${port}" >&2
  return 1
}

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

echo "Starting Firebase Emulators (project=${EMBER_PROJECT_ID})..."
"${FIREBASE_CMD[@]}" emulators:start \
  --only auth,firestore \
  --project "${EMBER_PROJECT_ID}" \
  --config "${HUB_DIR}/firebase.json" &
EMULATOR_PID=$!

wait_for_port "127.0.0.1" "9099" "Firebase Auth Emulator"
wait_for_port "127.0.0.1" "8080" "Firestore Emulator"

echo "Firebase Emulator UI: http://127.0.0.1:4000"
echo "Starting Ember Hub on http://127.0.0.1:${EMBER_PORT}..."

(cd "${ROOT_DIR}" && exec "${EMBER_HUB}") &
HUB_PID=$!
wait "${HUB_PID}"
