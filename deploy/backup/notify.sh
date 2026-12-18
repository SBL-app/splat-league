#!/bin/sh
# Usage : notify.sh ok|fail "message"
# Sonde push Uptime Kuma (ok -> up, fail -> down) + webhook Discord (fail seulement).
# Les deux URL sont optionnelles ; ne sort jamais en erreur (une alerte ratée ne doit pas masquer le résultat).
status=${1:-fail}
msg=$(printf '%s' "${2:-}" | tr -d '"\\\r' | tr '\n' ' ' | cut -c1-500)

if [ -n "${BACKUP_UPTIME_KUMA_PUSH_URL:-}" ]; then
  [ "$status" = ok ] && kuma=up || kuma=down
  curl -fsS --max-time 10 -G "${BACKUP_UPTIME_KUMA_PUSH_URL%%\?*}" \
    --data-urlencode "status=$kuma" --data-urlencode "msg=$msg" >/dev/null \
    || echo "notify: échec de la sonde Uptime Kuma" >&2
fi

if [ "$status" != ok ] && [ -n "${ALERT_DISCORD_WEBHOOK:-}" ]; then
  curl -fsS --max-time 10 -H 'Content-Type: application/json' \
    -d "{\"content\":\"Sauvegarde Postgres en échec : $msg\"}" "$ALERT_DISCORD_WEBHOOK" >/dev/null \
    || echo "notify: échec du webhook Discord" >&2
fi
exit 0
