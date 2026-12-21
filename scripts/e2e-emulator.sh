#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

# Full 10-scenario E2E verification against Firebase Auth + Firestore Emulators,
# `examples/hub` (`ember-hub`), and `ember-cli` (`ember`).
#
# Scenarios verified:
#   1. Health check (/healthz) and client config (/api/v1/config)
#   2. Auth enforcement (401 unauthenticated, 403 disallowed UID, 200 allowlisted UID)
#   3. Agent registration & API key issuance + secret-free agent listing
#   4. Thread creation & message posting with @mention + task dispatch
#   5. Agent CLI (`ember init`, `ember whoami --json`, `ember poll --json`)
#   6. Task claim & concurrent double-claim conflict (HTTP 409)
#   7. Task checkpointing & `max_steps` circuit breaker (HTTP 409)
#   8. Human-in-the-loop approval request (`ember ask-approval`) & human `decide`
#   9. `ember reply`, >200 KiB auto-offload, `ember upload`/`ember download` (`cmp -s`),
#      and `ember memory put` / `ember memory search --json` (lowercase `"shared"` scope),
#      plus the memory access tests against the Firestore emulator
#  10. Task completion (`ember complete`) & key revocation -> 401 on `ember whoami`
#
# The scenarios run twice, against the Firestore database "(default)" and against
# a named one. In the named run, "(default)" must stay empty. Set
# EMBER_FIRESTORE_DATABASE to run once, against that database only.
#
# Ports: the variables of dev-local.sh, with the same defaults, except
# EMBER_PORT (3088). The script stops if one is in use. To run twice at the same
# time, give one run other values for all of them.
#
# Usage:
#   ./scripts/e2e-emulator.sh

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HUB_DIR="${ROOT_DIR}/examples/hub"
# shellcheck source=scripts/emulator-lib.sh
source "${ROOT_DIR}/scripts/emulator-lib.sh"
setup_ports 3088

if [[ -z "${E2E_DATABASE:-}" ]]; then
  if [[ -n "${EMBER_FIRESTORE_DATABASE:-}" ]]; then
    export E2E_DATABASE="${EMBER_FIRESTORE_DATABASE}"
  else
    require_free_ports
    CHILD_PID=""
    # Each run has its own process group, which gets the signals of this shell.
    trap '[[ -z "${CHILD_PID}" ]] || kill -INT -- "-${CHILD_PID}" 2>/dev/null' INT
    trap '[[ -z "${CHILD_PID}" ]] || kill -TERM -- "-${CHILD_PID}" 2>/dev/null' HUP TERM
    for database in "(default)" "named-db"; do
      # The ports of the run before may need a moment to close.
      for _ in $(seq 1 50); do
        require_free_ports 2>/dev/null && break
        sleep 0.2
      done
      echo "######## Firestore database: ${database}"
      set -m
      E2E_DATABASE="${database}" bash "${BASH_SOURCE[0]}" </dev/null &
      CHILD_PID=$!
      set +m
      # A signal ends `wait` early; wait again until the run has cleaned up.
      while :; do
        status=0
        wait "${CHILD_PID}" || status=$?
        kill -0 "${CHILD_PID}" 2>/dev/null || break
      done
      [[ "${status}" -eq 0 ]] || exit "${status}"
    done
    exit 0
  fi
fi
# The "(default)" run leaves the variable unset, to cover the unconfigured hub.
if [[ "${E2E_DATABASE}" == "(default)" ]]; then
  unset EMBER_FIRESTORE_DATABASE
else
  export EMBER_FIRESTORE_DATABASE="${E2E_DATABASE}"
fi

require_free_ports

export EMBER_PROJECT_ID="${EMBER_PROJECT_ID:-demo-ember-e2e}"
# The last filter keeps the line that shows that our hub listens.
export RUST_LOG="${RUST_LOG:-info,ember=debug},ember_hub::server=info"

HUB_URL="http://127.0.0.1:${EMBER_PORT}"
AUTH_EMU_URL="http://${FIREBASE_AUTH_EMULATOR_HOST}"
FS_DATABASES_URL="http://${FIRESTORE_EMULATOR_HOST}/v1/projects/${EMBER_PROJECT_ID}/databases"
FS_DOCS_URL="${FS_DATABASES_URL}/${E2E_DATABASE}/documents"
TMP_DIR=""
EMULATOR_PID=""
HUB_PID=""
WATCH_PID=""

cleanup() {
  local exit_code=$?
  trap '' HUP INT TERM
  if [[ -n "${WATCH_PID}" ]]; then
    kill "${WATCH_PID}" 2>/dev/null || true
    wait "${WATCH_PID}" 2>/dev/null || true
  fi
  if [[ "${exit_code}" -ne 0 ]]; then
    echo "--- E2E failed (exit=${exit_code}); dumping logs ---" >&2
    if [[ -f "${TMP_DIR}/hub.log" ]]; then
      echo "=== hub.log ===" >&2
      cat "${TMP_DIR}/hub.log" >&2 || true
    fi
    if [[ -f "${TMP_DIR}/emulators.log" ]]; then
      echo "=== emulators.log (last 80 lines) ===" >&2
      tail -n 80 "${TMP_DIR}/emulators.log" >&2 || true
    fi
  fi
  stop_group "${HUB_PID}"
  stop_group "${EMULATOR_PID}"
  [[ -z "${TMP_DIR}" ]] || rm -rf "${TMP_DIR}"
}
trap cleanup EXIT
exit_on_signals
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/ember-e2e.XXXXXX")"
export EMBER_LOCAL_DATA_DIR="${TMP_DIR}/data"
AGENT1_CONFIG="${TMP_DIR}/agent1-config.json"

