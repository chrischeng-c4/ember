# shellcheck shell=bash
# Shared by dev-local.sh and e2e-emulator.sh: ports, and the processes they
# start. A script uses only emulators that it started itself (issue #19).

# Name of each port: the variable that sets it, and its default.
EMBER_PORT_VARS=(EMBER_AUTH_EMULATOR_PORT EMBER_FIRESTORE_EMULATOR_PORT EMBER_EMULATOR_UI_PORT
  EMBER_EMULATOR_HUB_PORT EMBER_EMULATOR_LOGGING_PORT EMBER_FIRESTORE_WEBSOCKET_PORT)
EMBER_PORT_DEFAULTS=(9099 8080 4000 4400 4500 9150)

# Sets and exports every port variable and the emulator hosts.
# Usage: setup_ports <default hub port>
setup_ports() {
  local i name value other seen=" "

  # A port given only in the emulator host variable still counts.
  if [[ -z "${EMBER_AUTH_EMULATOR_PORT:-}" && -n "${FIREBASE_AUTH_EMULATOR_HOST:-}" ]]; then
    EMBER_AUTH_EMULATOR_PORT="${FIREBASE_AUTH_EMULATOR_HOST##*:}"
  fi
  if [[ -z "${EMBER_FIRESTORE_EMULATOR_PORT:-}" && -n "${FIRESTORE_EMULATOR_HOST:-}" ]]; then
    EMBER_FIRESTORE_EMULATOR_PORT="${FIRESTORE_EMULATOR_HOST##*:}"
  fi
  for i in "${!EMBER_PORT_VARS[@]}"; do
    name="${EMBER_PORT_VARS[$i]}"
    export "${name}=${!name:-${EMBER_PORT_DEFAULTS[$i]}}"
  done
  export EMBER_PORT="${EMBER_PORT:-$1}"
  export PORT="${EMBER_PORT}"

  for name in "${EMBER_PORT_VARS[@]}" EMBER_PORT; do
    value="${!name}"
    if [[ ! "${value}" =~ ^[1-9][0-9]{0,4}$ ]] || ((value > 65535)); then
      echo "error: ${name}='${value}' is not a port number" >&2
      return 1
    fi
    if [[ "${seen}" == *" ${value} "* ]]; then
      for other in "${EMBER_PORT_VARS[@]}" EMBER_PORT; do
        [[ "${!other}" == "${value}" ]] && break
      done
      echo "error: ${other} and ${name} are both port ${value}" >&2
      return 1
    fi
    seen+="${value} "
  done

  export FIREBASE_AUTH_EMULATOR_HOST="127.0.0.1:${EMBER_AUTH_EMULATOR_PORT}"
  export FIRESTORE_EMULATOR_HOST="127.0.0.1:${EMBER_FIRESTORE_EMULATOR_PORT}"
}

port_in_use() {
  (echo >/dev/tcp/127.0.0.1/"$1") 2>/dev/null
}

# Fails, naming each one, when a port that the run needs has a listener.
require_free_ports() {
  local name busy=0
  for name in "${EMBER_PORT_VARS[@]}" EMBER_PORT; do
    if port_in_use "${!name}"; then
      echo "error: port ${!name} (${name}) is already in use; stop its owner or set ${name}" >&2
      busy=1
    fi
  done
  return "${busy}"
}

# Sets FIREBASE_CONFIG_FILE: the repo's firebase.json, or, for other emulator
# ports, a copy in <dir> with those ports and the same rules and indexes.
# Usage: write_firebase_config <hub dir> <dir>
write_firebase_config() {
  local hub_dir="$1" dir="$2" i name default=1 key file
  FIREBASE_CONFIG_FILE="${hub_dir}/firebase.json"
  for i in "${!EMBER_PORT_VARS[@]}"; do
    name="${EMBER_PORT_VARS[$i]}"
    [[ "${!name}" == "${EMBER_PORT_DEFAULTS[$i]}" ]] || default=0
  done
  [[ "${default}" -eq 0 ]] || return 0

  if ! command -v jq >/dev/null 2>&1; then
    echo "error: 'jq' is needed to set emulator ports" >&2
    return 1
  fi
  # firebase-tools refuses paths outside the directory of its config file, so
  # link the files there; a change to them still reaches the emulator.
  for key in rules indexes; do
    file="$(jq -r ".firestore.${key}" "${FIREBASE_CONFIG_FILE}")" || return 1
    ln -sf "${hub_dir}/${file}" "${dir}/${file}" || return 1
  done
  jq \
    --argjson auth "${EMBER_AUTH_EMULATOR_PORT}" \
    --argjson firestore "${EMBER_FIRESTORE_EMULATOR_PORT}" \
    --argjson ui "${EMBER_EMULATOR_UI_PORT}" \
    --argjson hub "${EMBER_EMULATOR_HUB_PORT}" \
    --argjson logging "${EMBER_EMULATOR_LOGGING_PORT}" \
    --argjson websocket "${EMBER_FIRESTORE_WEBSOCKET_PORT}" \
    '.emulators.auth.port = $auth
     | .emulators.firestore.port = $firestore
     | .emulators.firestore.websocketPort = $websocket
     | .emulators.ui.port = $ui
     | .emulators.hub = {host: "127.0.0.1", port: $hub}
     | .emulators.logging = {host: "127.0.0.1", port: $logging}' \
    "${FIREBASE_CONFIG_FILE}" >"${dir}/firebase.json" || return 1
  FIREBASE_CONFIG_FILE="${dir}/firebase.json"
}

# Waits until the process prints <line> to <log>. Another program may answer on
# the port, so only the output of our own process shows that it is ready.
# Usage: wait_for_log <pid> <log> <line> <name>
wait_for_log() {
  local pid="$1" log="$2" line="$3" name="$4" _
  for _ in $(seq 1 600); do
    if grep -q -- "${line}" "${log}" 2>/dev/null; then
      echo "[ok] ${name} ready"
      return 0
    fi
    if ! kill -0 "${pid}" 2>/dev/null; then
      echo "error: ${name} stopped before it was ready" >&2
      return 1
    fi
    sleep 0.2
  done
  echo "error: timed out waiting for ${name}" >&2
  return 1
}

group_gone() {
  local _
  for _ in $(seq 1 "$2"); do
    kill -0 -- "-$1" 2>/dev/null || return 0
    sleep 0.1
  done
  return 1
}

# Stops a process started under `set -m`, and what it started. Only the first
# process gets the signal: firebase-tools takes a second one as "exit now" and
# leaves Java running. The group is signalled only if something stays.
# Usage: stop_group <pid>
stop_group() {
  local pid="$1"
  [[ -n "${pid}" ]] || return 0
  kill -TERM "${pid}" 2>/dev/null || true
  if ! group_gone "${pid}" 200; then
    kill -TERM -- "-${pid}" 2>/dev/null || true
    group_gone "${pid}" 50 || kill -KILL -- "-${pid}" 2>/dev/null || true
  fi
  wait "${pid}" 2>/dev/null || true
}

# Exit on a signal, so that the EXIT trap runs once and the script goes no further.
exit_on_signals() {
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
}
