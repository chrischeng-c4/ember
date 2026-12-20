#!/usr/bin/env bash
# Tests that dev-local.sh and e2e-emulator.sh use only emulators they started
# (issue #19). `firebase`, `cargo` and the built binaries are stubs, so this
# needs no emulator, Java or Rust: only bash, python3 and jq.
#
# Usage:
#   ./scripts/test-script-ports.sh
set -uo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PYTHON="$(python3 -I -c 'import sys; print(sys.executable)')"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/ember-ports-test.XXXXXX")"
STUBS="${WORK}/stubs"
FAILURES=0
SCRIPT_PID=""
OCCUPANT_PID=""

PORT_VARS=(EMBER_AUTH_EMULATOR_PORT EMBER_FIRESTORE_EMULATOR_PORT EMBER_EMULATOR_UI_PORT
  EMBER_EMULATOR_HUB_PORT EMBER_EMULATOR_LOGGING_PORT EMBER_FIRESTORE_WEBSOCKET_PORT EMBER_PORT)

kill_leftovers() {
  [[ -n "${SCRIPT_PID}" ]] && kill -KILL -- "-${SCRIPT_PID}" 2>/dev/null
  [[ -n "${OCCUPANT_PID}" ]] && kill "${OCCUPANT_PID}" 2>/dev/null
  local pid
  for pid in $(cat "${WORK}"/*/pids 2>/dev/null); do
    kill -KILL "${pid}" 2>/dev/null
  done
}
trap 'kill_leftovers; rm -rf "${WORK}"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -p "${STUBS}"

stub() {
  { echo "#!${PYTHON} -I"; cat; } >"${STUBS}/$1"
  chmod +x "${STUBS}/$1"
}

# Records the call, then builds the stub binaries.
stub cargo <<'PY'
import os, shutil, sys
case = os.environ["CASE_DIR"]
open(case + "/started", "a").write("cargo\n")
out = os.environ.get("CARGO_TARGET_DIR", case + "/target") + "/debug"
os.makedirs(out, exist_ok=True)
for name, source in (("ember-hub", "hub"), ("ember", "true")):
    shutil.copy(os.path.dirname(os.path.abspath(__file__)) + "/" + source, out + "/" + name)
PY

stub true <<'PY'
PY

# Listens on PORT, like the hub.
stub hub <<'PY'
import os, signal, socket, sys, time
case = os.environ["CASE_DIR"]
open(case + "/started", "a").write("hub\n")
open(case + "/pids", "a").write("%d\n" % os.getpid())
with open(case + "/hub.env", "w") as f:
    f.write("".join("%s=%s\n" % kv for kv in os.environ.items()))
sock = socket.socket()
sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
sock.bind(("127.0.0.1", int(os.environ["PORT"])))
sock.listen()
print("Ember Hub listening", flush=True)
if os.environ.get("FAKE_HUB") == "exit":
    time.sleep(1)
    sys.exit(3)
signal.pause()
PY

# FAKE_EMULATOR: ok (default), fail, die, hang, or steal-hub-port.
stub firebase <<'PY'
import json, os, shutil, signal, socket, subprocess, sys, time
case = os.environ["CASE_DIR"]
mode = os.environ.get("FAKE_EMULATOR", "ok")
open(case + "/started", "a").write("firebase\n")
open(case + "/pids", "a").write("%d\n" % os.getpid())
config = sys.argv[sys.argv.index("--config") + 1]
shutil.copy(config, case + "/config.json")
data = json.load(open(config))
for key in ("rules", "indexes"):
    path = os.path.join(os.path.dirname(config), data["firestore"][key])
    shutil.copy(path, case + "/" + key)
emulators = data["emulators"]
ports = [emulators.get(name, {}).get("port") for name in ("auth", "firestore", "ui", "hub", "logging")]
ports.append(emulators.get("firestore", {}).get("websocketPort"))
allowed = [int(p) for p in os.environ["ALLOWED_PORTS"].split()]
if mode == "fail" or any(p is not None and p not in allowed for p in ports):
    print("Error: could not start the emulators", flush=True)
    sys.exit(1)
socks = []
for port in filter(None, ports):
    sock = socket.socket()
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", port))
    sock.listen()
    socks.append(sock)
# Stands for the Java process of the Firestore emulator.
child = subprocess.Popen(["sleep", "300"])
open(case + "/pids", "a").write("%d\n" % child.pid)

def stop(signum, frame):
    open(case + "/signals", "a").write("%d\n" % signum)
    child.kill()
    child.wait()
    sys.exit(0)

signal.signal(signal.SIGTERM, stop)
signal.signal(signal.SIGINT, stop)
if mode == "hang":
    signal.pause()
if mode == "steal-hub-port":
    # Another run takes the hub port after the port check, and answers there.
    other = subprocess.Popen(
        [sys.executable, "-I", "-m", "http.server", os.environ["PORT"], "--bind", "127.0.0.1"],
        cwd=case, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    open(case + "/pids", "a").write("%d\n" % other.pid)
    open(case + "/healthz", "w").write("ok")
    time.sleep(1)
if mode == "steal-hub-port":
    # The script creates two users in Auth before it starts the hub.
    import http.server, threading

    class Auth(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"localId": "u", "idToken": "t"}')

    server = http.server.HTTPServer(("127.0.0.1", ports[0]), Auth, bind_and_activate=False)
    server.socket = socks[0]
    threading.Thread(target=server.serve_forever, daemon=True).start()
print("All emulators ready!", flush=True)
if mode == "die":
    time.sleep(2)
    child.kill()
    sys.exit(2)
signal.pause()
PY

fail() {
  echo "FAIL: ${CASE_NAME}: $1"
  sed 's/^/    | /' "${CASE_DIR}/output" 2>/dev/null | tail -n 15
  FAILURES=$((FAILURES + 1))
}

# A new case directory and a new set of free ports.
new_case() {
  CASE_NAME="$1"
  CASE_DIR="$(mktemp -d "${WORK}/case.XXXXXX")"
  mkdir -p "${CASE_DIR}/tmp" "${CASE_DIR}/home"
  : >"${CASE_DIR}/started"
  : >"${CASE_DIR}/pids"
  read -r -a PORTS <<<"$("${PYTHON}" -I -c '
import socket
socks = [socket.socket() for _ in range(7)]
for s in socks: s.bind(("127.0.0.1", 0))
print(*(s.getsockname()[1] for s in socks))')"
  CASE_ENV=("PATH=${STUBS}:/usr/bin:/bin" "HOME=${CASE_DIR}/home" "TMPDIR=${CASE_DIR}/tmp"
    "CASE_DIR=${CASE_DIR}" "ALLOWED_PORTS=${PORTS[*]}" "CARGO_TARGET_DIR=${CASE_DIR}/target")
  local i
  for i in "${!PORT_VARS[@]}"; do
    CASE_ENV+=("${PORT_VARS[$i]}=${PORTS[$i]}")
  done
}

# Starts a script in its own process group, so that SIGINT can go to the group as
# Ctrl-C does.
start_script() {
  set -m
  env -i "${CASE_ENV[@]}" "$@" bash "${ROOT_DIR}/scripts/${SCRIPT}" \
    </dev/null >"${CASE_DIR}/output" 2>&1 &
  SCRIPT_PID=$!
  set +m
}

# Sets STATUS. A script that does not stop by itself is a failure.
finish_script() {
  local _
  for _ in $(seq 1 150); do
    kill -0 "${SCRIPT_PID}" 2>/dev/null || break
    sleep 0.1
  done
  if kill -0 "${SCRIPT_PID}" 2>/dev/null; then
    fail "the script did not stop"
    kill -KILL -- "-${SCRIPT_PID}" 2>/dev/null
  fi
  STATUS=0
  wait "${SCRIPT_PID}" 2>/dev/null || STATUS=$?
  SCRIPT_PID=""
}

wait_for_line() {
  local file="$1" line="$2" _
  for _ in $(seq 1 150); do
    grep -q -- "${line}" "${file}" 2>/dev/null && return 0
    sleep 0.1
  done
  fail "no '${line}' in ${file##*/}"
  return 1
}

