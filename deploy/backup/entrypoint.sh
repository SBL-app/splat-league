#!/bin/sh
# Écrit la crontab depuis BACKUP_CRON, propage l'environnement (crond ne le transmet pas), lance crond au premier plan.
set -eu

cron=${BACKUP_CRON:-30 3 * * *}

# Seules les variables utiles, dans un fichier lisible par root seul (DATABASE_URL contient un mot de passe).
umask 077
export -p | grep -E '^export (DATABASE_URL|TZ|BACKUP_[A-Z_]+|ALERT_DISCORD_WEBHOOK)=' > /etc/backup.env || true
mkdir -p /etc/crontabs "${BACKUP_DIR:-/backups}"
echo "$cron . /etc/backup.env; /usr/local/bin/backup.sh > /proc/1/fd/1 2>&1" > /etc/crontabs/root
echo "entrypoint: cron « $cron » (TZ=${TZ:-})"

if [ "${BACKUP_RUN_ON_START:-0}" = 1 ]; then
  (/usr/local/bin/backup.sh || true) &
fi

exec crond -f -l 8 -L /dev/stdout