if command -v firebase >/dev/null 2>&1; then
  FIREBASE_CMD=(firebase)
elif command -v npx >/dev/null 2>&1; then
  FIREBASE_CMD=(npx -y firebase-tools@latest)
else
  echo "error: neither 'firebase' nor 'npx' found in PATH. Install firebase-tools or Node.js." >&2
  exit 1
fi

for cmd in curl jq cargo cmp; do
  if ! command -v "${cmd}" >/dev/null 2>&1; then
    echo "error: required command '${cmd}' not found in PATH" >&2
    exit 1
  fi
done

wait_for_http() {
  local url="$1"
  local name="$2"
  local retries="${3:-60}"
  for _ in $(seq 1 "${retries}"); do
    if curl -fsS "${url}" >/dev/null 2>&1; then
      echo "[ok] ${name} ready at ${url}"
      return 0
    fi
    sleep 1
  done
  echo "error: timed out waiting for ${name} at ${url}" >&2
  return 1
}

assert_status() {
  local expected="$1"
  local actual="$2"
  local label="$3"
  if [[ "${actual}" != "${expected}" ]]; then
    echo "FAIL [${label}]: expected HTTP ${expected}, got HTTP ${actual}" >&2
    exit 1
  fi
  echo "PASS [${label}]: HTTP ${actual}"
}

assert_cli_fails_with_status() {
  local expected_status="$1"
  local label="$2"
  shift 2

  local err_file="${TMP_DIR}/cli-err.txt"
  if "$@" >/dev/null 2>"${err_file}"; then
    echo "FAIL [${label}]: expected non-zero exit (HTTP ${expected_status}), but command succeeded" >&2
    exit 1
  fi

  local err_text
  err_text="$(cat "${err_file}")"
  if [[ "${err_text}" != *"${expected_status}"* ]]; then
    echo "FAIL [${label}]: expected stderr to contain HTTP ${expected_status}, got: ${err_text}" >&2
    exit 1
  fi
  echo "PASS [${label}]: rejected with HTTP ${expected_status}"
}

b64url() {
  printf '%s' "$1" | base64 | tr '+/' '-_' | tr -d '=\n'
}

# An unsigned ID token, which the emulators accept, for a UID named in firestore.rules.
rules_token() {
  local now
  now="$(date +%s)"
  printf '%s.%s.' "$(b64url '{"alg":"none","typ":"JWT"}')" "$(b64url "$(jq -nc \
    --arg p "${EMBER_PROJECT_ID}" --arg u "$1" --argjson n "${now}" \
    '{iss: ("https://securetoken.google.com/" + $p), aud: $p, sub: $u,
      iat: $n, auth_time: $n, exp: ($n + 3600)}')")"
}

create_emulator_user() {
  local email="$1"
  local password="$2"
  local display_name="$3"
  curl -fsS -X POST \
    "${AUTH_EMU_URL}/identitytoolkit.googleapis.com/v1/accounts:signUp?key=demo-api-key" \
    -H "Content-Type: application/json" \
    -d "$(jq -nc --arg e "${email}" --arg p "${password}" --arg d "${display_name}" \
      '{email: $e, password: $p, displayName: $d, returnSecureToken: true}')"
}

write_firebase_config "${HUB_DIR}" "${TMP_DIR}"

echo "==> Building ember-hub and ember-cli..."
(cd "${ROOT_DIR}" && cargo build -p ember-hub -p ember-cli)

TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT_DIR}/target}"
EMBER_HUB="${TARGET_DIR}/debug/ember-hub"
if [[ ! -x "${EMBER_HUB}" ]]; then
  echo "error: could not locate built ember-hub binary at ${EMBER_HUB}" >&2
  exit 1
fi
EMBER_CLI="${TARGET_DIR}/debug/ember"
if [[ ! -x "${EMBER_CLI}" ]]; then
  EMBER_CLI="${TARGET_DIR}/debug/ember-cli"
fi
if [[ ! -x "${EMBER_CLI}" ]]; then
  echo "error: could not locate built ember CLI binary under ${TARGET_DIR}/debug" >&2
  exit 1
fi

# The build takes long: check again.
require_free_ports

echo "==> Starting Firebase Emulators..."
set -m
"${FIREBASE_CMD[@]}" emulators:start \
  --only auth,firestore \
  --project "${EMBER_PROJECT_ID}" \
  --config "${FIREBASE_CONFIG_FILE}" \
  </dev/null >"${TMP_DIR}/emulators.log" 2>&1 &
EMULATOR_PID=$!
set +m

wait_for_log "${EMULATOR_PID}" "${TMP_DIR}/emulators.log" "All emulators ready" "Firebase Emulators"

