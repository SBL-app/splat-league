# Recette : une saison complète de bout en bout (#95)

Ce guide sert à jouer, sur votre machine, une saison miniature avec les **images de production** construites
localement, un **bot de test** et un **serveur Discord de test**. Il ne touche ni au jeton de production ni au serveur
de la ligue.

Vous êtes le seul humain : vous tenez les rôles d'admin, de staff et de capitaine d'une équipe. Les autres joueurs sont
fictifs, et l'outil `splat-recette` agit à leur place.

Durée indicative : une demi-journée, plus l'installation.

## Sommaire

1. [Principe](#1-principe)
2. [Application Discord de test](#2-application-discord-de-test)
3. [Serveur Discord de test](#3-serveur-discord-de-test)
4. [Inviter le bot](#4-inviter-le-bot)
5. [`.env.recette`, images et lancement](#5-envrecette-images-et-lancement)
6. [Enregistrer les commandes slash](#6-enregistrer-les-commandes-slash)
7. [L'outil `splat-recette`](#7-loutil-splat-recette)
8. [Scénario pas à pas](#8-scénario-pas-à-pas)
9. [Pré-saison pas à pas](#9-pré-saison-pas-à-pas-219)
10. [Tournoi pas à pas](#10-tournoi-pas-à-pas-266)
11. [Mettre à jour une recette déjà installée sans perdre ses données](#11-mettre-à-jour-une-recette-déjà-installée-sans-perdre-ses-données)
12. [Compte rendu à poster sur #95](#12-compte-rendu-à-poster-sur-95)
13. [Remise à zéro et nettoyage](#13-remise-à-zéro-et-nettoyage)

## 1. Principe

- **Pile** : `docker-compose.prod.yml` plus la surcharge `docker-compose.recette.yml`, avec le projet Compose
  `league-recette`, distinct de `league`. Elle ne démarre ni Caddy ni la supervision. Le site écoute sur
  `http://localhost:3000` et la base sur `127.0.0.1:5440`, pour l'outil. Pour publier ce port, postgres rejoint un
  réseau `recette` non interne : contrairement à la production, où son réseau `data` est interne, **le Postgres de
  recette a une sortie Internet**. Cela suffit pour une base jetable sur votre machine, mais n'y mettez aucune donnée
  réelle.
- **Temps** : une semaine de jeu dure sept vrais jours. `splat-recette avancer` décale vers le passé toutes les dates de
  la saison de recette, si bien que pour le site et pour le bot le temps a passé. Les colonnes concernées sont listées
  dans `crates/recette/src/lib.rs` : `DECALEES` (décalées à la seconde), `RECALEES` (les premiers lundis de `seasons`,
  recalés par semaines entières) et `EXCLUES`. Un test vérifie que chaque colonne de date du schéma figure dans l'une des trois.
- **Joueurs fictifs** : leurs snowflakes Discord sont inférieurs à 2^22, `1000011` par exemple. Un tel identifiant
  correspond à un horodatage nul, donc à aucun compte réel. Le bot échoue à les inviter dans les fils ou à leur écrire en
  privé. Ces échecs sont journalisés et ne bloquent rien, et la recette le vérifie.
- **Garde-fou** : l'outil refuse toute base dont le nom ne finit pas par `_recette`. Hors `amorcer`, il exige aussi que
  la base ne contienne qu'une organisation, dont le nom porte `[RECETTE]`. **Ne retirez pas `[RECETTE]` du nom de
  l'organisation** dans les réglages du site.

## 2. Application Discord de test

Sur <https://discord.com/developers/applications>, connecté avec votre compte :

1. **New Application**. Nom : par exemple « SBL recette ». Acceptez les conditions.
2. **General Information** : copiez l'**Application ID**, qui servira de `DISCORD_CLIENT_ID`.
3. **Bot** :
   - **Reset Token**, puis copiez le jeton (`DISCORD_TOKEN`). Il n'est affiché qu'une fois et ne doit jamais être
     commité.
   - **Public Bot** : désactivé, pour que vous seul puissiez l'inviter.
   - **Privileged Gateway Intents** : laissez les trois désactivés. Le bot n'utilise que l'intent `GUILDS`, qui n'est
     pas privilégié (`crates/bot/src/main.rs`).
4. **OAuth2** :
   - **Client Secret** → **Reset Secret**, puis copiez-le (`DISCORD_CLIENT_SECRET`).
   - **Redirects** → **Add Redirect** : `http://localhost:3000/auth/discord/callback`, puis **Save Changes**. Cette
     valeur doit être identique à `DISCORD_REDIRECT_URI`.
   - La connexion au site demande les portées `identify` et `guilds.members.read` (`crates/web/src/auth.rs`). Rien à
     configurer de plus.

## 3. Serveur Discord de test

1. Dans Discord : **+** (ajouter un serveur) → **Créer le mien** → **Pour moi et mes amis**. Nom : « SBL recette ».
2. **Mode développeur** : Paramètres utilisateur → Avancés → **Mode développeur** activé. Le clic droit propose alors
   « Copier l'identifiant ».
3. **Identifiant du serveur** : clic droit sur l'icône du serveur → Copier l'identifiant du serveur
   (`DISCORD_GUILD_ID`, puis `--guild-id`).
4. **Rôles** (Paramètres du serveur → Rôles) :
   - `Admin recette` et `Staff recette`. Sur `Staff recette`, activez « Permettre à tout le monde de @mentionner ce
     rôle ». Le bot le mentionne dans le salon staff et n'a pas la permission « Mentionner @everyone » : sans ce
     réglage, la mention s'affiche mais ne notifie personne.
   - Attribuez-vous **les deux** rôles. Être propriétaire du serveur ne suffit pas : le site lit vos rôles.
   - Clic droit sur chaque rôle → Copier l'identifiant (`--admin-role-id`, `--staff-role-id`).
5. **Salon staff** : créez un salon textuel `#staff`. S'il est privé, ajoutez-y le rôle du bot après l'invitation
   (section 4). Clic droit → Copier l'identifiant du salon : vous le saisirez dans les réglages du site, à l'étape 8.1.

Ne créez pas les salons des divisions : le bot les crée (#84).

## 4. Inviter le bot

Le total de permissions vient de `crates/bot/README.md`. Chaque permission a été vérifiée dans le code :

| Permission | Valeur | Utilisée par |
|---|---|---|
| Gérer les salons (`MANAGE_CHANNELS`) | `16` | catégorie et salons de division, renommage (`crates/bot/src/divisions.rs`) |
| Voir les salons (`VIEW_CHANNEL`) | `1024` | tous les salons |
| Envoyer des messages (`SEND_MESSAGES`) | `2048` | `#résultats`, `#matchs-de-la-semaine`, salon staff (`messages.rs`) |
| Créer des fils privés (`CREATE_PRIVATE_THREADS`) | `68719476736` (`1 << 36`) | fils de match (`jobs/week_start.rs`) |
| Envoyer des messages dans les fils (`SEND_MESSAGES_IN_THREADS`) | `274877906944` (`1 << 38`) | messages des fils, ajout des membres |
| Épingler des messages (`PIN_MESSAGES`) | `2251799813685248` (`1 << 51`) | « Match fixé » épinglé (`slots.rs`) |
| **Total** | **`2252143411072016`** | |

Modifier ses propres messages et répondre aux interactions (boutons, modales, menus) ne demande aucune permission.

Lien d'invitation, en remplaçant `<CLIENT_ID>` :

```
https://discord.com/oauth2/authorize?client_id=<CLIENT_ID>&scope=bot%20applications.commands&permissions=2252143411072016
```

Choisissez le serveur « SBL recette », puis **Autoriser**. Le bot apparaît hors ligne tant que la pile ne tourne pas.

**Points de vigilance** à noter dans le compte rendu s'ils se produisent :

- les fils sont créés avec « seul le staff peut inviter » (`invitable = false`). Si l'ajout des membres échoue avec
  `Missing Permissions` (code 50013) dans les journaux du bot, il manque probablement « Gérer les fils »
  (`MANAGE_THREADS`). Ouvrez une anomalie : ce serait un écart du total documenté ;
- si l'épinglage échoue (`Missing Permissions`), notez-le aussi, avec le message d'erreur.

## 5. `.env.recette`, images et lancement

Depuis la racine du dépôt, au commit à tester :

```bash
cp .env.recette.example .env.recette   # ignoré par git
```

Remplissez `.env.recette` :

- `IMAGE_PREFIX=localhost/splat-league-recette` et `APP_COMMIT=$(git rev-parse --short HEAD)` (la valeur, pas la
  commande) ;
- `POSTGRES_USER=recette`, `POSTGRES_DB=league_recette` (le nom doit finir par `_recette`),
  `POSTGRES_PASSWORD=` la sortie de `openssl rand -hex 32` ;
- `SESSION_SECRET=` la sortie de `openssl rand -hex 32` ;
- `DISCORD_CLIENT_ID`, `DISCORD_CLIENT_SECRET`, `DISCORD_TOKEN` : ceux de l'application **de test** (section 2) ;
- `DISCORD_REDIRECT_URI=http://localhost:3000/auth/discord/callback` ;
- `DISCORD_GUILD_ID` : le serveur **de test** ;
- `RECETTE_PG_PORT` : vide (5440 par défaut), ou un autre port si 5440 est pris ;
- les variables de la dernière section restent vides.

Construction des trois images (cibles du `Dockerfile`) et lancement :

```bash
set -a; . ./.env.recette; set +a
for t in migrate web bot; do
  docker build --target "$t" --build-arg APP_COMMIT="$APP_COMMIT" -t "$IMAGE_PREFIX-$t:$APP_COMMIT" .
done

alias rc='docker compose -f docker-compose.prod.yml -f docker-compose.recette.yml --env-file .env.recette'
rc run --rm migrate          # démarre postgres et applique les migrations
rc up -d web bot             # le bot est nommé : son profil « live » n'est pas activé, Caddy ne démarre pas
rc ps
rc logs -f bot               # dans un second terminal, pendant toute la recette
```

Le bot doit journaliser « Connecté en tant que … ». Le site répond sur <http://localhost:3000>, mais affiche une erreur
« organisation introuvable » tant que l'amorçage n'est pas fait (section 7).

L'image `web` tourne avec `APP_ENV=production`, donc des cookies `Secure`. Les navigateurs les acceptent sur
`http://localhost`. Si la connexion ne tient pas, essayez un autre navigateur et notez-le.

## 6. Enregistrer les commandes slash

```bash
rc run --rm bot register-commands
```

La commande remplace les commandes du serveur de test. Dans Discord, `/statut`, `/inscription`, `/pseudo`, `/equipe`
et `/classement` apparaissent.

## 7. L'outil `splat-recette`

Il tourne depuis l'hôte, avec la base de la pile :

```bash
set -a; . ./.env.recette; set +a
export DATABASE_URL="postgres://$POSTGRES_USER:$POSTGRES_PASSWORD@127.0.0.1:${RECETTE_PG_PORT:-5440}/$POSTGRES_DB"
SQLX_OFFLINE=true cargo build --release -p splat-recette
alias recette=target/release/splat-recette
recette                      # affiche l'aide
```

| Commande | Effet |
|---|---|
| `amorcer --guild-id … --admin-role-id … --staff-role-id … [--premier-lundi AAAA-MM-JJ] [--pre-saison N]` | organisation `Ligue de recette [RECETTE]` (rôles admin et staff), ligue, saison en inscription (premier lundi : le prochain par défaut, 1 semaine de rattrapage), Division 1 et Division 2, 7 équipes fictives (Alpha et Bravo à 5 joueurs, les autres à 4) et 3 agents libres. S'arrête avant le placement. Avec `--pre-saison N` : une pré-saison obligatoire de N semaines commence lundi prochain, la saison régulière la suit, et aucune division n'est créée. |
| `nouvelle-saison --pre-saison N` | sur une base déjà amorcée : ajoute une saison en inscription avec une pré-saison de N semaines dès lundi prochain, où les équipes fictives se réinscrivent avec leur roster actuel. Ne supprime rien. |
| `inscrire-tournoi [--equipes N]` | inscrit les équipes fictives (au plus N, par ordre alphabétique) au tournoi ouvert aux inscriptions, avec leur roster actuel. Relancée, elle ajoute celles qui manquent. Le tournoi se crée sur le site (section 10). |
| `avancer --heures N` / `--jours N` / `--semaine N` / `--semaine-pre-saison N` / `--realigner oui` | décale les dates. `--semaine N` amène au début de la semaine N des divisions (une minute après). `--semaine-pre-saison N` avance d'un nombre entier de semaines jusque dans la semaine N de la pré-saison (section 9). `--realigner oui` avance du reste qui ramène le décalage cumulé à un multiple de 7 jours, à faire avant de lancer des playoffs (8.13). |
| `matchs` | liste les matchs des saisons en cours, et ceux de pré-saison publiés ou libres, avec leur identifiant, à copier dans les commandes suivantes. |
| `jouer --match <id> --score A-B` | match entre deux équipes fictives, joué jusqu'au score validé : créneau, manches ou pick/ban complet, validation adverse. Refuse un match où un compte réel est capitaine. |
| `proposer-creneau --match <id> --dans-minutes N [--equipe <nom>]` | le capitaine fictif propose un créneau. |
| `accepter-creneau --match <id>` | le capitaine fictif adverse accepte le dernier créneau ouvert. |
| `saisir-score --match <id> --score A-B [--equipe <nom>]` | le capitaine fictif saisit le score (cartes imposées). |
| `confirmer-score --match <id>` | le capitaine fictif opposé à l'auteur du score le valide. |
| `accepter-report --match <id>` | le capitaine fictif adverse accepte le report demandé. |
| `defier --equipe <nom> --adversaire <nom>` | pré-saison : l'équipe fictive défie une équipe, la vôtre comprise, pour un match libre. Si c'est la vôtre, le bot envoie un **vrai message privé** Discord à ses capitaines. |
| `repondre-defi --equipe <nom> [--adversaire <nom>] [--refuser oui]` | pré-saison : l'équipe fictive accepte (et affiche l'identifiant du match créé) ou refuse le défi reçu. `--adversaire` si elle en a reçu plusieurs. |
| `repondre-transfert --joueur <pseudo> [--refuser oui]` | le joueur fictif répond à la demande d'ajout ou de transfert. |
| `quitter-equipe --joueur <pseudo>` | le joueur fictif demande à quitter son équipe. |
| `rejoindre --invitation <lien> --joueur <pseudo>` | le joueur fictif accepte un lien d'invitation. |

Un score `A-B` donne les manches de l'équipe A puis celles de l'équipe B, dans l'ordre affiché par `matchs`. Une
équipe en a 4, l'autre de 0 à 3. Sans `--equipe`, l'outil joue le côté sans capitaine réel. Il refuse
d'agir pour une équipe dont un compte réel est capitaine, même si un joueur fictif l'est aussi. Entre deux équipes
fictives, `--equipe` est obligatoire. Les pseudos fictifs sont affichés par `amorcer` : `Alpha1#0011` … `Golf4#0074`
et `Libre1#0081` … `Libre3#0083`.

Ces commandes passent par les services `splat_db`, les mêmes que ceux du site et du bot. Les actions de l'outil
produisent donc les mêmes événements que celles du site (`origin = site`) : le bot les poste dans les fils.

**Attention au temps** : `avancer --semaine N` franchit la fin de la semaine en cours. Tout match encore à jouer passe
alors en report automatique, en forfait ou en décision du staff (#93). Terminez les matchs de la semaine avant de
sauter, sauf celui que le scénario garde exprès pour l'échéance.

**Votre pseudo vieillit aussi** : `avancer` décale la date de validité des pseudos de tous les joueurs des rosters, le
vôtre compris, pour qu'ils restent valables à la date des matchs. Sur `/moi` et sur votre page publique, « depuis » recule
donc à chaque avancée. C'est attendu, et propre à la recette.

## 8. Scénario pas à pas

Légende : **[Site]** vous, sur <http://localhost:3000> ; **[Discord]** vous, dans le serveur de test ;
**[Outil]** `recette …` à la place d'un joueur fictif ; **Constater** : ce qu'il faut vérifier avant de cocher.

Chaque titre reprend une ligne de la liste de #95. En fin de recette, vérifiez aussi qu'aucun événement n'est resté en
échec :

```bash
rc exec postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c "select kind, attempts, last_error from bot_events where attempts > 0 or failed_at is not null"'
```

### 8.0 Amorçage

1. **[Outil]** `recette amorcer --guild-id <serveur> --admin-role-id <Admin recette> --staff-role-id <Staff recette>`
2. **Constater** : dans Discord, en moins d'une minute, deux catégories « Saison de recette — Division 1 » et
   « … — Division 2 » apparaissent, chacune avec `#résultats`, `#matchs-de-la-semaine` et `#discussion`.

### 8.1 Admin : réglages de l'organisation, saison, divisions, référents (#69) ; catégories et salons créés (#84)

1. **[Site]** Connexion avec Discord. **Constater** : le menu Admin est visible, avec les rôles admin et staff.
2. **[Site]** `/admin/organisation` : collez l'identifiant de `#staff` dans « Salon staff ». Délai du pick/ban : `60`
   secondes (minimum 30), pour ne pas attendre à chaque étape fictive. Gardez `[RECETTE]` dans le nom.
3. **[Site]** `/admin/saisons` : ouvrez « Saison de recette » et vérifiez dates, statut « Inscriptions » et
   rattrapage. Renommez la **Division 2** (par exemple « Division 2 bis »). **Constater** : la catégorie Discord est
   renommée (#84).
4. **[Site]** Référents : ajoutez-vous comme référent des **deux** divisions. Ainsi, vous serez invité dans tous les
   fils de match et mentionné dans le salon staff.
5. **Constater** : catégories et salons créés (8.0), renommage effectif, réglages enregistrés.

### 8.2 Joueurs : `/inscription`, pseudo, création d'équipe, invitation, rejoindre, capitaines (#85, #74, #75)

1. **[Discord]** `/inscription` avec un pseudo `Nom#1234`. **Constater** : réponse éphémère avec le lien du site.
2. **[Discord]** `/pseudo` avec un autre pseudo. **Constater** : « Pseudo en jeu mis à jour ».
3. **[Site]** `/mon-equipe/nouvelle` : créez votre équipe. Vous en êtes capitaine.
4. **[Site]** Sur la page de l'équipe : créez un lien d'invitation et copiez-le.
5. **[Outil]** Pour chacun de `Libre1#0081`, `Libre2#0082` et `Libre3#0083` :
   `recette rejoindre --invitation '<lien>' --joueur 'Libre1#0081'`
6. **[Site]** Nommez `Libre1` capitaine. **Constater** : quatre membres et deux capitaines sur la page d'équipe ;
   `/equipe` dans Discord affiche le même roster.

### 8.3 Placement (#70), semaines dont une en pick/ban (#71), calendrier, démarrage

1. **[Site]** Placement : votre équipe, **Fictifs Alpha**, **Fictifs Bravo** et **Fictifs Charlie** en Division 1 ;
   **Fictifs Delta**, **Echo**, **Foxtrot** et **Golf** en Division 2. Alpha (transfert) et Bravo (départ) ont
   5 joueurs : il faut qu'ils restent au-dessus du minimum de 4. « Placer toutes les équipes restantes » les répartit
   en deux divisions ; déplacez-les avec les flèches ou la poignée, puis « Enregistrer la répartition »
   et confirmez.
2. **[Site]** Générez le calendrier de chaque division : 3 semaines et 1 de rattrapage, 6 matchs par division.
3. **[Site]** Semaines : S1 en cartes imposées, **S2 en pick/ban**, S3 et S4 (rattrapage) en cartes imposées.
4. **[Site]** « Démarrer la saison », puis confirmez dans la fenêtre (statut « En cours »).
5. **[Outil]** `recette matchs`. **Constater** : 12 matchs, conformes au calendrier du site.

### 8.4 Début de semaine : annonce et fils privés (#86)

1. **[Outil]** `recette avancer --semaine 1`
2. **Constater** (moins d'une minute) : dans chaque `#matchs-de-la-semaine`, une annonce liste les matchs avec un lien
   vers chaque fil. Chaque match a un **fil privé** nommé `<A> vs <B> — S1`, dont vous êtes membre (capitaine ou
   référent). Son premier message porte les dates, les cartes imposées, le lien vers la page du match et les boutons.
3. **Constater** (robustesse) : dans `rc logs bot`, des lignes `utilisateur 10000xx non ajouté au fil …` pour les
   joueurs fictifs, et aucune autre erreur. Tous les fils sont créés et l'annonce est postée.

### 8.5 Planification par le site et par le fil (#77, #87) ; relance du jeudi et rappel 1 h (#94)

Votre match de S1, **par le site** :

1. **[Site]** Page de votre match S1 : proposez un créneau à environ **maintenant + 1 h 30**.
   **Constater** : le créneau est posté dans le fil, avec ses boutons.
2. **[Outil]** `recette accepter-creneau --match <votre match S1>`
3. **Constater** : « Match fixé au … » dans le fil, **épinglé** ; les boutons du créneau et « Proposer un créneau »
   disparaissent.
4. **[Outil]** `recette avancer --heures 1`. **Constater** (≤ 1 min) : rappel « 1 h avant » dans le fil, qui mentionne
   les rosters.

Le match de S2 sera planifié **par le fil** (8.7).

La relance du jeudi est constatée en 8.6, sur un match de D2 laissé sans créneau.

### 8.6 Score en cartes imposées : saisie, validation, contestation, décision staff (#78, #88, #80) ; validation automatique après 24 h (#92) ; annonce dans `#résultats` (#91)

Saisie par vous, validation par l'adversaire fictif :

1. **[Discord]** Dans le fil de votre match S1 : **Saisir le score**. Message éphémère, une manche par clic (le message
   est remplacé à chaque clic), puis **Soumettre**. **Constater** : « Score proposé » dans le fil, avec l'échéance de
   validation automatique et les boutons **Valider** et **Contester**.
2. **[Outil]** `recette confirmer-score --match <votre match S1>`
3. **Constater** : le message devient « … Score validé. » sans boutons ; résultat annoncé dans `#résultats` de la D1 ;
   page du match et classement à jour.

Validation automatique (D2, Echo – Foxtrot) :

4. **[Outil]** `recette proposer-creneau --match <Echo–Foxtrot> --equipe "Fictifs Echo" --dans-minutes 30`, puis
   `recette accepter-creneau --match <Echo–Foxtrot>`.
5. **[Outil]** `recette saisir-score --match <Echo–Foxtrot> --equipe "Fictifs Echo" --score <Echo gagne 4-2>`. Écrivez
   `4-2` si Echo est l'équipe A dans `matchs`, `2-4` sinon.
6. **[Outil]** Autre match de D1 : `recette jouer --match <Bravo–Charlie ou l'autre match D1> --score 4-1`
7. **Gardez Delta – Golf (D2) sans créneau** : il servira à l'échéance (8.8).
8. **[Outil]** `recette avancer --heures 25`. **Constater** : Echo – Foxtrot validé automatiquement, annoncé dans
   `#résultats` de la D2, avec « Score validé. » dans son fil.
9. **[Outil]** `recette avancer --jours 2`. **Constater** : relance du jeudi dans le fil Delta – Golf, avec la mention des
   capitaines (fictifs : la mention ne notifie personne).

La contestation et la décision du staff ont lieu en semaine de rattrapage (8.8, étape 9).

### 8.7 Pick/ban complet dans un fil, dont un délai dépassé et un redémarrage du bot en plein déroulé (#90)

1. **[Outil]** `recette avancer --semaine 2`. **Constater** : Delta – Golf passe en **report automatique** vers le
   rattrapage, avec le message dans son fil (#93). La semaine 2 est annoncée avec ses fils. Le classement du lundi est
   posté dans `#résultats` (#99).
2. Planification **par le fil** de votre match S2 :
   - **[Discord]** **Proposer un créneau** dans le fil (modale : date `JJ/MM`, heure `21h`), à une heure de la
     semaine 2 ;
   - **[Outil]** `recette proposer-creneau --match <votre match S2> --dans-minutes 60` ;
   - **[Discord]** **Accepter** sur le créneau de l'adversaire. **Constater** : « Match fixé » épinglé, l'ancien
     épinglage retiré, votre propre créneau marqué « Retiré ».
3. **[Discord]** **Lancer le match**. **Constater** : un message de déroulé unique, l'aide du pick/ban montrée une fois
   (éphémère), la manche 0 avec les boutons Équipe A / Équipe B.
4. Déroulé : cliquez le vainqueur de chaque manche. À votre tour, bannissez ou choisissez dans le **menu déroulant**.
   Au tour de l'adversaire fictif, **attendez le délai** (60 s) : pas de ban, ou carte tirée au sort. **Constater** :
   le message est réécrit après chaque étape, délais compris, et la fin du délai s'affiche en relatif.
5. En plein déroulé, pendant un délai de l'adversaire : `rc restart bot`. **Constater** : au redémarrage, le délai
   s'applique et le message reprend, sans doublon ni minuterie perdue.
6. À 4 manches gagnées : « Score proposé » dans le fil. **[Outil]** `recette confirmer-score --match <votre match S2>`.
   **Constater** : validé et annoncé dans `#résultats`.
7. **[Outil]** Les autres matchs de S2 en pick/ban, joués par l'outil (pick/ban complet) :
   `recette jouer --match <autre match D1> --score 4-2` ; en D2, Delta – Echo avec **Delta 4-2** et
   Golf – Foxtrot avec **Foxtrot 4-0**, en orientant le score selon `matchs`.
8. Faites maintenant les mouvements (8.9), avant de passer à la semaine 3.

### 8.8 Report demandé, accepté, validé ; échéance de fin de semaine (#79, #89, #93)

L'échéance a été constatée en 8.7, étape 1. Après les mouvements (8.9) :

1. **[Outil]** `recette avancer --semaine 3`
2. **[Discord]** Dans le fil de votre match S3 : **Demander un report**. **Constater** : réponse éphémère avec les
   reports restants ; « **Votre équipe** demande un report » dans le fil, boutons Accepter et Refuser.
3. **[Outil]** `recette accepter-report --match <votre match S3>`. **Constater** : « Report accepté par l'équipe adverse,
   en attente du staff » dans le fil ; notification dans `#staff`.
4. **[Site]** `/admin/a-traiter` : validez le report. **Constater** : « Report validé : match en semaine de rattrapage
   du … au … » dans le fil, boutons retirés ; le match est en S4 sur le site.
5. **[Outil]** Autres matchs de S3 : l'autre match de D1, puis en D2 Echo – Golf (**Echo 4-0**) et Foxtrot – Delta
   (**Foxtrot 4-2**).
6. **[Outil]** `recette avancer --semaine 4` (rattrapage). **Constater** : annonce « Rattrapage » ; les matchs
   reportés gardent leur fil.
7. **[Outil]** `recette jouer --match <Delta–Golf> --score <Delta 4-0>`
8. **[Site]** Votre match reporté : proposez un créneau. **[Outil]** `recette accepter-creneau --match <…>`.
9. Contestation et décision du staff (#80) : **[Outil]** `recette saisir-score --match <…> --score <au choix>`.
   **[Discord]** **Contester** (modale, motif). **Constater** : « Score contesté, le staff a été prévenu » ; message dans
   `#staff` avec le motif et le lien. **[Site]** `/admin/a-traiter` : fixez le résultat. **Constater** : annonce dans
   `#résultats`, boutons retirés dans le fil.

### 8.9 Mouvement en saison : transfert validé, équipe quittée notifiée (#76, #91)

Pendant la semaine 2 :

1. **[Site]** Votre équipe → mouvements → ajout : demandez `Alpha5#0015` (Fictifs Alpha, D1).
2. **[Outil]** `recette repondre-transfert --joueur 'Alpha5#0015'`. **Constater** : demande dans `#staff`.
3. **[Site]** `/admin/a-traiter` : validez. **Constater** : dans le fil le plus récent de Fictifs Alpha, « Alpha5 a
   quitté Fictifs Alpha pour … : transfert validé par le staff » ; rosters à jour sur le site ; quota consommé.
4. **[Outil]** `recette quitter-equipe --joueur 'Bravo5#0025'`. **Constater** : demande de départ dans `#staff`.
   **[Site]** Validez. **Constater** : roster de Fictifs Bravo à 4.

### 8.10 Clôture avec une égalité et un match de départage (#82)

Si `matchs` répartit les paires de D2 autrement entre les semaines, gardez le même vainqueur et le même score pour
chaque paire. Avec les scores imposés plus haut, Delta, Echo et Foxtrot finissent à égalité parfaite en D2 : 6 points, +4 de
différence de manches, une victoire chacun dans leurs confrontations directes. Golf est dernier. En D1, choisissez des
scores qui ne créent pas d'égalité.

1. **[Site]** `/admin/saisons/<id>/cloture`. **Constater** : égalité signalée en D2 ; message dans `#staff` avec le lien
   vers la clôture.
2. **[Site]** Créez les départages Delta – Echo, Delta – Foxtrot et Echo – Foxtrot. Comme lundi, prenez **le lundi
   de la semaine réelle en cours**. Configurez aussitôt cette semaine (index 5, sur la page des semaines) en cartes
   imposées.
3. **Constater** : semaine « Barrage » annoncée en D2 avec ses fils.
4. **[Outil]** `recette matchs`, puis `recette jouer` sur les trois départages : Delta bat Echo, Delta bat Foxtrot,
   Echo bat Foxtrot.
5. **[Site]** Clôture : plus d'égalité, Delta 1er, Echo 2e, Foxtrot 3e. **Clore la saison**, puis confirmez dans la fenêtre. **Constater** : statut
   « Terminée ».

Si vous testez les playoffs (8.13), faites-le avant de clore la saison.

### 8.11 Pages publiques cohérentes avec les actions (#72, #73) ; `/classement` et `/equipe` (#85)

1. **[Site]** Sans être connecté (fenêtre privée) : accueil, `/saisons`, chaque division (classement, calendrier,
   scores), une page de match pick/ban (manches, cartes), `/equipes`, votre équipe et un joueur transféré.
   **Constater** : tout correspond à ce qui a été joué, y compris le report, le forfait éventuel, la décision du staff
   et les départages.
2. **[Discord]** `/classement` (et `/classement division:…`), `/equipe`. **Constater** : identiques au site.

### 8.12 Écarts acceptés par le propriétaire (#55)

Reprenez la liste des écarts acceptés de #55. Pour chacun, notez s'il est **livré** (constaté pendant la recette) ou
**abandonné** (décision consignée).

### 8.13 Facultatif : playoffs

Règles : `SPEC.md` §6 et §10. Les semaines de playoffs suivent la dernière semaine de la division et commencent un vrai
lundi, quel que soit le décalage cumulé d'`avancer`.

1. **[Site]** À la création de la D1, ou plus tard dans **Admin → Saisons → la saison**, choisissez le nombre d'équipes
   (4, 6 ou 8) et le format. **Constater** : l'arbre s'affiche déjà sur la page de la division, places à déterminer.
2. Tant qu'il reste un match de phase régulière, ou une égalité à la limite de qualification, le bouton « Démarrer les
   playoffs » est inactif et la page dit pourquoi.
3. **[Site]** Tous les matchs de la D1 terminés, démarrez les playoffs. **Constater** : les dates annoncées dans la
   fenêtre de confirmation, puis les premiers matchs dans l'arbre.
4. **[Site]** Configurez les cartes des semaines de playoffs (« Semaines »).
5. **[Outil]** `recette avancer --semaine <index de la semaine de playoffs>`, puis jouez les matchs. Si votre équipe
   est qualifiée, faites les étapes 8.5 et 8.6 ; sinon, `recette jouer`. **Constater** : annonce « Playoffs », fils,
   matchs suivants créés jusqu'à la finale, classement de la division qui suit les playoffs (site et `/classement`).

## 9. Pré-saison pas à pas (#219)

La pré-saison précède la saison régulière. Vous pouvez donc jouer cette section **avant** la section 8, dans la même
saison, ou à part. Règles : `SPEC.md` §16. Remplacez « Mon équipe » par le nom de votre équipe.

**Le temps** : pendant la pré-saison, avancez avec `--semaine-pre-saison N` ou `--jours 7`. Le décalage est alors un
nombre entier de semaines : vous arrivez dans la semaine voulue, **le même jour et à la même heure qu'aujourd'hui**, et
les semaines commencent toujours un vrai lundi. Évitez `--heures` et les autres valeurs de `--jours` : la durée modifiée
(9.10) déplacerait les semaines, l'outil vous le signalerait. Un dimanche soir, la semaine se termine à minuit :
commencez un autre jour.

### 9.0 Démarrer une saison avec pré-saison

Sections 2 à 7 faites, choisissez selon votre base :

- **Base vide** : **[Outil]** `recette amorcer --guild-id <serveur> --admin-role-id <Admin recette> --staff-role-id <Staff recette> --pre-saison 3`,
  puis l'étape 8.1 sauf la division à renommer et les référents (aucune division n'existe encore).
- **Base déjà amorcée** (mise à jour d'abord : section 11) : **[Outil]** `recette nouvelle-saison --pre-saison 3`. Une
  « Saison de recette 2 » s'ajoute, les équipes fictives s'y réinscrivent, rien n'est supprimé.
  **Attention** : `avancer` décale toutes les saisons. Si une autre saison est en cours, ses semaines passent aussi, avec
  leurs échéances et leurs messages Discord.

**Constater** : `/admin/saisons` montre la saison en « Inscriptions » ; sur sa page, la pré-saison est activée, pour
3 semaines à partir de lundi prochain, et obligatoire.

### 9.1 Inscription

1. **[Site]** Créez une équipe dans cette saison (`/mon-equipe/nouvelle`) après avoir déclaré votre pseudo (`/moi`), puis
   un lien d'invitation sur la page de l'équipe.
2. **[Outil]** Pour `Libre1#0081`, `Libre2#0082` et `Libre3#0083` :
   `recette rejoindre --invitation '<lien>' --joueur 'Libre1#0081'`
3. **Constater** : quatre joueurs dans votre équipe ; huit équipes inscrites sur la page publique de la saison.
4. **Constater** : la date de fermeture des inscriptions sur `/mon-equipe/nouvelle`, l'accueil et la page de la saison en
   administration (3 semaines, minimum 2 : début de la semaine 2). Changez le minimum : la date suit. Remettez-le.
5. Plus tard, en semaine 2 : **[Site]** `/mon-equipe/nouvelle` ne propose plus la saison. Page de la saison →
   « Créer un lien d'inscription exceptionnel ». **Constater** : ouvert avec un compte Discord sans équipe dans la saison, le
   lien permet une seule inscription ; un lien annulé ou déjà utilisé est refusé.

### 9.2 Premier seeding

1. **[Site]** Page de la saison → « Seeding et placement ». **Constater** : huit équipes à placer (nouvelles, ou avec leur
   dernière saison).
2. **[Site]** « Placer toutes les équipes restantes », puis réglez les limites (« Ajouter une division » si besoin) pour
   avoir deux divisions de 4. Mettez votre équipe 4e, juste au-dessus de la limite. « Enregistrer le premier seeding ».
3. **Constater** : « Premier seeding enregistré » ; aucune équipe n'a de division sur la page publique de la saison.

### 9.3 Cartes

1. **[Site]** « Semaines de pré-saison » → « Créer les semaines » (sinon le bot le fait le premier lundi).
2. **[Site]** Pour chacune des 3 semaines : « Définir les cartes ». « Générer les cartes » en tire sept différentes sans
   toucher aux modes ; relancez ou retouchez, puis « Enregistrer la configuration ».
3. **Constater** : aucun choix de pick/ban ; « Cartes imposées : définies » sur les 3 semaines.

### 9.4 Brouillon

1. **[Outil]** `recette avancer --semaine-pre-saison 1`
2. **Constater** (≤ 1 min) : message du bot dans `#staff`, « brouillon de 4 match(s) à relire puis publier », avec le
   lien. Sur la page des semaines : badge « Brouillon », quatre matchs, chacun avec son intention.
3. **Constater**, dans une fenêtre privée : la page publique de la pré-saison (lien sur la page de la saison) affiche
   « Aucun match publié ». `recette matchs` ne liste aucun match de pré-saison.

### 9.5 Échange dans le brouillon

1. **[Site]** « Échanger » deux équipes de deux matchs différents. **Constater** : les adversaires changent, l'intention
   est recalculée, un écart élargi est signalé sous « À vérifier ».
2. **[Site]** Essayez d'échanger deux équipes du même match. **Constater** : refus expliqué.

### 9.6 Publication, fils et annonces

1. **[Site]** « Publier la semaine 1 ». **Constater** : une fenêtre annonce les quatre matchs et le seeding figé, puis ce
   qui reste possible ; « Annuler » ne publie rien. Confirmez.
2. **Constater** (≤ 1 min) dans Discord : catégorie « <saison> — Pré-saison » et ses trois salons ; annonce « Pré-saison,
   semaine 1 » dans `#matchs-de-la-semaine` ; un fil privé `<A> vs <B> — pré-saison S1` par match, avec les cartes et
   **sans** bouton de report. Avec huit équipes, personne n'est au repos ; avec un nombre impair, l'annonce et la page
   publique nommeraient l'équipe au repos, choisie sans rapport avec le classement. Vous n'êtes invité que dans le vôtre (en tant que propriétaire du serveur, vous pouvez
   ouvrir les autres).
3. **Constater** : la page publique liste les quatre matchs, sans classement ni intention. L'onglet « 1. Seeding de
   départ » est figé et reste l'écran par défaut ; « 2. Répartition en divisions » est en lecture seule.

### 9.7 Match proposé

Un score `A-B` donne les manches de l'équipe A puis de l'équipe B, dans l'ordre affiché par `matchs`. L'équipe A n'est pas
la mieux classée : regardez l'ordre avant chaque score. Pour qu'Echo gagne 4-2, écrivez `4-2` si Echo est l'équipe A,
`2-4` sinon.

1. **[Outil]** `recette matchs`, pour les identifiants et l'ordre des équipes.
2. **[Outil]** `recette proposer-creneau --match <votre match> --dans-minutes 5`. **[Discord]** **Accepter** dans le fil.
   **Constater** : « Match fixé » épinglé.
3. **[Outil]** `recette saisir-score --match <votre match> --score <vous gagnez 4-1>` (`4-1` si vous êtes l'équipe
   A, `1-4` sinon). **[Discord]** **Valider**. **Constater** : résultat dans `#résultats` de la pré-saison et sur la page publique.
4. **[Outil]** Pour chacun des trois autres matchs : `recette jouer --match <id> --score <4-2 ou 2-4>`. Faites gagner au
   moins une équipe de la seconde division provisoire contre une de la première, pour avoir un résultat inattendu en 9.11.

### 9.8 Match libre : refus, défi inverse

1. **[Site]** Page de votre équipe → « Matchs libres de pré-saison » : défiez **Fictifs Delta**.
2. **[Outil]** `recette repondre-defi --equipe "Fictifs Delta" --refuser oui`
3. **[Site]** Défiez-la à nouveau. **Constater** : refus, avec la date et l'heure à partir desquelles c'est possible (24 h).
4. **[Outil]** `recette defier --equipe "Fictifs Delta" --adversaire "Mon équipe"`. **Constater** : message privé du bot ;
   défi « reçu » sur la page de l'équipe et dans « Mon espace ».
5. **[Site]** **Accepter**. **Constater** : fil `<A> vs <B> — match libre` et annonce « Match libre de pré-saison » ; le
   match est marqué « match libre » sur la page publique.
6. Jouez-le comme en 9.7 (étapes 2 et 3). Dans un match libre, l'équipe A est celle qui a lancé le défi : ici Fictifs
   Delta, vous êtes donc l'équipe B (`1-4` pour gagner 4-1).
7. **[Outil]** Entre équipes fictives : `recette defier --equipe "Fictifs Echo" --adversaire "Fictifs Golf"`, puis
   `recette repondre-defi --equipe "Fictifs Golf"`, qui affiche l'identifiant du match, puis
   `recette jouer --match <id> --score 1-4`. Echo a lancé le défi, c'est l'équipe A : Golf gagne 4-1.

### 9.9 Semaine 2 : revanche, échange après publication

1. **[Outil]** `recette avancer --semaine-pre-saison 2`. **Constater** : nouveau brouillon annoncé dans `#staff`.
2. **[Site]** Relisez et publiez la semaine 2. **Constater** : aucune rencontre de la semaine 1 n'y revient ; fils et
   annonce.
3. **Revanche** : **[Site]** défiez **Fictifs Delta**. Le délai de 24 h est passé, le défi part. **[Outil]**
   `recette repondre-defi --equipe "Fictifs Delta"`. **Constater** : nouveau fil. **Ne planifiez pas ce match** : il sert
   en 9.10 et 9.12.
4. **[Site]** Semaine 2 : échangez **votre adversaire** avec une équipe d'un autre match, avant toute planification. Si
   l'échange est refusé parce que ces équipes se sont déjà rencontrées, choisissez-en une autre.
5. **Constater** (≤ 1 min) : l'ancien fil reçoit « Les adversaires de la semaine ont changé », et vous en êtes retiré ;
   l'annonce d'origine ne cite plus les matchs remplacés ; une annonce « changement d'adversaires » et deux nouveaux fils
   apparaissent.
6. **[Outil]** `recette matchs` : les identifiants des deux matchs échangés ont changé, l'ordre A et B a pu changer aussi. Jouez les
   quatre matchs proposés de la semaine 2 comme en 9.7, en orientant chaque score selon cet ordre.

### 9.10 Durée modifiée

1. **[Site]** Semaines de pré-saison : « Générer le brouillon » de la semaine 3.
2. **[Site]** Page de la saison → Pré-saison : durée `2`, « Enregistrer la pré-saison ». **Constater** : le site demande de
   confirmer la suppression du brouillon de la semaine 3 ; rien n'a encore changé. Confirmez.
3. **Constater** : la semaine 3 a disparu, les semaines 1 et 2 n'ont pas bougé. Dans le fil de la revanche : « La durée de
   la pré-saison a changé : ce match est à jouer au plus tard le … ».

### 9.11 Second seeding et validation

1. **[Site]** « Seeding et placement ». **Constater** : la semaine 2, désormais la dernière, est publiée : l'écran s'ouvre
   sur « 2. Répartition en divisions », avec le nombre de matchs restant à jouer. La liste suit le classement actuel (Elo), avec l'écart au
   classement prévu ; en choisissant une équipe, ses résultats inattendus viennent d'abord, puis les autres, avec
   « match proposé » ou « match libre ». Les boutons « Classement prévu » et « Classement actuel » changent l'ordre.
2. **[Site]** Ajustez, puis « Enregistrer la répartition ». **Constater** : la confirmation annonce « Division 1 » et
   « Division 2 », « sera créée ». Confirmez : « Répartition enregistrée. Vous pouvez encore la modifier. »
3. **Constater** (≤ 1 min) : une catégorie Discord par division ; les équipes placées sur les pages publiques des divisions.

### 9.12 Passage à la saison régulière

1. **[Site]** Les divisions viennent d'être créées : faites maintenant les étapes 3 et 4 de 8.1. Renommez la Division 2
   (**Constater** : sa catégorie Discord est renommée) et ajoutez-vous comme référent des **deux** divisions, pour être
   invité dans tous leurs fils (8.4).
2. **[Site]** Page de la saison : « Générer le calendrier » des deux divisions, puis « Configuration des semaines » comme en
   8.3 (étape 3), puis « Démarrer la saison ».
3. **[Outil]** `recette avancer --semaine 1`
4. **Constater** : la semaine 1 régulière est annoncée dans chaque division, avec ses fils. La revanche non jouée est « non
   joué » sur la page publique, sans forfait ni report. Aucun nouveau brouillon dans `#staff`.
5. **Constater** : le classement des divisions démarre à zéro, la pré-saison n'y compte pas.

La suite est la section 8, à partir de 8.4.

## 10. Tournoi pas à pas (#266)

Un tournoi se joue en une fois, sur n'importe quelle base amorcée, même pendant une saison. Règles : `SPEC.md` §6.
Comptez une demi-heure. Seule la validation automatique (10.4) demande d'attendre, cinq minutes.

**N'utilisez pas `avancer`** pendant cette section si une saison est en cours : ses matchs avanceraient aussi, avec
leurs échéances. Le tournoi n'en a pas besoin, son heure de début se règle sur le site.

### 10.1 Création et inscriptions

1. **[Site]** `/admin/saisons` : créez une saison de type « Tournoi », avec un nom et un **jour et une heure de début** : aujourd'hui,
   dans 30 minutes environ. **Constater** : le premier lundi, le rattrapage et la pré-saison disparaissent du formulaire ; n'importe
   quel jour est accepté.
2. **Constater** (≤ 1 min) dans Discord : une catégorie pour le tournoi, avec `#résultats`, `#matchs-du-tournoi` et
   `#discussion`.
3. **[Site]** Page du tournoi : ouvrez les inscriptions, et ajoutez-vous comme staff référent pour être invité dans tous
   les fils. **Constater** : « Démarrer le tournoi » est inactif, faute d'équipes.
4. **[Site]** Inscrivez votre équipe (`/mon-equipe`), en reprenant son roster. **Constater** : c'est possible même si elle joue
   une saison en cours. Sans équipe d'au moins 4 joueurs, passez : l'outil joue alors tout le tournoi.
5. **[Outil]** `recette inscrire-tournoi --equipes 6`, soit 7 équipes avec la vôtre. Sans la vôtre, retirez `--equipes 6` : les
   7 équipes fictives s'inscrivent.

### 10.2 Réglages et têtes de série

1. **[Site]** Page du tournoi : choisissez « Élimination simple » et le pick/ban **à partir des demi-finales**, mettez votre
   équipe à la **place 2**, puis « Enregistrer ». **Constater** : avec 7 équipes, la première est « Exemptée » du premier tour, les
   autres jouent.
2. **[Site]** « Démarrer le tournoi ». **Constater** : la fenêtre annonce les équipes dans l'ordre, l'exemptée, 3 tours, l'heure de
   début et la phase du pick/ban. Confirmez.
3. **[Site]** « Configuration des matchs ». **Constater** : un onglet de cartes par tour, déjà tirées ; le premier tour en cartes
   imposées, les demi-finales et la finale en pick/ban.

### 10.3 Premier tour

1. **Constater** (quelques secondes, l'heure de début étant dans moins d'une heure) : annonce dans `#matchs-du-tournoi` et
   un fil privé pour chacun des 3 matchs, sans bouton de créneau ni de report.
2. **[Outil]** `recette matchs`. **Constater** : 3 matchs « Tournoi », déjà planifiés.
3. **[Outil]** `recette jouer --match <id> --score 4-2` pour **un** match entre équipes fictives. **Constater** : résultat dans
   `#résultats` ; la page du tournoi donne l'avancement du tour ; `recette matchs` ne montre **aucune** demi-finale.

### 10.4 Validation automatique après 5 minutes

1. **[Outil]** Sur un autre match entre équipes fictives : `recette saisir-score --match <id> --equipe "<l'une des deux>" --score 4-1`,
   sans confirmer. **Constater** : « Score proposé » dans le fil, avec une échéance dans 5 minutes.
2. En attendant, jouez votre match : **[Discord]** **Saisir le score** dans le fil et gagnez, puis **[Outil]**
   `recette confirmer-score --match <votre match>`. Sans équipe à vous : `recette jouer`.
3. **Constater**, environ 5 minutes après la saisie de l'étape 1 : score validé automatiquement et annoncé.

### 10.5 Tours suivants

1. **Constater**, quelques secondes après le dernier résultat du premier tour : les **deux** demi-finales apparaissent ensemble,
   avec leurs fils ; le message mentionne les capitaines et dit que le tour précédent est terminé et que vous pouvez commencer. Le
   site affiche le nouveau tour en cours.
2. Demi-finales en pick/ban : **[Discord]** la vôtre comme en 8.7 (étapes 3, 4 et 6) ; **[Outil]** l'autre avec `recette jouer`.
   **Constater** : la finale ne s'ouvre qu'une fois les deux demi-finales validées.
3. Jouez la finale de la même façon.

### 10.6 Fin du tournoi

1. **[Site]** Page du tournoi (menu public) : **Constater** : arbre complet, classement où le vainqueur est premier et le finaliste
   deuxième.
2. **[Site]** « Clore le tournoi », puis confirmez. **Constater** : statut « Terminé ».
3. **Constater** : la saison en cours, son classement, l'accueil et `/classement` n'ont pas changé.

Pour l'élimination double, recommencez avec un autre tournoi et 5 équipes (`recette inscrire-tournoi --equipes 5`) : une
équipe battue une fois joue encore dans l'arbre des perdants, et chaque tour attend la fin du précédent dans les deux arbres.

## 11. Mettre à jour une recette déjà installée sans perdre ses données

Les données sont dans le volume de postgres : changer d'image n'y touche pas. **N'utilisez jamais `rc down -v`** ici.
Depuis le dossier de la recette, avec l'alias `rc` de la section 5 :

```bash
# 1. Copie de secours de la base, et arrêt des anciens services.
rc exec -T postgres sh -c 'pg_dump -U "$POSTGRES_USER" -Fc "$POSTGRES_DB"' > "$HOME/recette-$(date +%F-%H%M).dump"
rc stop web bot

# 2. Nouveau code, et nouvelle valeur d'APP_COMMIT dans .env.recette (l'étiquette des images).
git pull
sed -i "s/^APP_COMMIT=.*/APP_COMMIT=$(git rev-parse --short HEAD)/" .env.recette
set -a; . ./.env.recette; set +a

# 3. Nouvelles images.
for t in migrate web bot; do
  docker build --target "$t" --build-arg APP_COMMIT="$APP_COMMIT" -t "$IMAGE_PREFIX-$t:$APP_COMMIT" .
done

# 4. Migrations, puis redémarrage sur les nouvelles images.
rc run --rm migrate
rc up -d web bot
rc ps

# 5. L'outil lui-même.
SQLX_OFFLINE=true cargo build --release -p splat-recette
```

**Constater** : `rc ps` montre `web` et `bot` avec la nouvelle étiquette ; `curl -s http://localhost:3000/healthz` répond
`"status":"ok"`, le nouveau commit et `"pending":0` ; `recette matchs` liste les mêmes matchs qu'avant. Ne relancez pas
`amorcer` : il refuse une base déjà amorcée. Pour jouer la pré-saison sur cette base : 9.0, « Base déjà amorcée ». Pour un tournoi : section 10.

## 12. Compte rendu à poster sur #95

Aucune donnée personnelle : n'y mettez que les comptes fictifs et « le propriétaire ». Ne collez ni jeton ni
identifiant réel.

```markdown
## Compte rendu de recette — saison complète

- Date : AAAA-MM-JJ
- Version testée : commit `<sha>` (images construites localement, docker-compose.prod.yml + docker-compose.recette.yml)
- Environnement : application et serveur Discord de test, 1 compte réel (admin, staff, capitaine), joueurs fictifs via `splat-recette`

### Lignes
- [ ] Admin : réglages de l'organisation, saison, divisions, référents (#69) ; catégories et salons créés (#84).
- [ ] Joueurs : `/inscription` (#85), pseudo, création d'équipe, invitation, rejoindre, capitaines (#74, #75).
- [ ] Pré-saison (#219) : seeding, brouillon, publication, matchs libres, échange, durée modifiée, second seeding (section 9).
- [ ] Tournoi (#266) : création, inscriptions, têtes de série, tours enchaînés, pick/ban, validation après 5 minutes, clôture (section 10).
- [ ] Placement (#70), configuration des semaines dont une en pick/ban (#71), génération du calendrier, démarrage de la saison.
- [ ] Début de semaine : annonce et fils privés (#86).
- [ ] Planification par le site et par le fil (#77, #87) ; relance du jeudi et rappel 1 h (#94).
- [ ] Score en cartes imposées : saisie, validation, contestation, décision staff (#78, #88, #80) ; validation automatique après 24 h (#92) ; annonce dans `#résultats` (#91).
- [ ] Pick/ban complet dans un fil, dont un délai dépassé et un redémarrage du bot en plein déroulé (#90).
- [ ] Report demandé, accepté, validé ; échéance de fin de semaine (#79, #89, #93).
- [ ] Mouvement en saison : transfert validé, équipe quittée notifiée (#76, #91).
- [ ] Clôture avec une égalité et un match de départage (#82).
- [ ] Pages publiques cohérentes avec les actions (#72, #73) ; `/classement` et `/equipe` (#85).
- [ ] Chaque écart accepté par le propriétaire (liste de #55) est soit livré, soit consigné comme abandonné.

### Robustesse face aux joueurs fictifs
- Invitations dans les fils refusées et journalisées sans blocage : oui / non
- Événements en échec (`bot_events` avec `attempts > 0`) : aucun / liste

### Écarts du scénario par rapport à #95
| Écart | Raison |
|---|---|
| Fictifs Alpha et Fictifs Bravo ont 5 joueurs, pas 4 | le minimum de 4 (`ROSTER_MIN`) interdit le transfert et le départ d'une équipe de 4 |

### Écarts de #55
| Écart | Livré / abandonné | Remarque |
|---|---|---|

### Anomalies ouvertes
| Ticket | Ligne | Bloquante pour la bascule (#41) ? |
|---|---|---|
```

## 13. Remise à zéro et nettoyage

- Repartir de zéro : `rc down -v` (supprime la base de recette), puis `rc run --rm migrate`, `rc up -d web bot` et
  `recette amorcer …`. `amorcer` refuse une base qui contient déjà une organisation.
- Fin de recette : `rc down -v`, puis `docker rmi "$IMAGE_PREFIX-migrate:$APP_COMMIT" "$IMAGE_PREFIX-web:$APP_COMMIT" "$IMAGE_PREFIX-bot:$APP_COMMIT"`.
  Dans Discord, supprimez le serveur de test si vous n'en avez plus besoin, et réinitialisez le jeton du bot de test
  dans le portail.
