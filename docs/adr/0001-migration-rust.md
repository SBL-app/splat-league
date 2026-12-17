# ADR 0001 — Réécriture du projet en Rust

- **Statut** : proposé
- **Date** : 2026-12-17
- **Concerne** : SPEC §11 (bot), §12 (site), §14 (stack), §15 (exploitation)

## Contexte

Le projet est un monorepo pnpm en TypeScript (~7 000 lignes au 2026-12-17) :

- `apps/web` : React Router v7 en mode framework. **Pas d'API séparée** : les loaders et actions lisent et écrivent la base via `packages/db`.
- `apps/bot` : discord.js, à peine amorcé (organisation par serveur, `/statut`).
- `packages/db` : Drizzle + PostgreSQL 17, services métier (administration, équipes, pseudos).
- `packages/core` : règles pures, dates avec `date-fns` / `@date-fns/tz`.
- `apps/worker` : import SplatNet 3 (v2), non déployé.

On veut savoir si tout le projet peut passer en Rust, bot et interface compris, et à quel prix.

## Décision proposée

Réécrire le projet dans un **workspace cargo** qui reprend le découpage actuel :

```
crates/
  core/    règles métier pures
  db/      accès PostgreSQL (sqlx), services métier, migrations
  web/     site (axum)
  bot/     bot Discord (serenity + poise)
  worker/  import SplatNet 3 (v2)
```

### Bot : serenity + poise

Tout ce que demande le §11 est couvert par serenity :

- création de catégorie et de salons, permissions par salon ;
- fils privés, ajout de membres à un fil ;
- commandes slash (déclaration et enregistrement par poise) ;
- composants (boutons, menus) pour rappels, pick/ban, saisie des scores.

twilight est écarté : plus modulaire mais plus bas niveau, rien dans le §11 ne justifie ce coût.

### Site : axum + gabarits côté serveur + htmx

- Rendu HTML côté serveur avec `askama` (gabarits vérifiés à la compilation).
- Interactivité ponctuelle avec htmx (formulaires du back-office, file « à traiter », bascule de thème).
- CSS inchangé : jetons en variables CSS (`tokens.css`) et une feuille par composant. Comme le §12 impose les CSS Modules, on les garde via la crate `stylance`. Sinon, on passe à un préfixe de classe par composant.
- Pas de WASM ; le site marche sans JS pour la lecture publique, comme l'exige le §12.

Pourquoi ce choix : le site (§12) se compose surtout de pages publiques en lecture, de tableaux denses et de formulaires de back-office, avec des effets limités et des textes en dur. Le pick/ban et la planification se passent d'abord dans les fils Discord. Aucun écran n'a besoin de l'état client riche qu'apporte un framework réactif.

### Reste de la stack

| Actuel (TS) | Rust |
|---|---|
| Drizzle + drizzle-kit | `sqlx` (requêtes vérifiées à la compilation) + `sqlx migrate` |
| pglite dans les tests | Vrai Postgres : `testcontainers` en local, service Postgres en CI |
| `date-fns` / `@date-fns/tz` | `jiff` (fuseaux IANA intégrés) |
| `arctic` (OAuth Discord) | `oauth2` + `tower-sessions` (sessions en base) |
| vitest | `cargo test` |
| esbuild / vite | `cargo build --release` ; aucun outil de bundling JS (htmx servi en fichier statique) |
| worker : HTTP + AES-256-GCM | `reqwest` + `aes-gcm` |

Les migrations restent une étape de déploiement explicite et unique, jamais lancée au démarrage d'un service, et suivent la règle « expand/contract » (§15) : `sqlx migrate run` devient cette étape.

## Options écartées

| Option | Raison |
|---|---|
| **Leptos** (rendu serveur + hydratation ou îlots) | Viable, mais à garder si un écran a besoin d'un état client riche. Contre : bundle WASM de quelques centaines de Ko, erreurs d'hydratation, tests de composants moins outillés que testing-library, compilation plus lente. À réévaluer si le prototype htmx bute sur un écran. |
| **Dioxus** | Sa force est le multiplateforme (bureau, mobile), inutile ici ; son rendu serveur est moins intégré que celui de Leptos. |
| **Hybride** : backend Rust + front React conservé | Il faudrait créer une API HTTP qui n'existe pas aujourd'hui, et le métier vivrait dans deux langages. On paie la migration sans en tirer l'unité. |
| **Statu quo TS** | Reste l'option par défaut si les prototypes déçoivent (voir « Critères »). |

## Conséquences

**Gains**

- Règles métier partagées entre bot, site et worker, vérifiées par le compilateur, requêtes SQL comprises.
- Binaires et images Docker de quelques Mo, mémoire basse : utile sur le VPS de 4 Go qui héberge aussi Postgres et Caddy.
- Moins de dépendances JS à suivre (React, React Router, vite, esbuild, Drizzle).

**Coûts et risques**

- **Délai de bascule** : l'ancienne plateforme ne s'éteint qu'à parité complète (§14). Une réécriture repousse cette date.
- **Vitesse de développement** : plus lente au début, surtout côté interface et tant que l'aisance en Rust n'est pas acquise.
- **Compilation** : plus longue en CI. Mettre en cache `target/` et les dépendances (`Swatinem/rust-cache`).
- **Tests** : perte de pglite (base en mémoire). Il faut un Postgres réel, ce qui rend les tests plus lents mais plus fidèles.
- **Travail jeté** : le TS déjà fusionné (services db, amorçage du bot, pages web) est à réécrire. Le coût reste faible à ce stade du projet, et grandit à chaque PR TS fusionnée.

## Plan

1. **Socle** : workspace cargo, crates `core` et `db` (sqlx, migrations reprises du schéma Drizzle actuel), tests sur Postgres réel en CI.
2. **Prototype bot** : serenity + poise, organisation par serveur et `/statut`, branchés sur `db`. Valide le socle partagé.
3. **Prototype site** : axum + askama + htmx, une page publique (classement d'une division) et un écran de back-office avec formulaire, OAuth Discord compris.
4. **Décision** : selon les critères ci-dessous, passer l'ADR à « accepté » (et geler les nouvelles fonctionnalités TS) ou à « rejeté ».
5. **Migration** : porter les fonctionnalités restantes, mettre à jour SPEC §14, le `Dockerfile` et la CI, puis retirer le code TS.

## Critères de décision après prototypes

- Le prototype de site rend les deux écrans avec le CSS actuel, accessibilité comprise (contraste AA, focus visible, clavier), sans contournement lourd.
- Le prototype de bot crée catégorie, salons et fil privé sur un serveur de test.
- La CI (build + tests) reste sous ~10 min avec cache.
- L'estimation du reste à porter reste compatible avec la date de bascule visée.

Si un critère échoue : rester en TS, ou ne passer en Rust que le bot et le worker, avec `db` partagé via la base et non via le code.

## Références

- serenity : https://github.com/serenity-rs/serenity
- poise : https://github.com/serenity-rs/poise
- twilight : https://github.com/twilight-rs/twilight
- Leptos : https://docs.rs/crate/leptos/latest
- Comparatif Leptos / Yew / Dioxus 2026 : https://reintech.io/blog/leptos-vs-yew-vs-dioxus-rust-frontend-framework-comparison-2026