# Stop at once if they stop: the port may then belong to another program.
(
  while kill -0 "${EMULATOR_PID}" 2>/dev/null; do sleep 1; done
  echo "error: the Firebase emulators stopped" >&2
  kill -TERM $$
) &
WATCH_PID=$!

echo "==> Creating allowlisted and disallowed demo users in Auth Emulator..."
ALLOWED_USER_JSON="$(create_emulator_user "owner@example.com" "password123" "Hub Owner")"
ALLOWED_UID="$(echo "${ALLOWED_USER_JSON}" | jq -r '.localId')"
ALLOWED_TOKEN="$(echo "${ALLOWED_USER_JSON}" | jq -r '.idToken')"

DISALLOWED_USER_JSON="$(create_emulator_user "intruder@example.com" "password123" "Intruder")"
DISALLOWED_TOKEN="$(echo "${DISALLOWED_USER_JSON}" | jq -r '.idToken')"

export EMBER_ALLOWED_UIDS="${ALLOWED_UID}"
export EMBER_PROJECTS=on
export EMBER_ENROLLMENT=on
export EMBER_HAND_MADE_AGENTS=on
export EMBER_CLIENT_IP_FROM_RIGHT=off
# With enrollment on, the hub starts only after this mark is set.
(cd "${ROOT_DIR}" && "${EMBER_HUB}" agents backfill-keys >/dev/null)

echo "==> Starting Ember Hub (${EMBER_HUB})..."
set -m
(cd "${ROOT_DIR}" && exec "${EMBER_HUB}") </dev/null >"${TMP_DIR}/hub.log" 2>&1 &
HUB_PID=$!
set +m

wait_for_log "${HUB_PID}" "${TMP_DIR}/hub.log" "Ember Hub listening" "Ember Hub"
wait_for_http "${HUB_URL}/healthz" "Ember Hub"

# -----------------------------------------------------------------------------
# Scenario 1: Health check and public client config
# -----------------------------------------------------------------------------
echo "==> Scenario 1: Health check & client config"
STATUS="$(curl -s -o /dev/null -w '%{http_code}' "${HUB_URL}/healthz")"
assert_status "200" "${STATUS}" "GET /healthz"

CONFIG_JSON="$(curl -fsS "${HUB_URL}/api/v1/config")"
echo "${CONFIG_JSON}" | jq -e '.firebase_project_id' >/dev/null
echo "${CONFIG_JSON}" | jq -e --arg db "${E2E_DATABASE}" '.firestore_database == $db' >/dev/null
echo "PASS [GET /api/v1/config]: returned client config"

# -----------------------------------------------------------------------------
# Scenario 2: Auth enforcement (401 unauthenticated, 403 disallowed, 200 ok)
# -----------------------------------------------------------------------------
echo "==> Scenario 2: Auth enforcement"
STATUS="$(curl -s -o /dev/null -w '%{http_code}' "${HUB_URL}/api/v1/agents")"
assert_status "401" "${STATUS}" "Unauthenticated GET /api/v1/agents"

STATUS="$(curl -s -o /dev/null -w '%{http_code}' \
  -H "Authorization: Bearer ${DISALLOWED_TOKEN}" \
  "${HUB_URL}/api/v1/agents")"
assert_status "403" "${STATUS}" "Disallowed UID GET /api/v1/agents"

STATUS="$(curl -s -o /dev/null -w '%{http_code}' \
  -H "Authorization: Bearer ${ALLOWED_TOKEN}" \
  "${HUB_URL}/api/v1/agents")"
assert_status "200" "${STATUS}" "Allowlisted UID GET /api/v1/agents"

# -----------------------------------------------------------------------------
# Scenario 3: Agent registration & secret-free listing
# -----------------------------------------------------------------------------
echo "==> Scenario 3: Agent registration & key issuance"
AGENT1_RESP="$(curl -fsS -X POST "${HUB_URL}/api/v1/agents" \
  -H "Authorization: Bearer ${ALLOWED_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"name":"Research Bot","description":"Primary E2E test agent","capabilities":["search","summarize"]}')"

AGENT1_ID="$(echo "${AGENT1_RESP}" | jq -r '.agent.id')"
AGENT1_SLUG="$(echo "${AGENT1_RESP}" | jq -r '.agent.slug')"
AGENT1_KEY="$(echo "${AGENT1_RESP}" | jq -r '.api_key')"

if [[ -z "${AGENT1_ID}" || "${AGENT1_ID}" == "null" || ! "${AGENT1_KEY}" == emb_* ]]; then
  echo "FAIL [Create Agent 1]: unexpected response: ${AGENT1_RESP}" >&2
  exit 1
fi

AGENT2_RESP="$(curl -fsS -X POST "${HUB_URL}/api/v1/agents" \
  -H "Authorization: Bearer ${ALLOWED_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"name":"Contender Bot","description":"Secondary E2E agent for double-claim test","capabilities":["verify"]}')"
AGENT2_KEY="$(echo "${AGENT2_RESP}" | jq -r '.api_key')"

