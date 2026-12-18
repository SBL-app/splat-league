#!/bin/sh
# Dump -> vérification -> empreinte -> rotation -> signal.
# Connexion : DATABASE_URL. Voir docs/production/sauvegarde.md.
set -eu

dir=${BACKUP_DIR:-/backups}
keep_daily=${BACKUP_KEEP_DAILY:-7}
keep_weekly=${BACKUP_KEEP_WEEKLY:-4}
weekly_day=${BACKUP_WEEKLY_DAY:-7}          # 1 = lundi … 7 = dimanche (date +%u)
level=${BACKUP_COMPRESSION_LEVEL:-6}
: "${DATABASE_URL:?DATABASE_URL non défini}"

notified=0
name=
fail() {
  echo "backup: ÉCHEC : $*" >&2
  notified=1
  notify.sh fail "$*"
  exit 1
}

mkdir -p "$dir/daily" "$dir/weekly" "$dir/invalid" "$dir/.tmp"

# Un seul dump à la fois (cron + démarrage, ou lancement manuel).
exec 9>"$dir/.lock"
flock -n 9 || { echo "backup: un autre dump est en cours, abandon" >&2; exit 0; }

# Toute sortie en erreur non annoncée (sha256sum, mv, ln, du…) : alerte + nettoyage des restes de .tmp.
on_exit() {
  rc=$?
  trap - EXIT
  [ "$rc" -ne 0 ] || exit 0
  [ -z "$name" ] || rm -f "$dir/.tmp/$name"*
  [ "$notified" = 1 ] || { echo "backup: ÉCHEC inattendu (code $rc)" >&2; notify.sh fail "erreur inattendue (code $rc) pendant la sauvegarde"; }
  exit "$rc"
}
trap on_exit EXIT

name=splat-$(date +%Y%m%dT%H%M%S)
while [ -e "$dir/daily/$name.dump" ]; do sleep 1; name=splat-$(date +%Y%m%dT%H%M%S); done
tmp=$dir/.tmp/$name.dump

echo "backup: dump $name"
# --no-owner/--no-privileges : la restauration ne dépend pas des rôles du serveur d'origine.
pg_dump --format=custom --compress="$level" --no-owner --no-privileges \
  --file="$tmp" "$DATABASE_URL" || { rm -f "$tmp"; fail "pg_dump a échoué (base injoignable ?)"; }

# Vérification d'intégrité : un dump invalide est mis de côté, hors rétention.
if ! pg_restore --list "$tmp" >/dev/null 2>&1; then
  mv "$tmp" "$dir/invalid/$name.dump"
  fail "dump invalide, mis de côté dans invalid/$name.dump"
fi

(cd "$dir/.tmp" && sha256sum "$name.dump" > "$name.dump.sha256")
mv "$tmp.sha256" "$dir/daily/$name.dump.sha256"
mv "$tmp" "$dir/daily/$name.dump"
dump=$dir/daily/$name.dump

# Hebdomadaire : lien physique, le fichier survit à la rotation quotidienne.
if [ "$(date +%u)" = "$weekly_day" ]; then
  ln -f "$dump" "$dir/weekly/$name.dump"
  ln -f "$dump.sha256" "$dir/weekly/$name.dump.sha256"
fi

# Rotation : on garde les N plus récents (les noms se trient chronologiquement).
rotate() { # dossier, nombre à garder
  ls -1 "$1" | grep '\.dump$' | sort -r | tail -n +"$(($2 + 1))" | while read -r f; do
    rm -f "$1/$f" "$1/$f.sha256"
  done
}
rotate "$dir/daily" "$keep_daily"
rotate "$dir/weekly" "$keep_weekly"

size=$(du -h "$dump" | cut -f1)
echo "backup: OK $dump ($size)"

# Crochet de copie hors serveur : le dump est déjà conservé, un échec du crochet est signalé.
if [ -n "${BACKUP_POST_HOOK:-}" ]; then
  sh -c "$BACKUP_POST_HOOK" backup-hook "$dump" || fail "crochet BACKUP_POST_HOOK en échec (dump conservé : $name)"
fi

notify.sh ok "dump $name ($size)"