assert_nothing_left() {
  local pid
  sleep 0.3
  for pid in $(cat "${CASE_DIR}/pids"); do
    if kill -0 "${pid}" 2>/dev/null && [[ "${pid}" != "${1:-}" ]]; then
      fail "process ${pid} is still running"
      kill -KILL "${pid}" 2>/dev/null
    fi
  done
  [[ -z "$(ls "${CASE_DIR}/tmp")" ]] || fail "temporary files are left"
}

for SCRIPT in dev-local.sh e2e-emulator.sh; do
  # A port in use: stop before anything starts, and leave its owner running.
  for i in "${!PORT_VARS[@]}"; do
    new_case "${SCRIPT}: ${PORT_VARS[$i]} is in use"
    "${PYTHON}" -I -c '
import signal, socket, sys
s = socket.socket(); s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(16)
open(sys.argv[2], "w").close(); signal.pause()' "${PORTS[$i]}" "${CASE_DIR}/listening" &
    OCCUPANT_PID=$!
    until [[ -f "${CASE_DIR}/listening" ]]; do sleep 0.05; done
    start_script
    finish_script
    [[ "${STATUS}" -ne 0 ]] || fail "exit status 0"
    [[ ! -s "${CASE_DIR}/started" ]] || fail "started: $(tr '\n' ' ' <"${CASE_DIR}/started")"
    grep -q "port ${PORTS[$i]}.*${PORT_VARS[$i]}" "${CASE_DIR}/output" ||
      fail "the message does not name the port and ${PORT_VARS[$i]}"
    kill -0 "${OCCUPANT_PID}" 2>/dev/null || fail "the other program was stopped"
    kill "${OCCUPANT_PID}" 2>/dev/null
    wait "${OCCUPANT_PID}" 2>/dev/null
    OCCUPANT_PID=""
  done

  for bad in "abc" "0" "70000"; do
    new_case "${SCRIPT}: port '${bad}' is refused"
    start_script "EMBER_PORT=${bad}"
    finish_script
    [[ "${STATUS}" -ne 0 && ! -s "${CASE_DIR}/started" ]] || fail "it was accepted"
    grep -q "EMBER_PORT" "${CASE_DIR}/output" || fail "the message does not name EMBER_PORT"
  done

  new_case "${SCRIPT}: the same port twice is refused"
  start_script "EMBER_PORT=${PORTS[0]}"
  finish_script
  [[ "${STATUS}" -ne 0 && ! -s "${CASE_DIR}/started" ]] || fail "it was accepted"

  new_case "${SCRIPT}: the emulators fail to start"
  start_script FAKE_EMULATOR=fail
  finish_script
  [[ "${STATUS}" -ne 0 ]] || fail "exit status 0"
  grep -q "^firebase" "${CASE_DIR}/started" || fail "the emulators were not tried"
  ! grep -q "^hub" "${CASE_DIR}/started" || fail "the hub was started"
  assert_nothing_left