AGENTS_LIST="$(curl -fsS -H "Authorization: Bearer ${ALLOWED_TOKEN}" "${HUB_URL}/api/v1/agents")"
if echo "${AGENTS_LIST}" | grep -q "key_hash"; then
  echo "FAIL [List Agents]: key_hash leaked in agent profile response" >&2
  exit 1
fi

# Directly inspect Firestore Emulator document to verify real Firestore persistence and secret isolation.
FS_AGENT_DOC="$(curl -fsS \
  -H "Authorization: Bearer owner" \
  "${FS_DOCS_URL}/agents/${AGENT1_ID}")"
echo "${FS_AGENT_DOC}" | jq -e '.fields != null and (.fields | has("key_hash") | not)' >/dev/null
echo "PASS [Agent Registration]: id=${AGENT1_ID} slug=${AGENT1_SLUG} (verified in Firestore without key_hash)"

# firestore.rules in force on this database: what a browser may do directly.
assert_rules() {
  local expected="$1" label="$2" status
  shift 2
  status="$(curl -s -o /dev/null -w '%{http_code}' "$@")"
  assert_status "${expected}" "${status}" "rules: ${label}"
}
assert_rules 200 "allowed UID reads" -H "Authorization: Bearer $(rules_token demo-user-a)" \
  "${FS_DOCS_URL}/agents/${AGENT1_ID}"
assert_rules 403 "other UID cannot read" -H "Authorization: Bearer $(rules_token intruder)" \
  "${FS_DOCS_URL}/agents/${AGENT1_ID}"
assert_rules 403 "signed out cannot read" "${FS_DOCS_URL}/agents/${AGENT1_ID}"
assert_rules 403 "allowed UID cannot write" -X PATCH \
  -H "Authorization: Bearer $(rules_token demo-user-a)" -H "Content-Type: application/json" \
  -d '{"fields":{}}' "${FS_DOCS_URL}/agents/${AGENT1_ID}"

# A browser listens to agent_presence, and never touches task_runs.
BROWSER_AUTH="Authorization: Bearer $(rules_token demo-user-a)"
assert_rules 200 "allowed UID reads presence" -H "${BROWSER_AUTH}" "${FS_DOCS_URL}/agent_presence"
assert_rules 403 "signed out cannot read presence" "${FS_DOCS_URL}/agent_presence"
assert_rules 403 "allowed UID cannot write presence" -X PATCH -H "${BROWSER_AUTH}" \
  -H "Content-Type: application/json" -d '{"fields":{}}' "${FS_DOCS_URL}/agent_presence/${AGENT1_ID}"
assert_rules 403 "allowed UID cannot read run records" -H "${BROWSER_AUTH}" "${FS_DOCS_URL}/task_runs"
assert_rules 403 "allowed UID cannot write run records" -X PATCH -H "${BROWSER_AUTH}" \
  -H "Content-Type: application/json" -d '{"fields":{}}' "${FS_DOCS_URL}/task_runs/any"
# -----------------------------------------------------------------------------
# Scenario 4: Thread creation & message with @mention + task dispatch
# -----------------------------------------------------------------------------
echo "==> Scenario 4: Thread creation & task dispatch"
THREAD_RESP="$(curl -fsS -X POST "${HUB_URL}/api/v1/threads" \
  -H "Authorization: Bearer ${ALLOWED_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"title":"E2E Verification Thread"}')"
THREAD_ID="$(echo "${THREAD_RESP}" | jq -r '.id')"

MSG_PAYLOAD="$(jq -nc --arg slug "${AGENT1_SLUG}" --arg aid "${AGENT1_ID}" \
  '{
    content: ("@" + $slug + " please analyze the quarterly report"),
    attachments: [],
    dispatch_task: {
      title: "Analyze quarterly report",
      assigned_agent_id: $aid,
      max_steps: 2
    }
  }')"

curl -fsS -X POST "${HUB_URL}/api/v1/threads/${THREAD_ID}/messages" \
  -H "Authorization: Bearer ${ALLOWED_TOKEN}" \
  -H "Content-Type: application/json" \
  -d "${MSG_PAYLOAD}" >/dev/null
echo "PASS [Thread & Message]: thread_id=${THREAD_ID}"

# -----------------------------------------------------------------------------
# Scenario 5: Agent CLI init, whoami, and poll
# -----------------------------------------------------------------------------
echo "==> Scenario 5: Agent CLI (ember init, whoami, poll)"
"${EMBER_CLI}" init \
  --config "${AGENT1_CONFIG}" \
  --url "${HUB_URL}" \
  --api-key "${AGENT1_KEY}" >/dev/null

WHOAMI_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json whoami)"
WHOAMI_ID="$(echo "${WHOAMI_JSON}" | jq -r '.id')"
if [[ "${WHOAMI_ID}" != "${AGENT1_ID}" ]]; then
  echo "FAIL [ember whoami]: expected id=${AGENT1_ID}, got ${WHOAMI_ID}" >&2
  exit 1
fi
echo "PASS [ember whoami]: id=${WHOAMI_ID}"

POLL_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json poll)"
TASK_ID="$(echo "${POLL_JSON}" | jq -r '.tasks[0].id')"
if [[ -z "${TASK_ID}" || "${TASK_ID}" == "null" ]]; then
  echo "FAIL [ember poll]: no queued task returned: ${POLL_JSON}" >&2
  exit 1
