# splat-league — Spécification

> Nom provisoire. Plateforme de gestion de ligues Splatoon 3 : site web + bot Discord + (v2) import automatique des résultats SplatNet 3.
> Inspiration : sendou.ink (UX, fonctionnalités), Splatelo (import SplatNet, présentation des matchs) et l'ancien site de la ligue (identité visuelle). Aucun code repris.

## 1. Périmètre par version

| Version | Contenu |
|---|---|
| **v1** | Organisations, ligues, saisons, divisions, équipes, rosters, mouvements de joueurs, calendrier round-robin, planification, reports, pick/ban, saisie manuelle des scores, classement, site public, bot Discord, back-office staff. |
| **v2** | Import automatique SplatNet 3, statistiques (carte / mode / joueur), playoffs optionnels, pré-saison en rondes suisses et proposition de placement en divisions (§16). |
| Hors scope | Agents libres, seeding automatique, montée/descente, i18n, inscription self-service d'organisation, Elo, recherche globale (v1), application installable (PWA) et notifications push du navigateur, calendrier aller-retour. |

## 2. Modèle du domaine

```
Organization (= 1 serveur Discord)
 └─ League
     └─ Season
         └─ Division (rang 1 = plus haute)
             ├─ SeasonTeam (inscription d'une Team à la saison, porte le roster)
             └─ Week → Match → Game
Team (durable, traverse les saisons)
Player (= compte Discord) + historique des pseudos en jeu
```

- Toutes les tables portent un `organization_id` dès la v1 (multi-organisation prévu ; une seule organisation créée à la main en v1).
- Un seul bot sert toutes les organisations ; l'organisation est identifiée par l'id du serveur Discord.

## 3. Rôles

| Rôle | Source | Droits |
|---|---|---|
| Admin d'organisation | Rôle Discord configurable | Tout. |
| Staff | Rôle Discord configurable | Valide les mouvements et reports, tranche les litiges, saisit/corrige des scores. Peut agir sur toutes les divisions. |
| Staff référent | Assignation par division (1..n) | Reçoit en priorité les notifications de sa division. |
| Capitaine | Par équipe (1..n), dans l'application | Gère l'équipe, le roster, planifie, déclare/valide les scores, fait le pick/ban, demande les reports. Doit faire partie du roster. |
| Joueur | Compte Discord | S'inscrit, déclare son pseudo en jeu. |

Notifications staff : mention Discord du/des référent(s) dans un salon staff + file « à traiter » filtrable par division dans le back-office.

## 4. Identité

- Authentification : **Discord OAuth uniquement** (site et bot partagent l'identité Discord).
- Pseudo en jeu `nom#1234` déclaré à l'inscription. Changement interdit en saison sauf déclaration via site/bot ; **historique daté** conservé (sert à l'association des parties en v2). Pas de notification staff.

## 5. Saisons, divisions, équipes

- Les équipes s'inscrivent pendant une période d'inscription ; l'admin les **place manuellement** dans les divisions. Nombre de divisions et d'équipes par division libre.
- Team durable : réinscription à chaque saison, option « reprendre le roster précédent » ; le roster d'une saison n'a aucune contrainte vis-à-vis de la précédente. Historique des saisons visible sur pages équipe et joueur.
- Création d'équipe : un capitaine crée l'équipe sur le site, invite par lien ; le joueur se connecte via Discord, renseigne son pseudo en jeu, rejoint.

### Roster

- Maximum **8 joueurs**, pas de titulaire/remplaçant.
- Un joueur appartient à **une seule équipe par saison**.

### Mouvements de joueurs (à partir de la semaine 1)

