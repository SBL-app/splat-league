# Image `backup` : dump Postgres quotidien (crond), vérification, rotation, signal.
# Même version majeure que le serveur (PostgreSQL 17, SPEC.md §14) ; digest = index multi-arch de 17-alpine.
FROM docker.io/library/postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325
RUN apk add --no-cache curl tini tzdata
ENV TZ=Europe/Paris \
    BACKUP_DIR=/backups
COPY entrypoint.sh backup.sh restore.sh notify.sh /usr/local/bin/
RUN chmod 0755 /usr/local/bin/entrypoint.sh /usr/local/bin/backup.sh /usr/local/bin/restore.sh /usr/local/bin/notify.sh
VOLUME /backups
# crond exige root ; les dumps sont donc écrits par root dans le bind mount.
ENTRYPOINT ["/sbin/tini", "--", "/usr/local/bin/entrypoint.sh"]