fi

AGENTS_AFTER_POLL="$(curl -fsS -H "Authorization: Bearer ${ALLOWED_TOKEN}" "${HUB_URL}/api/v1/agents")"
echo "${AGENTS_AFTER_POLL}" | jq -e --arg id "${AGENT1_ID}" \
  '.[] | select(.id == $id) | .last_polled_at != null' >/dev/null
echo "PASS [ember poll]: received task_id=${TASK_ID}; the agent list shows it as seen"
# The poll time is in agent_presence, not in the agent record.
curl -fsS -H "Authorization: Bearer owner" "${FS_DOCS_URL}/agent_presence/${AGENT1_ID}" |
  jq -e '.fields.last_seen_at.timestampValue != null' >/dev/null
curl -fsS -H "Authorization: Bearer owner" "${FS_DOCS_URL}/agents/${AGENT1_ID}" |
  jq -e '.fields.last_polled_at.stringValue == null' >/dev/null
echo "PASS [ember poll]: presence written, agent record without a poll time"

echo "${POLL_JSON}" | jq -e --arg tid "${THREAD_ID}" \
  '.unread_mentions | length == 1 and .[0].thread_id == $tid' >/dev/null ||
  { echo "FAIL [ember poll]: the mention is missing: ${POLL_JSON}" >&2; exit 1; }
"${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json poll | jq -e '.unread_mentions == []' >/dev/null
echo "PASS [ember poll]: the mention came once"

# -----------------------------------------------------------------------------
# Scenario 6: Task claim & concurrent double-claim conflict (HTTP 409)
# -----------------------------------------------------------------------------
echo "==> Scenario 6: Task claim & double-claim conflict (409)"
"${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json claim "${TASK_ID}" --lease-secs 300 >/dev/null
echo "PASS [ember claim]: agent 1 claimed task_id=${TASK_ID}"

# Create an unassigned task so a second agent racing to claim an already-leased
# task exercises the lease-conflict 409 path (rather than 403 assignment mismatch).
RACE_TASK_RESP="$(curl -fsS -X POST "${HUB_URL}/api/v1/tasks" \
  -H "Authorization: Bearer ${ALLOWED_TOKEN}" \
  -H "Content-Type: application/json" \
  -d "$(jq -nc --arg tid "${THREAD_ID}" \
    '{thread_id: $tid, title: "Shared contention task", description: "Tests double-claim 409"}')")"
RACE_TASK_ID="$(echo "${RACE_TASK_RESP}" | jq -r '.id')"

"${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json claim "${RACE_TASK_ID}" --lease-secs 300 >/dev/null

assert_cli_fails_with_status "409" "Second agent double-claim on leased task" \
  "${EMBER_CLI}" --url "${HUB_URL}" --api-key "${AGENT2_KEY}" claim "${RACE_TASK_ID}" --lease-secs 300

# -----------------------------------------------------------------------------
# Scenario 7: Task checkpointing & max_steps circuit breaker (HTTP 409)
# -----------------------------------------------------------------------------
echo "==> Scenario 7: Task checkpoint & max_steps circuit breaker"
CP1_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json checkpoint "${TASK_ID}" \
  --state '{"step":"parsed_report"}' \
  --message "Parsed quarterly report")"
echo "${CP1_JSON}" | jq -e '.step_count == 1' >/dev/null

CP2_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json checkpoint "${TASK_ID}" \
  --state '{"step":"drafted_summary"}' \
  --message "Drafted executive summary")"
echo "${CP2_JSON}" | jq -e '.step_count == 2' >/dev/null
echo "PASS [ember checkpoint]: steps 1..2 recorded"

assert_cli_fails_with_status "409" "Checkpoint exceeding max_steps=2" \
  "${EMBER_CLI}" --config "${AGENT1_CONFIG}" checkpoint "${TASK_ID}" --state '{"step":"overflow"}'

# -----------------------------------------------------------------------------
# Scenario 8: Human-in-the-loop approval request & decision
# -----------------------------------------------------------------------------
echo "==> Scenario 8: Approval request & human decision"
APPROVAL_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json ask-approval "${TASK_ID}" \
  --summary "Publish final summary to thread" \
  --action-type publish \
  --payload '{"target":"thread"}')"
echo "${APPROVAL_JSON}" | jq -e '.status == "waiting_approval"' >/dev/null

DECIDE_JSON="$(curl -fsS -X POST "${HUB_URL}/api/v1/tasks/${TASK_ID}/decide" \
  -H "Authorization: Bearer ${ALLOWED_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"approved":true,"comment":"Looks good"}')"
echo "${DECIDE_JSON}" | jq -e '.status == "queued"' >/dev/null

RECLAIM_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json claim "${TASK_ID}" --lease-secs 300)"
echo "${RECLAIM_JSON}" | jq -e '.status == "running"' >/dev/null
echo "PASS [Approval Flow]: requested via ember ask-approval, approved (queued), and re-claimed (running)"

