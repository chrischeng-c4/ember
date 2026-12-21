# shellcheck shell=bash
# Agent enrollment E2 and E3, sourced by e2e-emulator.sh after its hub is running with
# enrollment on: a machine asks to be connected, the owner approves it in the
# given project, and the rules and the log keep everything secret.
#
# Uses: HUB_URL, FS_DOCS_URL, TMP_DIR, ALLOWED_TOKEN, BROWSER_AUTH,
# ATLAS_PROJECT, person, assert_status, assert_rules.

echo "==> Enrollment: connect a machine"
random_hex() { od -An -N"$1" -tx1 /dev/urandom | tr -d ' \n'; }
MACHINE_ID="$(random_hex 16)"
CREDENTIAL="emm_${MACHINE_ID}_$(random_hex 32)"
CREDENTIAL_HASH="$(printf '%s' "${CREDENTIAL}" | shasum -a 256 | cut -d' ' -f1)"
connect() {
  curl -sS -X POST "${HUB_URL}/api/v1/machine-requests" -H "Content-Type: application/json" \
    -d "{\"machine_name\":\"E2E\",\"machine_id\":\"${MACHINE_ID}\",\"credential_hash\":\"${CREDENTIAL_HASH}\"}"
}
CODE="$(connect | jq -er '.user_code')"
[[ "$(connect | jq -r '.user_code')" == "${CODE}" ]] ||
  { echo "FAIL [enrollment]: a repeat gave another code" >&2; exit 1; }
person POST /machine-requests/lookup "{\"user_code\":\"${CODE}\"}" |
  jq -e '.machine_name == "E2E" and .renewal == null' >/dev/null
person POST /machine-requests/decide \
  "{\"user_code\":\"${CODE}\",\"approve\":true,\"project_ids\":[\"${ATLAS_PROJECT}\"]}" |
  jq -e '.state == "approved"' >/dev/null
machine() {
  curl -sS -X "$1" "${HUB_URL}/api/v1$2" -H "Authorization: Bearer ${CREDENTIAL}"
}
machine POST /machine-requests/status |
  jq -e '.state == "approved" and .machine.projects[0].slug == "atlas"' >/dev/null
machine GET /machine | jq -e '.max_agents == 50 and .places_used == 0' >/dev/null
person PATCH "/machines/${MACHINE_ID}" '{"project_ids":["default"],"projects_version":1}' |
  jq -e '.projects_version == 2' >/dev/null
person POST /projects "{\"name\":\"Comet\",\"machine_ids\":[\"${MACHINE_ID}\"]}" |
  jq -e '.slug == "comet"' >/dev/null
person GET /machines | jq -e --arg id "${MACHINE_ID}" \
  '.enrollment == "on" and (.machines[] | select(.id == $id) | .projects_version == 3)' >/dev/null
person GET "/machines/${MACHINE_ID}/events" | jq -e \
  '[.[].action] == ["machine_projects_changed", "machine_projects_changed", "machine_approved"]' >/dev/null
echo "PASS [enrollment]: request, approval, status, projects and events"

for collection in machine_requests machine_codes machines enrollment_limits audit_events; do
  assert_rules 403 "allowed UID cannot read ${collection}" -H "${BROWSER_AUTH}" \
    "${FS_DOCS_URL}/${collection}"
  assert_rules 403 "allowed UID cannot write ${collection}" -X PATCH -H "${BROWSER_AUTH}" \
    -H "Content-Type: application/json" -d '{"fields":{}}' "${FS_DOCS_URL}/${collection}/any"
done

# Registration (E3): the machine makes an agent in General, its owner gives it
# a task, and a revoke gives the place back.
E3_AGENT_KEY="emb_$(random_hex 4)_$(random_hex 16)"
E3_AGENT_KEY_HASH="$(printf '%s' "${E3_AGENT_KEY}" | shasum -a 256 | cut -d' ' -f1)"
E3_INSTALLATION="$(uuidgen | tr '[:upper:]' '[:lower:]')"
register_worker() {
  curl -sS -X POST "${HUB_URL}/api/v1/machine/agents" \
    -H "Authorization: Bearer ${CREDENTIAL}" -H "Content-Type: application/json" \
    -d "{\"installation_id\":\"${E3_INSTALLATION}\",\"name\":\"Worker\",\"key_prefix\":\"${E3_AGENT_KEY:0:12}\",\"key_hash\":\"${E3_AGENT_KEY_HASH}\",\"accepts_tasks\":true,\"project_id\":\"default\"}"
}
E3_REGISTERED="$(register_worker)"
echo "${E3_REGISTERED}" | jq -e '.key_version == 1 and .places.used == 1' >/dev/null
E3_AGENT_ID="$(echo "${E3_REGISTERED}" | jq -er '.agent.id')"
register_worker | jq -e --arg id "${E3_AGENT_ID}" '.agent.id == $id and .places.used == 1' >/dev/null
worker() {
  curl -sS -X "$1" "${HUB_URL}/api/v1$2" -H "Authorization: Bearer ${E3_AGENT_KEY}" \
    -H "Content-Type: application/json" ${3:+-d "$3"}
}
E3_THREAD_ID="$(person POST /threads '{"title":"For the worker","project_id":"default"}' | jq -er '.id')"
E3_TASK_ID="$(person POST /tasks "{\"thread_id\":\"${E3_THREAD_ID}\",\"title\":\"Do\",\"assigned_agent_id\":\"${E3_AGENT_ID}\"}" | jq -er '.id')"
worker GET /agent/poll | jq -e --arg id "${E3_TASK_ID}" '[.tasks[].id] == [$id]' >/dev/null
worker POST "/agent/tasks/${E3_TASK_ID}/claim" '{}' | jq -e '.status == "running"' >/dev/null
worker POST "/agent/tasks/${E3_TASK_ID}/complete" '{"result_summary":"done"}' |
  jq -e '.status == "completed"' >/dev/null
person POST "/agents/${E3_AGENT_ID}/revoke" '{}' | jq -e '.status == "revoked"' >/dev/null
machine GET /machine | jq -e '.places_used == 0' >/dev/null
register_worker | jq -e '.code == "AGENT_REVOKED" and .revoked_by == "person"' >/dev/null
echo "PASS [enrollment]: registration, a task of the owner, and revoke"

# The hub wrote no secret into its log, at the log level of this run. A more
# talkative level, such as trace, is not tried here.
for secret in "${CREDENTIAL}" "${CREDENTIAL_HASH}" "${CODE}" "${CODE/-/}" \
  "${E3_AGENT_KEY}" "${E3_AGENT_KEY_HASH}"; do
  if grep -qF -- "${secret}" "${TMP_DIR}/hub.log"; then
    echo "FAIL [enrollment]: the hub log has a secret of the machine" >&2
    exit 1
  fi
done
echo "PASS [enrollment]: no credential, hash or code in the hub log"
