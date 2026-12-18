#!/usr/bin/env bash
# Test de bout en bout de la sauvegarde : Postgres jetable, migrations, données, dump, restauration, comparaison,
# rotation, alertes. Sans secret. Variables : DOCKER (défaut docker), MIGRATE_IMAGE (image `migrate` déjà construite).
set -euo pipefail

cd "$(dirname "$0")/../.."
D=${DOCKER:-docker}
suffix="$$-$RANDOM"
net="splat-bk-net-$suffix"; pg="splat-bk-pg-$suffix"; mock="splat-bk-mock-$suffix"; vol="splat-bk-vol-$suffix"; vol2="splat-bk-vol2-$suffix"; prod="splat-bk-prod-$suffix"
img="splat-league-backup:test-$suffix"
# Identifiants jetables propres à ce test.
url="postgres://postgres:test@$pg:5432/src"
alerts=(-e BACKUP_UPTIME_KUMA_PUSH_URL="http://$mock:8080/api/push/FAKETOKEN" -e ALERT_DISCORD_WEBHOOK="http://$mock:8080/webhook/FAKE")

built_migrate=
cleanup() {
  $D rm -f "$pg" "$mock" "$prod" >/dev/null 2>&1 || true
  $D volume rm -f "$vol" "$vol2" >/dev/null 2>&1 || true
  $D network rm "$net" >/dev/null 2>&1 || true
  $D rmi -f "$img" ${built_migrate:+"$built_migrate"} >/dev/null 2>&1 || true
}
trap cleanup EXIT
fail() { echo "ÉCHEC : $*" >&2; exit 1; }
psql_in() { $D exec -i "$pg" psql -U postgres -v ON_ERROR_STOP=1 -tA "$@"; }
backup_run() { $D run --rm --network "$net" -v "$vol:/backups" -e DATABASE_URL="${DB_URL:-$url}" "$@" --entrypoint backup.sh "$img"; }
tool() { $D run --rm -i --network "$net" -v "$vol:/backups" -e DATABASE_URL="$url" --entrypoint "$@"; }

$D network create "$net" >/dev/null
$D volume create "$vol" >/dev/null
$D run -d --name "$pg" --network "$net" -e POSTGRES_PASSWORD=test docker.io/library/postgres:17-alpine >/dev/null
# Faux serveur d'alertes : journalise méthode, chemin et corps de chaque requête.
$D run -d --name "$mock" --network "$net" docker.io/library/python:3-alpine python3 -u -c '
import http.server
class H(http.server.BaseHTTPRequestHandler):
    def _r(self):
        n = int(self.headers.get("content-length") or 0)
        print("REQ", self.command, self.path, self.rfile.read(n).decode(), flush=True)
        self.send_response(200); self.end_headers()
    do_GET = do_POST = _r
    def log_message(self, *a): pass
http.server.HTTPServer(("", 8080), H).serve_forever()' >/dev/null

echo "==> Build de l'image backup"
$D build -t "$img" deploy/backup

echo "==> Attente de Postgres"
for _ in $(seq 1 60); do
  $D exec "$pg" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1 && ok=1 && break
  sleep 1
done
[ "${ok:-0}" = 1 ] || fail "Postgres n'est pas prêt"
sleep 2 # redémarrage unique de l'init de l'image
psql_in -c 'CREATE DATABASE src' >/dev/null

echo "==> Migrations (image migrate)"
if [ -z "${MIGRATE_IMAGE:-}" ]; then
  MIGRATE_IMAGE="splat-league-migrate:bk-$suffix"; built_migrate=$MIGRATE_IMAGE
  $D build --target migrate -t "$MIGRATE_IMAGE" .
fi
$D run --rm --network "$net" -e DATABASE_URL="$url" "$MIGRATE_IMAGE"

echo "==> Jeu de données minimal"
psql_in -d src >/dev/null <<'SQL'
INSERT INTO organizations (id, discord_guild_id, name) VALUES ('00000000-0000-0000-0000-000000000001', 'guild-test', 'Org test');
INSERT INTO leagues (id, organization_id, name) VALUES ('00000000-0000-0000-0000-000000000002', '00000000-0000-0000-0000-000000000001', 'Ligue test');
INSERT INTO seasons (id, organization_id, league_id, name, status, first_monday)
  VALUES ('00000000-0000-0000-0000-000000000003', '00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000002', 'Saison 1', 'running', '2026-01-05');
INSERT INTO divisions (id, organization_id, season_id, rank, name)
  VALUES ('00000000-0000-0000-0000-000000000004', '00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000003', 1, 'Division 1');
INSERT INTO teams (id, organization_id, name) VALUES
  ('00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000001', 'Équipe A'),
  ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000001', 'Équipe B');