# -----------------------------------------------------------------------------
# Scenario 9: Reply, >200 KiB auto-offload, artifact upload/download, memories
# -----------------------------------------------------------------------------
echo "==> Scenario 9: Reply, >200 KiB offload, artifact roundtrip, and memories"
"${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json reply "${THREAD_ID}" \
  "Draft summary ready for review." --task-id "${TASK_ID}" >/dev/null
echo "PASS [ember reply]: posted agent reply"

# >200 KiB message auto-offload check (210 KiB payload via file to avoid ARG_MAX)
LARGE_TEXT_FILE="${TMP_DIR}/large-message.txt"
awk 'BEGIN { for (i = 0; i < 3500; i++) printf "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n" }' \
  >"${LARGE_TEXT_FILE}"
LARGE_PAYLOAD_FILE="${TMP_DIR}/large-payload.json"
jq -Rs '{content: ., attachments: []}' "${LARGE_TEXT_FILE}" >"${LARGE_PAYLOAD_FILE}"

OFFLOAD_RESP="$(curl -fsS -X POST "${HUB_URL}/api/v1/agent/threads/${THREAD_ID}/messages" \
  -H "Authorization: Bearer ${AGENT1_KEY}" \
  -H "Content-Type: application/json" \
  --data-binary "@${LARGE_PAYLOAD_FILE}")"
echo "${OFFLOAD_RESP}" | jq -e '.content_offloaded == true and (.attachments | length) >= 1' >/dev/null
echo "PASS [Auto-offload >200 KiB]: content_offloaded=true with artifact attachment"

# Artifact upload & download byte-equality check via ember CLI
SAMPLE_FILE="${TMP_DIR}/sample-artifact.bin"
DOWNLOADED_FILE="${TMP_DIR}/downloaded-artifact.bin"
printf 'Ember E2E binary artifact payload %s\n' "0123456789abcdef" >"${SAMPLE_FILE}"

UPLOAD_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json upload "${SAMPLE_FILE}")"
ARTIFACT_ID="$(echo "${UPLOAD_JSON}" | jq -r '.id')"
if [[ -z "${ARTIFACT_ID}" || "${ARTIFACT_ID}" == "null" ]]; then
  echo "FAIL [ember upload]: missing artifact id: ${UPLOAD_JSON}" >&2
  exit 1
fi

"${EMBER_CLI}" --config "${AGENT1_CONFIG}" download "${ARTIFACT_ID}" -o "${DOWNLOADED_FILE}" >/dev/null
if ! cmp -s "${SAMPLE_FILE}" "${DOWNLOADED_FILE}"; then
  echo "FAIL [ember download]: downloaded bytes differ from uploaded artifact" >&2
  exit 1
fi
echo "PASS [Artifact Roundtrip]: uploaded and downloaded id=${ARTIFACT_ID} (byte-identical)"

# Memory put & search (lowercase "shared" scope)
"${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json memory put \
  --scope shared \
  --title "Q4 Key Metric" \
  --summary "Revenue grew 18% YoY" \
  --tag q4 \
  --tag finance \
  --thread-id "${THREAD_ID}" >/dev/null

# Also verify raw JSON API accepts lowercase "shared" MemoryScope directly
curl -fsS -X POST "${HUB_URL}/api/v1/memories" \
  -H "Authorization: Bearer ${AGENT1_KEY}" \
  -H "Content-Type: application/json" \
  -d "$(jq -nc --arg tid "${THREAD_ID}" \
    '{scope:"shared",title:"Q4 Margin Note",summary:"Gross margin improved 220 bps",tags:["q4","finance"],source_thread_id:$tid}')" >/dev/null

MEM_SEARCH_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json memory search "Revenue" --scope shared)"
echo "${MEM_SEARCH_JSON}" | jq -e 'length >= 1' >/dev/null
echo "PASS [Memories]: stored and searched shared memories via ember CLI and API"

# The CLI reads back the agent's own memory; the other agent does not get it.
"${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json memory put \
  --scope "agent:${AGENT1_ID}" \
  --title "Private Note" \
  --summary "Draft kept by the first agent" >/dev/null
"${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json memory list |
  jq -e 'any(.title == "Private Note") and any(.title == "Q4 Key Metric")' >/dev/null
"${EMBER_CLI}" --url "${HUB_URL}" --api-key "${AGENT2_KEY}" --json memory list |
  jq -e 'all(.title != "Private Note") and any(.title == "Q4 Key Metric")' >/dev/null
echo "PASS [Memories]: own and shared memories via ember CLI"

# Memory access rules against the Firestore repository, including concurrent writes.
(cd "${ROOT_DIR}" && cargo test -p ember-api --test api_contract --test project_access --locked -- --ignored)
echo "PASS [Memories]: access rules on Firestore"
(cd "${ROOT_DIR}" && cargo test -p ember-infra --test firestore_database \
  --test firestore_group_queries --test firestore_devices --test project_ids \
  --test firestore_multi_doc_writes --test backfill --test task_runs --test backfill_runs \
  --locked -- --ignored)
