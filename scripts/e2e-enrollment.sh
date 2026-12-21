# shellcheck shell=bash
# Agent enrollment E2, sourced by e2e-emulator.sh after its hub is running with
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

# The hub wrote no secret into its log, at the log level of this run. A more
# talkative level, such as trace, is not tried here.
for secret in "${CREDENTIAL}" "${CREDENTIAL_HASH}" "${CODE}" "${CODE/-/}"; do
  if grep -qF -- "${secret}" "${TMP_DIR}/hub.log"; then
    echo "FAIL [enrollment]: the hub log has a secret of the machine" >&2
    exit 1
  fi
done
echo "PASS [enrollment]: no credential, hash or code in the hub log"
