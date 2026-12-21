#!/usr/bin/env bash
# Garde-fou (#38, #203) : un workflow qui lit un secret autre que GITHUB_TOKEN ne doit jamais
# être déclenchable par pull_request, pull_request_target ou workflow_run (dépôt public, forks).
# Volontairement grossier : une simple mention suffit à échouer, un faux positif se corrige à la main.
set -euo pipefail

dir="${1:-.github/workflows}"
status=0

for file in "$dir"/*.yml "$dir"/*.yaml; do
  [ -e "$file" ] || continue
  # Lignes de commentaire ignorées ; contextes GitHub insensibles à la casse.
  body=$(grep -vE '^[[:space:]]*#' "$file" || true)
  secrets=$(grep -oiE 'secrets[[:space:]]*(\.[[:space:]]*[a-z_][a-z0-9_-]*|\[)|secrets:[[:space:]]*inherit' <<<"$body" \
    | grep -viE '^secrets[[:space:]]*\.[[:space:]]*github_token$' | sort -u || true)
  if [ -n "$secrets" ] && grep -qiE '(^|[^a-z0-9_])(pull_request(_target)?|workflow_run)([^a-z0-9_]|$)' <<<"$body"; then
    echo "::error file=$file::secret(s) $(tr '\n' ' ' <<<"$secrets")dans un workflow déclenchable par pull_request/pull_request_target/workflow_run"
    status=1
  fi
done

[ "$status" -eq 0 ] && echo "Déclencheurs des workflows : OK"
exit "$status"