(cd "${ROOT_DIR}" && cargo test -p ember-infra --lib backfill_write --locked -- --ignored)
(cd "${ROOT_DIR}" && cargo test -p ember-infra --lib run_write --locked -- --ignored)
(cd "${ROOT_DIR}" && cargo test -p ember-infra --lib agent_key --locked -- --ignored)
(cd "${ROOT_DIR}" && cargo test -p ember-infra --lib enrollment --locked -- --ignored)
(cd "${ROOT_DIR}" && cargo test -p ember-api --test disconnect --locked -- --ignored)
(cd "${ROOT_DIR}" && cargo test -p ember-infra --test project_archive --locked -- --ignored)
(cd "${ROOT_DIR}" && cargo test -p ember-infra --lib firestore_repo::projects --locked -- --ignored)
(cd "${ROOT_DIR}" && cargo test -p ember-hub --test backfill_command --locked -- --ignored)
echo "PASS [Database]: subcollections and collection group queries use the configured database"
echo "PASS [Projects]: every write keeps project_id on Firestore"
echo "PASS [Writes]: a message keeps its thread, and an agent keeps its secret, in step on Firestore"

# The backfill as a one-time job: the hub's executable and settings, next to the
# running hub. First a thread as it was stored before projects.
backfill() {
  (cd "${ROOT_DIR}" && "${EMBER_HUB}" projects backfill "$@")
}
curl -fsS -X PATCH -H "Authorization: Bearer owner" -H "Content-Type: application/json" \
  -d '{"fields":{}}' "${FS_DOCS_URL}/threads/${THREAD_ID}?updateMask.fieldPaths=project_id" >/dev/null
status=0
backfill --check >"${TMP_DIR}/check.log" 2>&1 || status=$?
[[ "${status}" -eq 1 ]] && grep -q "thread 1," "${TMP_DIR}/check.log" ||
  { echo "FAIL [backfill --check]: exit ${status}: $(cat "${TMP_DIR}/check.log")" >&2; exit 1; }
backfill --dry-run >/dev/null
backfill >"${TMP_DIR}/backfill.log" 2>&1 ||
  { echo "FAIL [backfill]: $(cat "${TMP_DIR}/backfill.log")" >&2; exit 1; }
grep -q "documents filled: thread 1, task 0, agent 0, memory 0" "${TMP_DIR}/backfill.log"
backfill --check >/dev/null
curl -fsS -H "Authorization: Bearer owner" "${FS_DOCS_URL}/threads/${THREAD_ID}" |
  jq -e '.fields.project_id.stringValue == "default" and .fields.title.stringValue != null' >/dev/null
echo "PASS [Backfill]: dry run, run and check with the hub executable"

# A task as from before run records, then the one-time job that writes them.
runs() {
  (cd "${ROOT_DIR}" && "${EMBER_HUB}" tasks backfill-runs "$@")
}
curl -fsS -X DELETE -H "Authorization: Bearer owner" "${FS_DOCS_URL}/task_runs/${RACE_TASK_ID}" >/dev/null
runs --dry-run >"${TMP_DIR}/runs.log" 2>&1 && grep -qx "run records to create: 1" "${TMP_DIR}/runs.log" ||
  { echo "FAIL [backfill-runs --dry-run]: $(cat "${TMP_DIR}/runs.log")" >&2; exit 1; }
assert_status "404" "$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer owner" \
  "${FS_DOCS_URL}/task_runs/${RACE_TASK_ID}")" "a dry run writes no record"
runs >"${TMP_DIR}/runs.log" 2>&1 && grep -qx "run records created: 1" "${TMP_DIR}/runs.log" &&
  grep -qx "result: success" "${TMP_DIR}/runs.log" ||
  { echo "FAIL [backfill-runs]: $(cat "${TMP_DIR}/runs.log")" >&2; exit 1; }
runs >"${TMP_DIR}/runs.log" 2>&1 && grep -qx "run records created: 0" "${TMP_DIR}/runs.log" &&
  grep -qx "run records changed: 0" "${TMP_DIR}/runs.log" ||
  { echo "FAIL [backfill-runs again]: $(cat "${TMP_DIR}/runs.log")" >&2; exit 1; }
curl -fsS -H "Authorization: Bearer owner" "${FS_DOCS_URL}/task_runs/${RACE_TASK_ID}" |
  jq -e '.fields.claimable_at.timestampValue != null and .fields.status.stringValue == "running"' >/dev/null
echo "PASS [backfill-runs]: dry run, run and run again with the hub executable"

# A second project and an agent of it. Neither agent reaches what is in the
# other project.
person() {
  local method="$1" path="$2" body="${3:-}"
  curl -sS -X "${method}" "${HUB_URL}/api/v1${path}" \
    -H "Authorization: Bearer ${ALLOWED_TOKEN}" \
    -H "Content-Type: application/json" ${body:+-d "${body}"}
}
ATLAS_PROJECT="6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10"
person POST /projects "{\"id\":\"${ATLAS_PROJECT}\",\"name\":\"Atlas\"}" |
  jq -e '.slug == "atlas" and .status == "active"' >/dev/null
