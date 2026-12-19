#!/usr/bin/env bash
# Smoke test de l'image `migrate` : Postgres jetable, migration, comptage, idempotence.
set -euo pipefail

cd "$(dirname "$0")/.."

suffix="$$-$RANDOM"
network="splat-smoke-net-$suffix"
pg="splat-smoke-pg-$suffix"
image="splat-league-migrate:smoke-$suffix"
# Identifiants jetables, propres à ce test (aucun secret réel).
url="postgres://postgres:smoke@$pg:5432/postgres"

cleanup() {
  docker rm -f "$pg" >/dev/null 2>&1 || true
  docker network rm "$network" >/dev/null 2>&1 || true
  docker rmi -f "$image" >/dev/null 2>&1 || true
}
trap cleanup EXIT

docker network create "$network" >/dev/null
docker run -d --name "$pg" --network "$network" \
  -e POSTGRES_PASSWORD=smoke docker.io/library/postgres:17-alpine >/dev/null

echo "==> Build de l'image migrate"
docker build --target migrate -t "$image" .

echo "==> Attente de Postgres"
for _ in $(seq 1 60); do
  if docker exec "$pg" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1; then ready=1; break; fi
  sleep 1
done
[ "${ready:-0}" = 1 ] || { echo "Postgres n'est pas prêt" >&2; docker logs "$pg" >&2; exit 1; }
# Le serveur redémarre une fois à l'init de l'image : on revalide après un court délai.
sleep 2
docker exec "$pg" pg_isready -U postgres -h 127.0.0.1 >/dev/null

migrate() {
  docker run --rm --network "$network" -e DATABASE_URL="$url" "$image"
}
count_applied() {
  docker exec "$pg" psql -U postgres -tAc 'select count(*) from _sqlx_migrations where success'
}

expected=$(find crates/db/migrations -name '*.sql' | wc -l)
[ "$expected" -gt 0 ] || { echo "Journal de migrations vide" >&2; exit 1; }

echo "==> Première migration"
migrate
applied=$(count_applied)
[ "$applied" -eq "$expected" ] || { echo "Attendu $expected migrations, trouvé $applied" >&2; exit 1; }

echo "==> Seconde migration (idempotence)"
migrate
applied2=$(count_applied)
[ "$applied2" -eq "$expected" ] || { echo "Après relance : attendu $expected, trouvé $applied2" >&2; exit 1; }

echo "==> Vérifications de l'image"
user=$(docker run --rm --entrypoint id "$image" -u)
[ "$user" != 0 ] || { echo "L'image tourne en root" >&2; exit 1; }
if docker run --rm --entrypoint sh "$image" -c 'test -e /usr/local/bin/splat-web'; then
  echo "L'image migrate contient le binaire web" >&2; exit 1
fi
# etl (reprise des données) embarqué : sans argument, usage et code 2.
set +e
etl_out=$(docker run --rm "$image" etl 2>&1)
etl_code=$?
set -e
[ "$etl_code" -eq 2 ] || { echo "etl sans argument : code $etl_code, attendu 2" >&2; echo "$etl_out" >&2; exit 1; }
grep -q 'usage : etl' <<<"$etl_out" || { echo "etl sans argument : usage absent" >&2; echo "$etl_out" >&2; exit 1; }

echo "OK : $expected migration(s) appliquée(s), relance idempotente."
