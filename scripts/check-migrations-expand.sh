#!/usr/bin/env bash
# Échoue si une migration ajoutée par la PR contient une instruction destructrice
# sans ligne `-- contract: <justification>`. Voir docs/production/migrations.md.
set -euo pipefail

cd "$(dirname "$0")/.."

if [ -n "${GITHUB_BASE_REF:-}" ]; then
  base="origin/$GITHUB_BASE_REF...HEAD"
else
  base="HEAD~1...HEAD"
fi

pattern='drop[[:space:]]+table|drop[[:space:]]+column|rename[[:space:]]+column|rename[[:space:]]+to|alter[[:space:]]+column[^;]*[[:space:]]type[[:space:]]|set[[:space:]]+not[[:space:]]+null'
# Capture d'abord : un échec de git diff (réf. absente) doit faire échouer le script (set -e).
files=$(git diff --name-only --diff-filter=A "$base" -- 'crates/db/migrations/*.sql')
status=0
while IFS= read -r file; do
  [ -n "$file" ] || continue
  if grep -qiE '^[[:space:]]*--[[:space:]]*contract:[[:space:]]*[^[:space:]]' "$file"; then continue; fi
  # Les commentaires `--` ne comptent pas comme instructions.
  hit=$(sed 's/--.*//' "$file" | grep -iEo "$pattern" | head -n1 || true)
  if [ -n "$hit" ]; then
    echo "::error file=$file::migration destructrice « $hit » sans ligne « -- contract: <justification> » (voir docs/production/migrations.md)" >&2
    echo "$file : « $hit » — expand/contract, voir docs/production/migrations.md" >&2
    status=1
  fi
done <<<"$files"

exit $status
