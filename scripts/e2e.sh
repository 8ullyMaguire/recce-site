#!/usr/bin/env bash
# End-to-end HTTP checks for a running recce-site instance against Postgres.
# Usage: BASE=http://127.0.0.1:8102 RECCE_ADMIN_TOKEN=... ./scripts/e2e.sh
set -euo pipefail
BASE="${BASE:-http://127.0.0.1:8102}"
ADMIN="${RECCE_ADMIN_TOKEN:-}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
STAMP="$(date +%s)$$"
FAIL=0
ok() { echo "ok   - $1"; }
bad() { echo "FAIL - $1" >&2; FAIL=1; }
check_code() { # name method path expected [body-file] [extra curl args...]
  local name="$1" method="$2" path="$3" want="$4" body="${5:-}"
  local out="$TMP/out" code
  if [ -n "$body" ]; then
    code=$(curl -sS -m 20 -o "$out" -w '%{http_code}' -X "$method" "$BASE$path" -H 'content-type: application/json' --data-binary "$body")
  else
    code=$(curl -sS -m 20 -o "$out" -w '%{http_code}' -X "$method" "$BASE$path")
  fi
  if [ "$code" = "$want" ]; then ok "$name ($code)"; else bad "$name: code $code != $want: $(head -c 200 "$out")"; fi
}
check_code "health" GET /v1/health 200
grep -q '"status":"ok"' "$TMP/out" && ok "health status ok" || bad "health not ok"
check_code "home page" GET / 200
grep -q 'Rising by lift' "$TMP/out" && ok "home explains lift" || bad "home missing lift section"
check_code "api docs" GET /api 200
check_code "openapi schema" GET /openapi.json 200
grep -q '"openapi": "3.1.0"' "$TMP/out" && ok "openapi 3.1 contract" || bad "openapi contract missing"
check_code "privacy" GET /privacy 200
check_code "catalog search" GET '/v1/software?q=ripgrep' 200
python3 - "$TMP/out" <<'PY' && ok "catalog search returns items" || { echo "FAIL - catalog search"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1]))
assert d["total"] >= 1 and any(i["id"]=="ripgrep" for i in d["items"])
PY
# Collaborative, non-editorial catalog suggestions
check_code "suggestions page" GET /suggestions 200
check_code "suggestions list" GET /v1/suggestions 200
SID=$(python3 - "$TMP/sid" "$STAMP" "$BASE" <<'PY'
import json,sys,urllib.request
tmp,stamp,base=sys.argv[1:4]
tag="e2e-tag-"+stamp
payload={"software_id":"ripgrep","field":"tag","value":tag,"source_url":"https://github.com/BurntSushi/ripgrep","reason":"e2e tag check","contributor_key":"proposer-"+stamp}
req=urllib.request.Request(base+"/v1/suggestions",data=json.dumps(payload).encode(),headers={"content-type":"application/json"},method="POST")
r=json.load(urllib.request.urlopen(req,timeout=20)); assert r["status"]=="pending" and not r["applied"], r
open(tmp,"w").write(str(r["id"]))
print(r["id"])
PY
) && ok "suggestion pending created" || bad "suggestion create"
check_code "suggestion bad source rejected" POST /v1/suggestions 400 '{"software_id":"ripgrep","field":"tag","value":"e2e-bad","source_url":"http://example.com/x"}'
for k in a b c; do
  code=$(curl -sS -m 20 -o "$TMP/out" -w '%{http_code}' -X POST "$BASE/v1/suggestions/$SID/endorse" -H 'content-type: application/json' --data-binary '{"contributor_key":"endorser-'"$k"'-'"$STAMP"'"}')
  [ "$code" = "200" ] || bad "endorsement $k: $code $(head -c 160 "$TMP/out")"
done
python3 - "$TMP/out" <<'PY' && ok "community quorum accepted suggestion" || { echo "FAIL - quorum acceptance"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1])); assert d["accepted"] and d["endorsements"]>=3, d
PY
check_code "suggestion auto-verified homepage" POST /v1/suggestions 201 '{"software_id":"ripgrep","field":"homepage","value":"https://github.com/BurntSushi/ripgrep","source_url":"https://github.com/BurntSushi/ripgrep"}'
grep -q '"applied":true' "$TMP/out" && ok "objective suggestion applied automatically" || bad "objective suggestion not auto-applied"
check_code "software reflects accepted tag" GET /v1/software/ripgrep 200
grep -q "e2e-tag-$STAMP" "$TMP/out" && ok "accepted tag visible on software" || bad "accepted tag missing"
check_code "software detail" GET /v1/software/ripgrep 200
python3 - "$TMP/out" <<'PY' && ok "software detail has adoption, series, peers" || { echo "FAIL - software detail shape"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1]))
assert d["adoption"]["k_min"] >= 20
assert "share" in d["adoption"] and isinstance(d["series"], list) and isinstance(d["peers"], list)
PY
# ETag conditional GET
etag=$(curl -sSI "$BASE/v1/software" | awk -F': ' 'tolower($1)=="etag"{print $2}' | tr -d '\r')
[ -n "$etag" ] && ok "etag present" || bad "etag missing"
code=$(curl -sS -o /dev/null -w '%{http_code}' -H "If-None-Match: $etag" "$BASE/v1/software")
[ "$code" = "304" ] && ok "etag 304" || bad "etag conditional returned $code"
for w in 7 30 90 365; do
  check_code "lift window $w" GET "/v1/lift?context=rust-dev&window=$w&limit=20" 200
  python3 - "$TMP/out" "$w" <<'EOF2' && ok "window $w contract" || { echo "FAIL - window $w"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1])); w=int(sys.argv[2])