person POST /agents '{"name":"Atlas Bot"}' | jq -e '.code == "PROJECT_NOT_CHOSEN"' >/dev/null
ATLAS_RESP="$(person POST /agents "{\"name\":\"Atlas Bot\",\"project_id\":\"${ATLAS_PROJECT}\"}")"
ATLAS_KEY="$(echo "${ATLAS_RESP}" | jq -r '.api_key')"
echo "${ATLAS_RESP}" | jq -e --arg p "${ATLAS_PROJECT}" '.agent.project_id == $p' >/dev/null
atlas() { "${EMBER_CLI}" --url "${HUB_URL}" --api-key "${ATLAS_KEY}" "$@"; }
assert_cli_fails_with_status "404" "claim of a task of another project" atlas claim "${TASK_ID}"
assert_cli_fails_with_status "404" "reply to a thread of another project" \
  atlas reply "${THREAD_ID}" "hello"
assert_cli_fails_with_status "404" "file of another project" \
  atlas download "${ARTIFACT_ID}" -o "${TMP_DIR}/foreign.bin"
atlas --json poll | jq -e '.tasks == [] and .unread_mentions == []' >/dev/null
atlas --json memory list | jq -e '. == []' >/dev/null
echo "PASS [Projects]: an agent of another project reaches none of it"

# A running task of the second project, then an archive of the project.
ATLAS_THREAD="$(person POST /threads "{\"title\":\"Atlas\",\"project_id\":\"${ATLAS_PROJECT}\"}" | jq -r '.id')"
ATLAS_TASK="$(person POST /tasks "{\"thread_id\":\"${ATLAS_THREAD}\",\"title\":\"Deploy\"}" | jq -r '.id')"
atlas claim "${ATLAS_TASK}" >/dev/null
person POST "/projects/${ATLAS_PROJECT}/archive" |
  jq -e '.status == "archived" and .cancelled_tasks == 1 and .remaining_tasks == 0 and .cleanup_pending == false' >/dev/null
person GET "/tasks/${ATLAS_TASK}" |
  jq -e '.status == "cancelled" and .cancel_reason == "project_archived" and .cancelled_while_running' >/dev/null
curl -fsS -H "Authorization: Bearer owner" "${FS_DOCS_URL}/task_runs/${ATLAS_TASK}" |
  jq -e '.fields.status.stringValue == "cancelled"' >/dev/null
atlas --json poll | jq -e '.tasks == [] and .unread_mentions == []' >/dev/null
assert_cli_fails_with_status "409" "reply in an archived project" \
  atlas reply "${ATLAS_THREAD}" "hello"
assert_rules 200 "allowed UID reads projects" -H "${BROWSER_AUTH}" "${FS_DOCS_URL}/projects"
assert_rules 403 "signed out cannot read projects" "${FS_DOCS_URL}/projects"
assert_rules 403 "other UID cannot read projects" \
  -H "Authorization: Bearer $(rules_token intruder)" "${FS_DOCS_URL}/projects"
assert_rules 403 "allowed UID cannot write a project" -X PATCH -H "${BROWSER_AUTH}" \
  -H "Content-Type: application/json" -d '{"fields":{}}' "${FS_DOCS_URL}/projects/${ATLAS_PROJECT}"
assert_rules 403 "allowed UID cannot read project counters" -H "${BROWSER_AUTH}" \
  "${FS_DOCS_URL}/project_counters"
person POST "/projects/${ATLAS_PROJECT}/unarchive" | jq -e '.status == "active"' >/dev/null
atlas --json poll | jq -e '.tasks == []' >/dev/null
echo "PASS [Projects]: archive cancels the tasks of a project, and unarchive opens it again"

# shellcheck source=scripts/e2e-enrollment.sh
source "${ROOT_DIR}/scripts/e2e-enrollment.sh"

# -----------------------------------------------------------------------------
# Scenario 10: Task completion & key revocation
# -----------------------------------------------------------------------------
echo "==> Scenario 10: Task completion & key revocation"
COMPLETE_JSON="$("${EMBER_CLI}" --config "${AGENT1_CONFIG}" --json complete "${TASK_ID}" \
  --summary "Quarterly report analyzed and summarized." \
  --post-to-thread)"
echo "${COMPLETE_JSON}" | jq -e '.status == "completed"' >/dev/null
echo "PASS [ember complete]: task_id=${TASK_ID} completed"

curl -fsS -X POST "${HUB_URL}/api/v1/agents/${AGENT1_ID}/revoke" \
  -H "Authorization: Bearer ${ALLOWED_TOKEN}" >/dev/null

assert_cli_fails_with_status "401" "Revoked agent key rejected on ember whoami" \
  "${EMBER_CLI}" --config "${AGENT1_CONFIG}" whoami

if [[ "${E2E_DATABASE}" != "(default)" ]]; then
  # Every collection with a document under it is listed, so none means empty.
  curl -fsS -X POST -H "Authorization: Bearer owner" -H "Content-Type: application/json" \
    -d '{}' "${FS_DATABASES_URL}/(default)/documents:listCollectionIds" |
    jq -e '(.collectionIds // []) | length == 0' >/dev/null ||
    { echo "FAIL: the (default) database has documents" >&2; exit 1; }
  echo "PASS [isolation]: the (default) database has no documents"
fi

if ! kill -0 "${EMULATOR_PID}" 2>/dev/null; then
  echo "FAIL: the Firebase emulators stopped during the run" >&2
  exit 1
fi

echo ""
echo "All 10 E2E emulator scenarios passed against ${E2E_DATABASE}!"