- Avant la semaine 1 : ajouts libres, sans quota.
- Quotas **par équipe et par saison** : **2 ajouts** + **2 transferts entrants** (le transfert A → B consomme le quota de B).
- Aucun ajout/transfert si le roster est à 8.
- Départs libres, sans quota.
- Pas de fenêtre de transfert.
- Transfert : demandé par un capitaine de B → accepté par le joueur → **validé par le staff**. L'équipe A est notifiée.
- Tous les mouvements (ajouts, transferts, départs) sont **validés par le staff** (règle susceptible d'être assouplie plus tard).
- **Règle de division** : un joueur de la division n peut être transféré vers une division m si **m ≤ n + 1** (descente d'au plus une division, montée libre). Ex. : D1 → D1/D2 seulement ; D7 → D1 autorisé.

## 6. Calendrier

- Une saison = **round-robin simple** par division, généré automatiquement (méthode du cercle, exemption si nombre impair).
- **1 match par semaine**. Semaine = lundi 00:00 → dimanche 23:59, fuseau configurable par organisation (défaut `Europe/Paris`).
- Après la dernière semaine : **semaine(s) de rattrapage** pour les matchs reportés (défaut 1, configurable jusqu'à 2).
- Pas de montée/descente. Playoffs optionnels en v2.

## 7. Planification

- Un capitaine propose **autant de créneaux qu'il veut** ; un capitaine adverse en accepte un → l'heure du match est fixée et publiée.
- Relance des capitaines si aucun créneau n'est fixé le jeudi.
- Rappel automatique **1 h avant** le match.

## 8. Reports

- Quota : **2 reports par équipe et par saison**, **1 en attente maximum**.
- Report demandé : accord des **deux équipes** + **validation staff**. Le match passe en semaine de rattrapage.
- **Match non planifié à la deadline** → report automatique, compté pour **les deux équipes** :
  - une équipe hors quota (2 reports utilisés ou 1 déjà en attente) → **forfait pour elle** ;
  - les deux hors quota → **décision staff**.
- **Deadline** = fin de la semaine actuelle du match : **dimanche 23:59** dans le fuseau de l'organisation (semaine de rattrapage comprise). Pas de jour butoir configurable, pas d'horaire imposé par défaut.
- **Match planifié mais non joué** → décision staff : report ou forfait d'une équipe. **Un report décidé par le staff ne compte dans le quota d'aucune équipe.**
- **Match non joué à la fin du rattrapage** → décision staff.

## 9. Format de match

- **Bo7** (premier à 4 manches).
- **Modes des manches imposés par l'organisation, par semaine.**
- Cartes, au choix par semaine :
  - **imposées** : l'organisation fixe la carte de chaque manche ;
  - **pick/ban** : voir ci-dessous.
- Liste de cartes par mode et par semaine configurable, avec option « toutes les cartes du jeu ».
- Cartes et modes de Splatoon 3 : **liste statique dans le code**.

### Pick/ban

1. **Manche 0** en Guerre de territoire, carte imposée par l'organisation. **Ne compte pas au score** ; sert à déterminer qui bannit/choisit.
2. Manche 1 : le gagnant de la manche 0 **bannit** (1 carte, nombre configurable), le perdant **choisit** dans la liste du mode de la manche.
3. Manches suivantes : le gagnant de la manche précédente bannit, le perdant choisit.
4. Une carte déjà jouée dans le match est exclue.
5. Délai par action : **2 min** (configurable par organisation). Dépassé : pas de ban / carte tirée au hasard parmi les restantes.
6. Déroulé en direct dans le fil Discord du match, via boutons ; après chaque manche, n'importe quel capitaine clique sur le vainqueur.

## 10. Scores et classement

- Saisie **manche par manche** (vainqueur, carte, mode) :
  - pick/ban : saisie en direct pendant le déroulé ;
  - cartes imposées : saisie à la fin du match.
- Score final soumis au **capitaine adverse** : validation explicite ou **automatique après 24 h**. Contestation → décision du staff (référent notifié).
- Points : victoire **3**, défaite **0**. Forfait = **4-0**. Pas de double forfait.
- **Matchs repris de l'ancienne plateforme** : seul le score du match est connu, pas les manches. Il est stocké tel quel sur le match et compte au classement comme un score saisi (points, différence de manches, confrontation directe). Il n'apparaît pas dans les statistiques par carte, mode ou joueur. L'application ne crée jamais un tel score.
- Départage : points → **différence de manches** → confrontation directe → **match(s) de départage**.
- Égalité en cours de saison : normale, rang partagé, aucune alerte.
- Égalité persistante à la clôture (cas possible : égalité circulaire à 3+ équipes) : alerte staff ; le staff crée un ou plusieurs **matchs de départage** (Bo7, même déroulé qu'un match normal) dans une semaine de départage. Ils ne comptent ni dans les points ni dans la différence de manches : ils ne servent qu'à ordonner les équipes encore à égalité.

## 11. Bot Discord

À la création d'une division, le bot crée une **catégorie** contenant :
- `#résultats` (annonce des résultats validés ; **classement de la division chaque lundi**, à partir de la semaine 2),
- `#matchs-de-la-semaine` (annonce des matchs de la semaine qui commence),
- `#discussion` (général),
- un **fil privé par match** (membres des deux équipes + staff référent) : planification, pick/ban, saisie des scores, rappels, report, contestation.

Salons visibles par tout le serveur ; seuls les fils de match sont privés.
Commandes slash : inscription, voir son équipe, classement, changement de pseudo en jeu.
Inscription d'équipe, roster, mouvements et back-office restent sur le site.

**Tâches planifiées** : exécutées **dans le processus du bot** — annonce de début de semaine et fils de match, classement du lundi, validation automatique des scores (24 h), échéance de fin de semaine, relance du jeudi et rappel 1 h avant, rondes et échéance de la pré-saison. Chaque tâche est rejouable : un bot redémarré rattrape ce qu'il a manqué.

## 12. Site web

- Lecture **publique sans connexion** : classements, calendrier, résultats, détail des manches d'un match, pages équipe et joueur.
- Pendant les inscriptions, **liste publique des équipes inscrites** sur l'accueil et sur la page de la saison.
- Les adresses de l'ancien site (identifiants numériques) **redirigent** de façon permanente vers les pages équivalentes.
- Connexion requise pour agir.
- Back-office admin/staff : configuration des saisons/divisions/semaines (modes, cartes, format), placement des équipes, file « à traiter », validation des mouvements et reports, litiges, corrections.
- Français uniquement, textes en dur.

### Interface

- **Identité** : nom affiché « Splatoon Baguette League » (« SBL » sur petit écran), logo SBL de l'ancien site, inchangé. Pied de page : « site non officiel, non affilié à Nintendo ».
- **Direction visuelle** : identité de l'ancien site (fond très sombre, dégradé violet → cyan, police Outfit, podium or / argent / bronze) avec la sobriété de sendou.ink (tableaux denses, effets limités).
- **Thèmes** : clair et sombre, bascule dans la barre du haut ; sans choix, le thème suit la préférence du système. Le choix est mémorisé dans un cookie.
- **Navigation** : barre en haut ; menu repliable sur mobile. Un lien n'apparaît que si sa page existe.
- **Technique** : CSS natif — jetons en variables CSS (`crates/web/assets/app.css`), gabarits askama (`crates/web/templates/`). Aucune bibliothèque de composants ni framework CSS. Police Outfit hébergée par le site, aucun service tiers de polices.
- **Composants partagés** (gabarits partiels askama dans `crates/web/templates/`) : tout écran les utilise plutôt que des styles propres ; aucune couleur en dur hors des jetons.
- **Repris de l'ancien site** : barre d'avancement de la saison sur l'accueil, badges de statut colorés, fil d'Ariane (Saisons › Saison › Division), podium dans les classements.
- **Images du jeu** : vignettes des cartes et icônes des modes sur les pages de match, la configuration des semaines et le pick/ban ; image de la carte en fond de chaque manche sur la page de match (comme Splatelo). Images de cartes extraites du jeu (© Nintendo), icônes de modes dessinées pour le site.
- **Accessibilité** : contraste AA du texte dans les deux thèmes, focus visible, navigation au clavier, animations coupées si l'utilisateur les refuse.

## 13. v2 — Import SplatNet 3 (modèle Splatelo)

- Liaison **volontaire** du compte Nintendo sur le site ; `session_token` **chiffré au repos** (AES-256-GCM, clé hors base). Déliage = suppression immédiate.
- Token `f` via **nxapi-znca-api** : client à enregistrer auprès de nxapi-auth ; consentement explicite des joueurs (id_token/coral token transmis à un tiers). Le consentement est recueilli avant la liaison ; `nintendo_links.created_at` en est la trace, remise à jour à chaque nouvelle liaison (ADR 0003).
- Interrogation des parties privées **uniquement dans la fenêtre du match** (dès l'heure prévue, ~2 h 30 max).
- Association d'une partie : mode + carte prévus + joueurs adverses (pseudo / id npln, avec l'historique des pseudos).
- Résultat importé **validé automatiquement**. Secours : un staff sélectionne les manches dans l'historique.
- Prérequis posés dès la v1 : heure de match précise, mode et carte de chaque manche stockés.
- Risques connus : usage non officiel (CGU Nintendo), dépendance à nxapi, historique limité aux 50 dernières parties privées.

## 14. Stack et infrastructure

- Workspace **Cargo**, Rust (voir `docs/adr/0001-migration-rust.md`) :
  - `crates/core` : règles métier pures (calendrier, score, classement, pick/ban, playoffs, import)
  - `crates/db` : PostgreSQL via sqlx (requêtes vérifiées à la compilation, cache `.sqlx` hors-ligne), migrations `sqlx migrate`, binaire `migrate`
  - `crates/web` : axum + askama, rendu serveur, fonctionne sans JavaScript
  - `crates/bot` : serenity + poise, binaire `register-commands`, et les tâches planifiées de la saison (#56)
  - `crates/worker` : import SplatNet (v2)
- Hébergement : VPS IONOS 4 vCore / 4 Go RAM / 120 Go NVMe, **docker-compose** + **Caddy** (HTTPS), sauvegarde Postgres quotidienne.
- **Domaine** : `baguette-league.eu`. Le nom de code du dépôt reste un placeholder.
- **Remplacement** : l'application remplace la plateforme existante de la ligue (API Symfony, front Vue, bot Discord historique), sur le même VPS. Pas de coexistence durable : la bascule se fait dans une fenêtre de maintenance (voir §15). Seuil de bascule : **parité fonctionnelle complète** — l'ancienne plateforme n'est éteinte que lorsque la nouvelle couvre une saison complète (inscription, planification, scores, reports, pick/ban et bot). Les données de l'ancienne base sont reprises intégralement (à venir, #46).
- **Reverse proxy** : Caddy, HTTPS automatique (certificats Let's Encrypt émis par Caddy).
- **PostgreSQL 17** (aligné sur `docker-compose.dev.yml`).
- **Images Docker** construites par GitHub Actions et publiées sur le registre de conteneurs GitHub ; le VPS ne construit rien.
- `crates/worker` (import SplatNet 3) **n'est pas déployé** tant que le client nxapi réel n'existe pas (#8). Il n'exécute pas les tâches planifiées de la saison : elles tournent dans le bot.

## 15. Exploitation

- **Migrations** : jamais au démarrage d'un service ; une étape de déploiement explicite et unique, avant le redémarrage des services ; migrations « expand/contract » pour qu'un retour au code précédent reste possible sans retour de base. Détail : `docs/production/migrations.md`.
- **Sauvegarde** : dump PostgreSQL quotidien, rétention 7 quotidiens + 4 hebdomadaires, restauration testée automatiquement. Détail : `docs/production/sauvegarde.md` (restauration testée par `deploy/backup/test-restore.sh`).
- **Déploiement** : sur push de `main` et déclenchement manuel uniquement ; un workflow qui lit une clé de déploiement n'est jamais déclenchable par une pull request (le dépôt est public).
- **Variables d'environnement** : inventaire des noms dans `docs/production/variables.md` ; aucune valeur dans le dépôt.
- **Supervision** : chaque service expose ou pousse un signal de santé ; la version déployée est lisible publiquement.

## 16. v2 — Pré-saison et placement

Vocabulaire : `GLOSSARY.md`. Décision : `docs/adr/0002-preseason-rondes-suisses.md`.

### Format

- Pré-saison **optionnelle**, activée par saison, au début de la saison, **sans divisions** : toutes les équipes inscrites jouent dans un même classement, en **rondes suisses**.
- Nombre de rondes fixé par l'admin ; ⌈log₂ N⌉ (minimum 1) est suggéré, N = nombre d'équipes.
- **Une ronde par semaine**, avec la même planification et le même format de match (Bo7, pick/ban, §7 et §9) qu'un match normal. La ronde suivante est générée le lundi 00:00, même si des matchs de la précédente sont en retard ; le staff peut régénérer une ronde tant qu'aucun de ses matchs n'est planifié.
- **Ni report ni rattrapage** (§8 ne s'applique pas) : un match non joué à la deadline passe au statut **« non joué »**, sans forfait ni sanction.
- Matchs et résultats de pré-saison **publics** ; la phase « pré-saison » est disponible dans le filtre des statistiques.

### Appariement

- **Ronde 1** : équipes ordonnées par division puis par classement final de la saison précédente ; les nouvelles équipes (sans historique) sont placées en fin de liste, dans un ordre aléatoire. Appariement haut contre bas.
- **Rondes suivantes** : équipes au même bilan (nombre de victoires), **sans revanche** ; un groupe impair renvoie sa dernière équipe vers le groupe inférieur.
- **Un bye au plus par équipe** quand N est impair ; il compte comme une **victoire 4-0**, mais pas comme un match joué.

### Classement suisse

| Critère | Règle |
|---|---|
| 1. Victoires | Bye compris ; match non joué : ni victoire ni défaite. |
| 2. Buchholz | Somme des victoires des adversaires appariés, matchs joués **et** non joués compris ; un bye n'apporte aucun adversaire. |
| 3. Différence de manches | Un bye compte 4-0. |
| 4. Confrontation directe | Entre équipes encore à égalité. |

Égalité non tranchée : **rang partagé**, sans alerte staff ni match de départage (la pré-saison est indicative). Pas de points 3/0.

### Roster

- Mouvements **libres et sans quota** pendant la pré-saison (§5), avec un minimum de **4 joueurs** (déjà implémenté : `RosterPhase::Locked` dans `crates/core/src/roster.rs`). Une équipe à moins de 4 joueurs n'entre pas en pré-saison.

### Pré-saison obligatoire et éligibilité

- Option **pré-saison obligatoire** pour accéder à la saison régulière, avec un **minimum de matchs joués** (⌈rondes / 2⌉ par défaut). Les byes et les matchs non joués ne comptent pas.
- **Forçage d'éligibilité** par l'admin, équipe par équipe : contourne le minimum de matchs, **pas** le minimum de 4 joueurs.
- Motif d'inéligibilité affiché tel quel dans l'écran de placement (ex. « 1 match joué sur 3 requis »).

### Proposition de placement

- L'admin fixe le nombre de divisions et la taille de chacune. La proposition remplit D1, puis D2…, dans l'ordre du classement suisse.
- Deux colonnes hors divisions : **« à placer »** (éligibles sans match joué) et **« non éligible »** (avec la raison).
- L'admin ajuste (glisser-déposer) puis **valide** : **jamais de placement automatique sans validation**. La validation crée les inscriptions en division de la saison régulière ; elle n'oppose aucune règle d'éligibilité ni de taille de division à l'admin, sa seule limite dure est le roster minimum.
- Sélectionner une équipe affiche son rang suisse, son bilan V-D, son Buchholz, sa différence de manches, la division et le classement final de sa saison précédente, son roster actuel et ses matchs de pré-saison (ronde, adversaire avec son rang suisse et sa division précédente, score, statut joué / non joué / bye, détail des manches).

### Données

- **Conteneur de pré-saison** : une ligne de `divisions` avec `kind = 'preseason'` et `rank = 0` (au plus une par saison), non classée et non affichée comme une division ; elle porte les semaines et les matchs de la pré-saison, ce qui réutilise la planification, le pick/ban et l'import.
- **Byes** : table dédiée `preseason_byes` (un bye n'a pas d'adversaire, ce n'est pas une ligne de `matches`).
- **Dates** : `seasons.first_monday` reste le premier lundi de la **saison régulière** ; la pré-saison a sa propre colonne `preseason_first_monday`, antérieure.
- Configuration de saison : pré-saison activée, nombre de rondes, pré-saison obligatoire, minimum de matchs ; forçage d'éligibilité par équipe.

### Hors scope

Placement entièrement automatique, montée/descente entre saisons, report et rattrapage en pré-saison.