assert d["window_days"]==w and "score" in d["ordering"]
assert all(e["window_days"]==w and "outcome_weight" in e and e["score"]<=e["ci_low"]*1.6001 for e in d["edges"])
EOF2
done
check_code "invalid window rejected" GET '/v1/lift?context=rust-dev&window=8' 400
check_code "trends window 7" GET '/v1/trends?window=7' 200
check_code "lift rust-dev" GET '/v1/lift?context=rust-dev&limit=100' 200
python3 - "$TMP/out" <<'PY' && ok "lift invariants (support, ordering, excess not popularity)" || { echo "FAIL - lift invariants"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1])); es=d["edges"]
assert d["algorithm"]=="site-lift-v1" and d["k_min"]>=20
assert all(e["support"]>=d["k_min"] and e["observed"]>=d["k_min"] for e in es)
assert all(es[i]["ci_low"] >= es[i+1]["ci_low"] - 1e-9 for i in range(len(es)-1))
if es:
    top=es[0]
    assert top["lift"] >= 1.0
    git=[e for e in es if e["candidate"]=="git"]
    if git:
        assert top["lift"] > git[0]["lift"], "popular baseline git must not top a lift list"
PY
check_code "trends" GET /v1/trends 200
python3 - "$TMP/out" <<'PY' && ok "trends daily list" || { echo "FAIL - trends shape"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1])); assert "daily" in d and "rising" in d and "category_mix" in d
PY
check_code "compare" GET '/v1/compare?a=ripgrep&b=fd' 200
check_code "catalog" GET /v1/catalog 200
ver=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$TMP/out")
check_code "catalog since" GET "/v1/catalog?since=$ver" 200
check_code "export csv" GET '/v1/export?format=csv' 200
grep -q '^day,software_id,name,devices' "$TMP/out" && ok "csv header" || bad "csv header missing"
check_code "export json" GET /v1/export 200
python3 - "$TMP/out" <<'PY' && ok "export suppresses cells below k" || { echo "FAIL - export k-min"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1])); k=d["k_min"]
assert all(r["devices"]>=k for r in d["usage_daily"])
assert all(r["observed"]>=k and r["support"]>=k for r in d["lift_edges"])
PY
# Ingestion lifecycle
SNAP=$(cat <<JSON
{"protocol":1,"install_id":"e2e-install-$STAMP","consent_version":1,"catalog_version":"$ver","distro_family":"arch","session":"wayland","window_days":30,"tools":[{"id":"ripgrep","runs_bucket":2,"focus_bucket":1},{"id":"bat","runs_bucket":1,"focus_bucket":0}],"stack":["ripgrep","bat"]}
JSON
)
check_code "snapshot ingest" POST /v1/snapshots 201 "$SNAP"
grep -q '"status":"accepted"' "$TMP/out" && ok "snapshot accepted" || bad "snapshot response"
check_code "snapshot duplicate idempotent" POST /v1/snapshots 200 "$SNAP"
grep -q '"status":"duplicate"' "$TMP/out" && ok "duplicate reported" || bad "duplicate not reported"
SNAP2='{"protocol":1,"install_id":"e2e-install-'"$STAMP"'","consent_version":1,"catalog_version":"x","tools":[{"id":"fd","runs_bucket":1,"focus_bucket":0}]}'
check_code "snapshot duplicate day" POST /v1/snapshots 200 "$SNAP2"
check_code "snapshot rejects unknown field" POST /v1/snapshots 400 '{"protocol":1,"install_id":"e2e-bad-'"$STAMP"'","consent_version":1,"catalog_version":"x","tools":[],"raw_argv":["secret"]}'
grep -q 'invalid_json\|unknown field' "$TMP/out" && ok "unknown field rejected" || bad "unknown field message"
check_code "feedback aggregate" POST /v1/feedback 202 '{"protocol":1,"install_id":"e2e-install-'"$STAMP"'","events":[{"software_id":"ripgrep","outcome":"shown","context":"search-text","position":1,"algorithm_version":"site-lift-v1"},{"software_id":"ripgrep","outcome":"accepted"}]}'
check_code "delete installation" DELETE "/v1/installations/e2e-install-$STAMP" 200
grep -q '"removed":true' "$TMP/out" && ok "installation removed" || bad "installation not removed"
check_code "forget unknown" POST /v1/forget 200 '{"install_id":"nonexistent-install-'"$STAMP"'"}'
grep -q '"removed":false' "$TMP/out" && ok "forget idempotent" || bad "forget not idempotent"
# Auth + admin lifecycle
check_code "admin requires auth" GET /admin/stats 401
if [ -n "$ADMIN" ]; then
  code=$(curl -sS -m 20 -o "$TMP/out" -w '%{http_code}' -H "authorization: Bearer $ADMIN" "$BASE/admin/stats")
  [ "$code" = "200" ] && ok "admin stats ($code)" || bad "admin stats: $code"
  code=$(curl -sS -m 20 -o "$TMP/out" -w '%{http_code}' -X POST -H "authorization: Bearer $ADMIN" -H 'content-type: application/json' --data-binary '{"patterns":["e2e-blocked-*"]}' "$BASE/admin/blocklist")
  [ "$code" = "200" ] && ok "admin blocklist ($code)" || bad "admin blocklist: $code $(head -c 160 "$TMP/out")"
  PKG='{"packages":["ripgrep","e2e-blocked-pkg"],"architecture":"x86_64","mirror":"https://ignored.example","install_id":"e2e-pkg-'$STAMP'"}'
  code=$(curl -sS -m 20 -o "$TMP/out" -w '%{http_code}' -X POST -H 'content-type: application/json' --data-binary "$PKG" "$BASE/v1/pkgstats")
  [ "$code" = "201" ] && ok "pkgstats ingest ($code)" || bad "pkgstats ingest: $code $(head -c 200 "$TMP/out")"
  python3 - "$TMP/out" <<'PY' && ok "pkgstats inventory-only + blocklist + mirror ignored" || { echo "FAIL - pkgstats semantics"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1])); assert d["inventory_only"] and d["blocked"]>=1 and d["mirror_ignored"] and d["accepted"]>=1
