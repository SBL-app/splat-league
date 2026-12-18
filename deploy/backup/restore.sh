#!/bin/sh
# Restauration d'un dump. Par défaut : dans une base NEUVE, la cible n'est jamais touchée.
#   restore.sh list                         liste les dumps
#   restore.sh [DUMP|latest] [-d BASE]      restaure dans une base neuve (défaut : restore_AAAAMMJJ_HHMMSS)
#   restore.sh [DUMP|latest] --overwrite    restaure DANS la base de DATABASE_URL, après confirmation par saisie de son nom
# DUMP = chemin ou nom de fichier sous $BACKUP_DIR. Connexion : DATABASE_URL (rôle autorisé à créer une base).
set -eu

dir=${BACKUP_DIR:-/backups}
: "${DATABASE_URL:?DATABASE_URL non défini}"

die() { echo "restore: $*" >&2; exit 1; }

# Même URL, autre base (le reste de la chaîne de connexion est conservé).
url_for() { printf '%s' "$DATABASE_URL" | sed -E "s#^([a-z]+://[^/]*/)[^?]*#\\1$1#"; }
current_db=$(printf '%s' "$DATABASE_URL" | sed -E 's#^[a-z]+://[^/]*/([^?]*).*#\1#')

if [ "${1:-}" = list ]; then
  for k in daily weekly invalid; do
    echo "== $k"
    ls -1 "$dir/$k" 2>/dev/null | grep '\.dump$' | sort -r || true
  done
  exit 0
fi

dump=${1:-latest}; [ $# -gt 0 ] && shift
target=; overwrite=0
while [ $# -gt 0 ]; do
  case $1 in
    -d) target=${2:?-d demande un nom de base}; shift 2 ;;
    --overwrite) overwrite=1; shift ;;
    *) die "option inconnue : $1" ;;
  esac
done

if [ "$dump" = latest ]; then
  latest=$(ls -1 "$dir/daily" 2>/dev/null | grep '\.dump$' | sort | tail -n 1 || true)
  [ -n "$latest" ] || die "aucun dump dans $dir/daily"
  dump=$dir/daily/$latest
fi
for c in "$dump" "$dir/daily/$dump" "$dir/weekly/$dump"; do [ -f "$c" ] && { dump=$c; break; }; done
[ -f "$dump" ] || die "dump introuvable : $dump"

# Intégrité avant toute écriture.
[ -f "$dump.sha256" ] || die "empreinte $dump.sha256 absente"
(cd "$(dirname "$dump")" && sha256sum -c "$(basename "$dump").sha256" >/dev/null) || die "empreinte SHA-256 invalide"
pg_restore --list "$dump" >/dev/null || die "dump illisible"

if [ "$overwrite" = 1 ]; then
  [ -z "$target" ] || die "--overwrite et -d sont exclusifs"
  echo "ATTENTION : la base « $current_db » va être écrasée par $dump."
  printf 'Saisir le nom de la base pour confirmer : '
  read -r answer || answer=
  [ "$answer" = "$current_db" ] || die "confirmation incorrecte, rien n'a été modifié"
  pg_restore --clean --if-exists --no-owner --no-privileges --exit-on-error --single-transaction \
    --dbname="$DATABASE_URL" "$dump"
  echo "restore: base « $current_db » restaurée depuis $dump"
else
  : "${target:=restore_$(date +%Y%m%d_%H%M%S)}"
  case $target in *[!a-zA-Z0-9_]*) die "nom de base invalide (a-z, 0-9, _) : $target" ;; esac
  [ "$target" != "$current_db" ] || die "la base cible est celle de DATABASE_URL : utiliser --overwrite"
  exists=$(psql "$DATABASE_URL" -tAc "SELECT 1 FROM pg_database WHERE datname = '$target'")
  [ -z "$exists" ] || die "la base « $target » existe déjà, rien n'a été modifié"
  psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -c "CREATE DATABASE \"$target\"" >/dev/null
  pg_restore --no-owner --no-privileges --exit-on-error --dbname="$(url_for "$target")" "$dump" \
    || die "échec de pg_restore ; la base « $target » est à supprimer (DROP DATABASE)"
  echo "restore: base neuve « $target » restaurée depuis $dump"
fi
