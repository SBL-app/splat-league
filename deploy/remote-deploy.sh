#!/usr/bin/env bash
# Partie serveur du déploiement (#38, #204), lancée par le job `deploy` de .github/workflows/cd.yml :
#   ssh <hôte> "bash -s -- <répertoire> <deploy|rollback>" < deploy/remote-deploy.sh
# Le répertoire contient docker-compose.prod.yml, deploy/, deploy.env (écrit par le CD) et le .env du serveur.
# Ordre (docs/production/deploiement.md) : verrou, pull, migrate (sauf rollback), up, attente de web healthy, prune.
# Si migrate échoue : arrêt sans redémarrage, code non nul (docs/production/migrations.md).
# Test sans Docker ni SSH : scripts/test-remote-deploy.sh.
# Le script est lu sur stdin (`bash -s`) : aucun appel docker ne doit lire stdin (`-T`, `</dev/null`),
# sinon il avalerait la suite du script et sortirait en 0 sans `up`.
set -euo pipefail

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo "usage : remote-deploy.sh <répertoire> [deploy|rollback]" >&2
  exit 2
fi
mode="${2:-deploy}"
case "$mode" in
  deploy | rollback) ;;
  *) echo "mode inconnu : $mode (deploy ou rollback)" >&2; exit 2 ;;
esac

# Sans afficher le chemin : les journaux du dépôt public sont lisibles par tous.
cd "$1" 2>/dev/null || { echo "::error::répertoire de déploiement introuvable" >&2; exit 1; }

# Verrou partagé avec l'ancienne plateforme : les deux piles ne tirent ni ne redémarrent en même temps (4 Go de mémoire).
exec 9>/tmp/sbl-deploy.lock || { echo "::error::verrou /tmp/sbl-deploy.lock inaccessible" >&2; exit 1; }
flock -w 300 9 || { echo "::error::verrou /tmp/sbl-deploy.lock toujours pris après 300 s" >&2; exit 1; }

dc() { docker compose -f docker-compose.prod.yml --env-file .env --env-file deploy.env -p league "$@" </dev/null; }

echo "== pull"
dc pull
if [ "$mode" = deploy ]; then
  # migrate est dans le profil « tools », ignoré par le pull précédent.
  dc --profile tools pull migrate
  echo "== migrate"
  if ! dc run -T --rm migrate; then
    echo "::error::migrate a échoué : aucun service redémarré, l'ancien code tourne toujours" >&2
    exit 1
  fi
else
  echo "== migrate sauté (retour arrière : on ne dé-migre pas)"
fi

echo "== up"
dc up -d --remove-orphans

# HEALTH_TIMEOUT : paramétrable pour le test seulement.
timeout="${HEALTH_TIMEOUT:-90}"
echo "== attente de web healthy (${timeout} s max)"
deadline=$((SECONDS + timeout))
status=""
while [ "$SECONDS" -lt "$deadline" ]; do
  id=$(dc ps -q web || true)
  status=$(docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{end}}' "$id" </dev/null 2>/dev/null || true)
  [ "$status" = healthy ] && break
  sleep 3
done
if [ "$status" != healthy ]; then
  # Pas de `logs` : ils finiraient dans les journaux publics du workflow.
  echo "::error::web n'est pas healthy après ${timeout} s (dernier état : ${status:-inconnu})" >&2
  dc ps
  exit 1
fi

echo "== prune"
docker image prune -f </dev/null
echo "Déploiement ($mode) terminé."
