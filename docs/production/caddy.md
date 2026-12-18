# Caddy

Caddy est le reverse proxy HTTPS de la production (SPEC.md §14). Configuration :
`deploy/caddy/Caddyfile`, validée en CI (`caddy validate` puis `caddy fmt --diff`, valeurs d'exemple).
Le service Compose (ports, volumes, réseaux, profil) est défini par #35.

## Variables

| Nom | Rôle |
|---|---|
| `SITE_DOMAIN` | site public, proxy vers `web:3000` |
| `LEGACY_API_DOMAIN` | ancienne API, redirection 308 vers le site |
| `MONITORING_DOMAIN` | supervision, proxy vers `uptime-kuma:3001` (#40) |
| `ACME_EMAIL` | contact Let's Encrypt |
| `ACME_CA` | optionnelle ; **non définie en production** (Let's Encrypt de production), URL de l'environnement de test pour une répétition. Définie mais vide, elle fait échouer Caddy : ne jamais écrire `ACME_CA:-` ni `ACME_CA=` dans Compose ou `.env` |

## Noms servis

| Nom aujourd'hui | Après la bascule |
|---|---|
| `baguette-league.eu` | site, reverse proxy vers `web` |
| `api.baguette-league.eu` | redirection permanente (308) vers le même chemin sur `https://baguette-league.eu` (`{uri}` conservé) ; l'ancienne API n'existe plus, le nom garde un certificat valide pour éviter des erreurs TLS chez des clients restés en cache |
| domaine de supervision | reverse proxy vers `uptime-kuma:3001` |

Pas de `www.` : il n'est pas servi aujourd'hui, et un nom sans enregistrement DNS ferait échouer l'émission en boucle.

## Certificats

- Les certificats sont **réémis par Caddy**, pas repris de Traefik : les formats de stockage ACME diffèrent et l'émission est automatique et rapide (les DNS ne changent pas et pointent déjà sur le serveur).
- Ils sont stockés dans le volume **`caddy_data`**. **Ne jamais le supprimer entre deux tentatives de bascule** : une seconde tentative réutilise les certificats déjà émis, ce qui protège des limites de Let's Encrypt (5 certificats identiques par semaine).
- Le volume de certificats de **Traefik n'est pas touché** : il reste valide pour le retour en arrière, sans réémission. Retour en arrière : arrêter Caddy, redémarrer Traefik (#41).
- Première émission : Caddy obtient chaque certificat au premier démarrage (défi HTTP-01 ou TLS-ALPN-01) ; pendant quelques secondes, un nom peut répondre une erreur TLS. Caddy ne démarre qu'à la bascule, Traefik occupant encore les ports 80 et 443.

## Répétition

- Contre l'environnement de test de Let's Encrypt : `ACME_CA=https://acme-staging-v02.api.letsencrypt.org/directory`. Ces certificats ne sont pas reconnus par les navigateurs ; utiliser un volume `caddy_data` jetable pour ne pas les mêler à ceux de production.
- En local : ajouter `tls internal` dans les blocs de site (autorité locale, sans ACME), avec des noms en `.test` ou `localhost`.