done

SCRIPT=dev-local.sh
for signal in INT TERM HUP; do
  new_case "dev-local.sh: SIG${signal} stops everything it started"
  start_script
  if wait_for_line "${CASE_DIR}/output" "Ember Hub listening"; then
    for pair in "FIREBASE_AUTH_EMULATOR_HOST=127.0.0.1:${PORTS[0]}" \
      "FIRESTORE_EMULATOR_HOST=127.0.0.1:${PORTS[1]}" "PORT=${PORTS[6]}"; do
      grep -qx "${pair}" "${CASE_DIR}/hub.env" || fail "the hub did not get ${pair}"
    done
    cmp -s "${CASE_DIR}/rules" "${ROOT_DIR}/examples/hub/firestore.rules" || fail "other rules"
    cmp -s "${CASE_DIR}/indexes" "${ROOT_DIR}/examples/hub/firestore.indexes.json" || fail "other indexes"
    if [[ "${signal}" == "INT" ]]; then
      kill -INT -- "-${SCRIPT_PID}"
    else
      kill -s "${signal}" "${SCRIPT_PID}"
    fi
  fi
  finish_script
  [[ "${STATUS}" -ne 0 ]] || fail "exit status 0"
  # A second signal makes firebase-tools exit and leave Java running.
  [[ "$(cat "${CASE_DIR}/signals" 2>/dev/null | wc -l | tr -d ' ')" == "1" ]] ||
    fail "the emulators did not get exactly one signal"
  assert_nothing_left
