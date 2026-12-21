#!/usr/bin/env bash
# Test de deploy/remote-deploy.sh sans Docker ni SSH (#204) : un faux `docker` dans le PATH consigne
# chaque appel ; FAIL_MIGRATE=1 fait échouer migrate, FAKE_HEALTH fixe l'état de web. Appelé par le job `ci`.
# Le script est lancé comme en production (`bash -s` sur stdin) : un appel docker qui lit stdin le tronquerait.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
# Dossier temporaire laissé à /tmp si trash-put manque (runner jetable en CI).
trap 'trash-put "$work" 2>/dev/null || true' EXIT

mkdir "$work/bin" "$work/app"
cat >"$work/bin/docker" <<'STUB'
#!/usr/bin/env bash
# Lit stdin comme le vrai `docker compose run` sans -T : avalerait le script lu par `bash -s`.
[ -t 0 ] || cat >/dev/null
echo "docker $*" >>"$CALLS"
case "$*" in
  *" run -T --rm migrate"*) [ "${FAIL_MIGRATE:-0}" = 1 ] && exit 1 ;;
  *" ps -q web") echo fake-web-id ;;
  inspect*) echo "${FAKE_HEALTH:-healthy}" ;;
esac
exit 0
STUB
chmod +x "$work/bin/docker"
export PATH="$work/bin:$PATH" CALLS="$work/calls"

fail() { echo "ÉCHEC : $*" >&2; cat "$CALLS" >&2; exit 1; }
run() { : >"$CALLS"; code=0; bash -s -- "$work/app" "$@" <"$root/deploy/remote-deploy.sh" >/dev/null 2>&1 || code=$?; }
has() { grep -qF -- "$1" "$CALLS"; }

# 1. Déploiement normal : pull, migrate, up, prune, dans cet ordre.
FAIL_MIGRATE=0 run deploy
[ "$code" -eq 0 ] || fail "déploiement normal : code $code"
order=$({ grep -oE 'pull( migrate)?$|run -T --rm migrate|up -d --remove-orphans|image prune -f' "$CALLS" || true; } | tr '\n' '|')
[ "$order" = "pull|pull migrate|run -T --rm migrate|up -d --remove-orphans|image prune -f|" ] || fail "ordre inattendu : $order"
has "--env-file .env --env-file deploy.env -p league" || fail "options compose absentes"

# 2. migrate échoue : code non nul, ni up ni prune.
FAIL_MIGRATE=1 run deploy
[ "$code" -ne 0 ] || fail "migrate en échec : code 0"
has "run -T --rm migrate" || fail "migrate non lancé"
if has " up "; then fail "up lancé malgré l'échec de migrate"; fi
if has "image prune"; then fail "prune lancé malgré l'échec de migrate"; fi

# 3. Retour arrière : migrate jamais touché (même s'il échouerait), up lancé.
FAIL_MIGRATE=1 run rollback
[ "$code" -eq 0 ] || fail "retour arrière : code $code"
if has "migrate"; then fail "migrate touché en retour arrière"; fi
has "up -d --remove-orphans" || fail "up absent en retour arrière"

# 4. web jamais healthy : code non nul, pas de prune.
FAIL_MIGRATE=0 FAKE_HEALTH=starting HEALTH_TIMEOUT=1 run deploy
[ "$code" -ne 0 ] || fail "web pas healthy : code 0"
has "up -d --remove-orphans" || fail "up absent avant l'attente de santé"
if has "image prune"; then fail "prune lancé alors que web n'est pas healthy"; fi

# 5. Mode inconnu refusé avant tout appel.
run nimportequoi
{ [ "$code" -eq 2 ] && [ ! -s "$CALLS" ]; } || fail "mode inconnu accepté"

echo "remote-deploy.sh : OK (5 cas)"