PY
  code=$(curl -sS -m 20 -o "$TMP/out" -w '%{http_code}' -X POST -H 'content-type: application/json' --data-binary '{"install_id":"e2e-pkg-'"$STAMP"'"}' "$BASE/v1/forget")
  [ "$code" = "200" ] && grep -q '"removed":true' "$TMP/out" && ok "pkgstats forget removes inventory" || bad "pkgstats forget: $code"
  for i in $(seq 1 12); do
    curl -sS -m 20 -o /dev/null -X POST -H 'content-type: application/json' --data-binary '{"protocol":1,"install_id":"e2e-fb-'"$STAMP"'","events":[{"software_id":"just","outcome":"shown","context":"rust-dev","position":1,"algorithm_version":"site-lift-v1"},{"software_id":"just","outcome":"accepted"}]}' "$BASE/v1/feedback"
  done
  code=$(curl -sS -m 20 -o "$TMP/out" -w '%{http_code}' -X POST -H "authorization: Bearer $ADMIN" "$BASE/admin/rebuild")
  [ "$code" = "200" ] && ok "admin rebuild ($code)" || bad "admin rebuild: $code"
  code=$(curl -sS -m 20 -o "$TMP/out" -w '%{http_code}' "$BASE/v1/lift?context=rust-dev&window=30&limit=100")
  python3 - "$TMP/out" <<'EOF2' && ok "outcome-weighted ranking applies feedback" || { echo "FAIL - outcome weighting"; FAIL=1; }
import json,sys
d=json.load(open(sys.argv[1]))
just=[e for e in d["edges"] if e["candidate"]=="just"]
assert just and just[0]["outcome_weight"]>1.0, just
assert abs(just[0]["score"] - just[0]["ci_low"]*just[0]["outcome_weight"]) < 1e-6
EOF2
  code=$(curl -sS -m 20 -o "$TMP/out" -w '%{http_code}' -H "authorization: Bearer $ADMIN" "$BASE/admin/audit")
  [ "$code" = "200" ] && ok "admin audit ($code)" || bad "admin audit: $code"
else
  echo "skip - admin lifecycle (RECCE_ADMIN_TOKEN not set)"
fi
if [ "$FAIL" -ne 0 ]; then echo "E2E FAILED"; exit 1; fi
echo "E2E PASSED"