done

new_case "dev-local.sh: FIREBASE_AUTH_EMULATOR_HOST still sets the Auth port"
start_script "EMBER_AUTH_EMULATOR_PORT=" "FIREBASE_AUTH_EMULATOR_HOST=localhost:${PORTS[0]}"
if wait_for_line "${CASE_DIR}/output" "Ember Hub listening"; then
  [[ "$(jq .emulators.auth.port "${CASE_DIR}/config.json")" == "${PORTS[0]}" ]] ||
    fail "the emulator got another Auth port"
  kill -TERM "${SCRIPT_PID}"
fi
finish_script
assert_nothing_left

new_case "dev-local.sh: the emulators stop midway"
start_script FAKE_EMULATOR=die
finish_script
[[ "${STATUS}" -ne 0 ]] || fail "exit status 0"
grep -q "^hub" "${CASE_DIR}/started" || fail "the hub was not started"
assert_nothing_left

new_case "dev-local.sh: the hub stops"
start_script FAKE_HUB=exit
finish_script
[[ "${STATUS}" -eq 3 ]] || fail "exit status ${STATUS}, not the hub's 3"
assert_nothing_left

SCRIPT=e2e-emulator.sh
new_case "e2e-emulator.sh: another server takes the hub port after the check"
start_script FAKE_EMULATOR=steal-hub-port
finish_script
[[ "${STATUS}" -ne 0 ]] || fail "exit status 0"
! grep -q "Scenario 1" "${CASE_DIR}/output" || fail "it used the other server"
# The last pid is the other server, which the script must not stop.
other="$(sed -n 3p "${CASE_DIR}/pids")"
kill -0 "${other}" 2>/dev/null || fail "the other server was stopped"
assert_nothing_left "${other}"
kill "${other}" 2>/dev/null

for signal in INT TERM; do
  new_case "e2e-emulator.sh: SIG${signal} stops everything it started"
  start_script FAKE_EMULATOR=hang
  if wait_for_line "${CASE_DIR}/started" "firebase"; then
    sleep 0.5
    if [[ "${signal}" == "INT" ]]; then
      kill -INT -- "-${SCRIPT_PID}"
    else
      kill -TERM "${SCRIPT_PID}"
    fi
  fi
  finish_script
  [[ "${STATUS}" -ne 0 ]] || fail "exit status 0"
  assert_nothing_left
done

# No emulator port is set: the repo's own firebase.json is in use. This starts
# nothing, so it does not need the default ports to be free.
new_case "default ports use the repo's firebase.json"
used="$(env -i PATH=/usr/bin:/bin bash -c 'source "$1/scripts/emulator-lib.sh" &&
  setup_ports 3000 && write_firebase_config "$1/examples/hub" "$2" &&
  echo "${FIREBASE_CONFIG_FILE}"' _ "${ROOT_DIR}" "${CASE_DIR}/tmp" 2>"${CASE_DIR}/output")"
[[ "${used}" == "${ROOT_DIR}/examples/hub/firebase.json" ]] || fail "it used '${used}'"
[[ -z "$(ls "${CASE_DIR}/tmp")" ]] || fail "it wrote a config file"

if [[ "${FAILURES}" -ne 0 ]]; then
  echo "${FAILURES} failures"
  exit 1
fi
echo "All script port tests passed."