INSERT INTO season_teams (id, organization_id, season_id, team_id, division_id) VALUES
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000003', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000004'),
  ('00000000-0000-0000-0000-0000000000b2', '00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000003', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000004');
INSERT INTO weeks (id, organization_id, division_id, index, starts_at, ends_at)
  VALUES ('00000000-0000-0000-0000-000000000005', '00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000004', 1, '2026-01-05', '2026-01-12');
INSERT INTO matches (id, organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status)
  VALUES ('00000000-0000-0000-0000-000000000006', '00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000004',
          '00000000-0000-0000-0000-000000000005', '00000000-0000-0000-0000-000000000005',
          '00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000b2', 'validated');
INSERT INTO games (organization_id, match_id, number, mode, stage, winner) VALUES
  ('00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000006', 1, 'Zones', 'Stage 1', 'A'),
  ('00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000006', 2, 'Tour', 'Stage 2', 'B'),
  ('00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000006', 3, 'Mission', 'Stage 3', 'A');
SQL

counts() { # base -> « table|lignes » pour chaque table de public (dont _sqlx_migrations)
  psql_in -d "$1" <<'SQL'
SELECT format('SELECT %L, count(*) FROM public.%I', tablename, tablename) FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename \gexec
SQL
}
src_counts=$(counts src)
grep -q '^matches|1$' <<<"$src_counts" || fail "jeu de données absent de la source"
grep -q '^_sqlx_migrations|[1-9]' <<<"$src_counts" || fail "_sqlx_migrations vide ou absente"

echo "==> Dump (backup.sh) avec alertes factices"
backup_run "${alerts[@]}"
log=$($D logs "$mock")
grep -q 'REQ GET /api/push/FAKETOKEN?status=up&msg=' <<<"$log" || fail "signal Uptime Kuma de succès non reçu"

echo "==> Restauration dans une base neuve"
tool restore.sh "$img" latest -d dst
dst_counts=$(counts dst)
[ "$src_counts" = "$dst_counts" ] || { diff <(echo "$src_counts") <(echo "$dst_counts") >&2 || true; fail "comptes de lignes différents"; }
echo "$src_counts" | tr '\n' ' '; echo

echo "==> restore.sh ne peut pas écraser la base cible"
if tool restore.sh "$img" latest -d src 2>/dev/null; then fail "restauration vers la base source acceptée"; fi
if tool restore.sh "$img" latest -d dst 2>/dev/null; then fail "restauration vers une base existante acceptée"; fi
if echo "mauvais" | tool restore.sh "$img" latest --overwrite 2>/dev/null; then fail "--overwrite accepté sans bonne confirmation"; fi
[ "$(counts src)" = "$src_counts" ] || fail "la base source a été modifiée"
psql_in -d src -c "DELETE FROM games" >/dev/null
echo src | tool restore.sh "$img" latest --overwrite >/dev/null
[ "$(counts src)" = "$src_counts" ] || fail "--overwrite confirmé n'a pas restauré la source"

echo "==> Rotation (BACKUP_KEEP_DAILY=2, 3 exécutions de plus)"
for _ in 1 2 3; do backup_run -e BACKUP_KEEP_DAILY=2; done
n=$(tool sh "$img" -c 'ls /backups/daily | grep -c "\.dump$"')
[ "$n" = 2 ] || fail "attendu 2 dumps quotidiens, trouvé $n"
n=$(tool sh "$img" -c 'ls /backups/daily | grep -c "\.sha256$"')
[ "$n" = 2 ] || fail "attendu 2 empreintes, trouvé $n"

echo "==> Crochet BACKUP_POST_HOOK"
backup_run -e BACKUP_POST_HOOK='echo "$1" > /backups/hook.out' >/dev/null
tool sh "$img" -c 'grep -q "^/backups/daily/splat-.*\.dump$" /backups/hook.out' || fail "crochet non exécuté avec le chemin du dump"

echo "==> Échec de pg_dump : code non nul et alerte"
if DB_URL="postgres://postgres:test@introuvable.invalid:5432/src" backup_run "${alerts[@]}" 2>/dev/null; then
  fail "backup.sh a réussi sur une base injoignable"
fi
log=$($D logs "$mock")
grep -q 'REQ GET /api/push/FAKETOKEN?status=down&msg=' <<<"$log" || fail "signal Uptime Kuma 'down' non reçu"
grep -q 'REQ POST /webhook/FAKE .*Sauvegarde Postgres en échec' <<<"$log" || fail "webhook Discord non reçu"

echo "==> Échec inattendu (sha256sum en échec) : alerte et .tmp nettoyé"
if $D run --rm --network "$net" -v "$vol:/backups" -e DATABASE_URL="$url" "${alerts[@]}" --entrypoint sh "$img" -c \
  'mkdir /fk && printf "#!/bin/sh\nexit 1\n" > /fk/sha256sum && chmod +x /fk/sha256sum && PATH=/fk:$PATH backup.sh' 2>/dev/null; then
  fail "backup.sh a réussi malgré sha256sum en échec"
fi
log=$($D logs "$mock")
grep -q 'REQ GET /api/push/FAKETOKEN?status=down&msg=erreur' <<<"$log" || fail "alerte d'erreur inattendue non reçue"
n=$(tool sh "$img" -c 'ls -A /backups/.tmp | wc -l')
[ "$n" = 0 ] || fail ".tmp non nettoyé ($n fichiers)"

echo "==> Chemin de production : entrypoint réel + BACKUP_RUN_ON_START=1"
$D volume create "$vol2" >/dev/null
$D run -d --name "$prod" --network "$net" -v "$vol2:/backups" -e DATABASE_URL="$url" -e BACKUP_RUN_ON_START=1 "$img" >/dev/null
found=0
for _ in $(seq 1 60); do
  if $D run --rm -v "$vol2:/backups" --entrypoint sh "$img" -c 'ls /backups/daily | grep -q "\.dump$"' 2>/dev/null; then found=1; break; fi
  sleep 1
done
[ "$found" = 1 ] || { $D logs "$prod" >&2 || true; fail "aucun dump produit par l'entrypoint réel en 60 s"; }
for _ in $(seq 1 30); do # « OK » est journalisé juste après l'apparition du fichier
  log=$($D logs "$prod"); grep -q 'backup: OK' <<<"$log" && break; sleep 1
done
grep -q 'backup: OK' <<<"$log" || fail "journal du conteneur de production sans « backup: OK »"

echo "OK : restauration identique ligne pour ligne, rotation, crochet et alertes vérifiés."
