# splat-league — Spécification

> Nom provisoire. Plateforme de gestion de ligues Splatoon 3 : site web + bot Discord + (v2) import automatique des résultats SplatNet 3.
> Inspiration : sendou.ink (UX, fonctionnalités), Splatelo (import SplatNet, présentation des matchs) et l'ancien site de la ligue (identité visuelle). Aucun code repris.

## 1. Périmètre par version

| Version | Contenu |
|---|---|
| **v1** | Organisations, ligues, saisons, divisions, équipes, rosters, mouvements de joueurs, calendrier round-robin, planification, reports, pick/ban, saisie manuelle des scores, classement, site public, bot Discord, back-office staff. |
| **v2** | Import automatique SplatNet 3, statistiques (carte / mode / joueur), playoffs optionnels, pré-saison avec seeding du staff, matchs proposés et libres, et aide au placement en divisions (§16), tournois (§6). |
| Hors scope | Agents libres, seeding automatique, montée/descente, i18n, inscription self-service d'organisation, Elo en saison régulière, recherche globale (v1), application installable (PWA) et notifications push du navigateur, calendrier aller-retour. |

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
- Un **tournoi** (§6) est une saison d'un autre type (`seasons.kind`), sans phase régulière : une seule division, qui porte l'arbre.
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
- **Fermeture automatique des inscriptions** (saison avec pré-saison, §16) : avec N semaines et un minimum de M matchs, elles ferment au début de la semaine N − max(M, 1) + 1 (lundi 00:00, fuseau de l'organisation). Une équipe inscrite pendant une semaine joue à partir de la suivante. Exemple : 4 semaines, 2 matchs → dernière inscription en semaine 2. La date est affichée aux capitaines et aux admins, et suit la durée et le minimum. Elle vaut pour une nouvelle équipe et pour une réinscription, pas pour les joueurs qui rejoignent une équipe inscrite. Le statut de la saison ne change pas. Sans pré-saison : inscriptions ouvertes jusqu'au démarrage de la saison.
- **Inscription exceptionnelle** : après la fermeture, un admin crée un lien **à usage unique**, valable 7 jours, annulable, et sans effet une fois un calendrier de division généré. Mêmes exigences qu'une inscription habituelle.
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
- Pas de montée/descente.

### Playoffs

Facultatifs, par division. Ils concluent la division entre ses N meilleures équipes et décident de son classement (§10).

- **Réglages** : à la création de la division, puis modifiables jusqu'au démarrage. N = **4, 6 ou 8**, sans dépasser le nombre d'équipes de la division (contrôlé dès que le calendrier est généré : les équipes ne changent plus). Format : élimination **double** (présélectionné) ou **simple**.
  - Simple : **match pour la 3e place** au choix, présélectionné, la même semaine que la finale.
  - Double à 6 : la 5e et la 6e commencent dans l'**arbre gagnant** (présélectionné) ou dans l'**arbre perdant**.
- **Qualification** : les N premières de la phase régulière, tous ses matchs joués (rattrapage et départage compris). Une égalité à la limite doit d'abord être tranchée (§10).
- **Démarrage** : par un admin, avec confirmation. Il fige les qualifiées et leur ordre, et crée une semaine par tour, à partir du lundi qui suit la dernière semaine, ou de la semaine en cours si elle est déjà passée. Une semaine créée reprend les cartes de la semaine de même numéro d'une autre division, si elles sont configurées.
- **Un tour par semaine**, donc un match par équipe et par semaine au plus. Durée : 2 semaines à 4 équipes et 3 à 6 ou 8 en simple ; 4 à 4 équipes et 6 à 6 ou 8 en double (5 à 6 équipes si la 5e et la 6e commencent dans l'arbre perdant).
- **Tirage** : la mieux classée contre la moins bien classée ; la 1re et la 2e ne peuvent se rencontrer avant la finale du tableau. À 6, elles sont exemptées du premier tour, sauf si la 5e et la 6e commencent dans l'arbre perdant : la 6e y joue alors contre le perdant le mieux classé du premier tour, la 5e contre l'autre.
- **Élimination double** : une défaite dans l'arbre gagnant envoie dans l'arbre perdant, une défaite dans celui-ci élimine. À 6 et 8, les tableaux sont croisés pour éviter une revanche immédiate. **Grande finale** en un seul match, quel que soit le parcours des finalistes.
- Un match se crée dès que ses deux équipes sont connues, quelle que soit la façon dont le résultat est validé. Un résultat ne peut plus changer de vainqueur une fois créé un match qui en dépend, dans l'un ou l'autre tableau.
- Mêmes règles de match (§9), sans report possible (§8). Une saison ne peut être close tant que des playoffs démarrés ne sont pas finis.

### Tournois

Un tournoi se crée comme une saison et se déroule comme des playoffs, sans phase régulière avant.

- **Création** : même formulaire qu'une saison (type « Tournoi », ligue, nom, **jour et heure de début**, sans contrainte de jour). Ni division à créer, ni pré-saison, ni rattrapage. Le bot crée ses salons comme ceux d'une division, avec `#matchs-du-tournoi` à la place de `#matchs-de-la-semaine`.
- **Inscriptions** : celles d'une saison (§5), ouvertes jusqu'au démarrage. Une équipe engagée dans une saison peut aussi s'inscrire à un tournoi, avec un roster propre à celui-ci.
- **Nombre d'équipes** : à partir de **3**, pair ou impair, sans maximum. Une équipe de moins de 4 joueurs ne participe pas.
- **Têtes de série** : ordre proposé d'après la dernière saison terminée de la ligue (division, puis rang final), puis l'ordre d'inscription pour les autres. L'admin peut le changer jusqu'au démarrage.
- **Avantage aux mieux classées** : quand le nombre d'équipes n'est pas une puissance de deux (4, 8, 16…), les premières têtes de série sont **exemptées du premier tour**. À 5 équipes, les trois premières ; à 7, la première. En élimination double, l'arbre perdant peut aussi avoir des exemptions.
- **Format** : élimination **double** (présélectionné) ou **simple**, avec match pour la 3e place au choix (sauf à 3 équipes). Format et heure de début sont modifiables jusqu'au démarrage.
- **Démarrage** : par un admin, avec confirmation, avant ou après l'heure de début. Il ferme les inscriptions, fige le format et les têtes de série, et crée les tours. Un tournoi démarré après son heure de début commence aussitôt.
- **Tours enchaînés** : pas de rythme hebdomadaire, un tournoi peut se jouer entièrement dans la journée. Pas de créneau à proposer : un match est planifié d'office. **Un tour ne commence que lorsque tous les matchs du précédent sont joués**, dans les deux arbres : ses matchs se créent alors ensemble, même si les équipes de l'un étaient connues avant. Le site affiche le tour en cours et son avancement. Le bot ouvre les fils du premier tour une heure avant le début ; ceux des suivants s'ouvrent quelques secondes après le dernier résultat, avec « vous pouvez commencer » et une mention des capitaines. Un score sans réponse de l'adversaire est validé après **5 minutes** (24 h ailleurs). Un match encore à jouer 7 jours après le début, ou après l'ouverture de son tour, est signalé au staff.
- **Configuration des matchs** : l'admin choisit à partir de quelle phase on joue en **pick/ban** (jamais, finale seulement, demi-finales, quarts, huitièmes, tous les matchs) ; avant, cartes imposées, tirées au hasard au démarrage. En élimination double, l'arbre perdant suit le tour de l'arbre gagnant. Chaque tour reste modifiable tant qu'aucun match du tour n'a commencé.
- **Ensuite**, règles des playoffs : tirage, corrections, aucun report, clôture une fois la finale jouée.
- **Indépendant des saisons** : il ne remplace pas la saison en cours sur l'accueil ni dans `/classement`, et ne sert pas au préremplissage du seeding d'une saison.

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
- **Génération facultative** des cartes imposées d'une semaine, pré-saison comprise : sept cartes au hasard parmi toutes celles du jeu, jamais deux fois la même. Les modes ne changent pas ; rien n'est enregistré avant la validation de l'admin.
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
- **Classement des saisons passées** : celui publié par Toornament est repris tel quel (`historical_standings`) et affiché sans recalcul, avec les nuls et les forfaits à part. Toornament y est la source de vérité, matchs et classements. Son barème diffère de celui-ci : nul à 1 point, aucune manche comptée pour un forfait sans score.
- **Division avec playoffs** : une fois commencés, **leur classement est celui de la division**, partout où il apparaît (site et bot). Vainqueur 1er, finaliste 2e, puis selon le tour d'élimination ; le match pour la 3e place, s'il existe, fixe les 3e et 4e places. Les équipes éliminées au même tour sont départagées par leur rang de phase régulière. Les non-qualifiées suivent, dans l'ordre de la phase régulière. Pendant les playoffs, les équipes encore en course passent devant. Le **classement de la phase régulière** reste affiché à part ; les playoffs n'en changent ni les points ni l'ordre.
- **Tournoi** : classement selon le tour d'élimination, comme des playoffs ; les équipes éliminées au même tour sont départagées par leur tête de série. Le bilan affiché (victoires, manches) compte tous ses matchs.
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

**Tâches planifiées** : exécutées **dans le processus du bot** — annonce de début de semaine et fils de match, classement du lundi, validation automatique des scores (24 h), échéance de fin de semaine, relance du jeudi et rappel 1 h avant, brouillons et échéance de la pré-saison. Chaque tâche est rejouable : un bot redémarré rattrape ce qu'il a manqué.

## 12. Site web

- Lecture **publique sans connexion** : classements, calendrier, résultats, détail des manches d'un match, pages équipe et joueur.
- Pendant les inscriptions, **liste publique des équipes inscrites** sur l'accueil et sur la page de la saison.
- Les adresses de l'ancien site (identifiants numériques) **redirigent** de façon permanente vers les pages équivalentes.
- Connexion requise pour agir.
- Back-office admin/staff : configuration des saisons/divisions/semaines (modes, cartes, format), placement des équipes, file « à traiter », validation des mouvements et reports, litiges, corrections.
- Français uniquement, textes en dur.
- **Pages légales**, liées dans le pied de page : `/mentions-legales`, `/confidentialite`, `/conditions-utilisation`. Toute nouvelle donnée personnelle, tout nouveau cookie ou service tiers met à jour `/confidentialite` dans la même PR (import SplatNet 3 compris, §13). Demandes d'effacement : `docs/production/donnees-personnelles.md`.

### Interface

- **Identité** : nom affiché « Splatoon Baguette League » (« SBL » sur petit écran), logo « SBL » en Big Shoulders Display, Citron vert. Pied de page : « site non officiel, non affilié à Nintendo ».
- **Direction visuelle** : charte de la ligue (`docs/charte-graphique.md`) : violets et Citron vert, plaques inclinées, bandes diagonales dans les en-têtes, ni arrondi ni ombre. Elle remplace l'identité de l'ancien site.
- **Thèmes** : clair et sombre, bascule dans la barre du haut ; sans choix, le thème suit la préférence du système. Le choix est mémorisé dans un cookie.
- **Navigation** : barre en haut ; menu repliable sur mobile. Un lien n'apparaît que si sa page existe.
- **Technique** : CSS natif — jetons en variables CSS (`crates/web/assets/app.css`), gabarits askama (`crates/web/templates/`). Aucune bibliothèque de composants ni framework CSS. Polices Big Shoulders Display et Barlow hébergées par le site, aucun service tiers de polices.
- **Composants partagés** (gabarits partiels askama dans `crates/web/templates/`) : tout écran les utilise plutôt que des styles propres ; aucune couleur en dur hors des jetons.
- **Repris de l'ancien site** : barre d'avancement de la saison sur l'accueil, badges de statut, fil d'Ariane (Saisons › Saison › Division).
- **Playoffs** : sur la page de la division, avant la phase régulière, un **arbre** (`crates/web/src/bracket.rs`) : une colonne par tour, arbre gagnant en haut, arbre perdant en dessous, finale à droite. Il s'affiche avant, pendant et après les playoffs ; une place inconnue dit d'où viendra l'équipe. Trop large pour l'écran, il défile dans son cadre : bord estompé et bouton du côté où il continue.
- **Tournoi** : une seule page, son arbre et son classement. Pas de dates par tour, seulement l'heure de début. Accueil : liste « Tournois », à part de la saison en cours.
- **Matchs d'une équipe** : sur la page d'une division, survoler une équipe (arbre, classements, calendrier) met en évidence ses matchs, estompe les autres et les résume en bas de l'écran, phase régulière puis playoffs. Un clic sur une ligne de classement garde l'équipe affichée, y compris au doigt.
- **Images du jeu** : vignettes des cartes et icônes des modes sur les pages de match, la configuration des semaines et le pick/ban ; image de la carte en fond de chaque manche sur la page de match (comme Splatelo). Images de cartes extraites du jeu (© Nintendo), icônes de modes dessinées pour le site.
- **Accessibilité** : contraste AA du texte dans les deux thèmes, focus visible, navigation au clavier, animations coupées si l'utilisateur les refuse.
- **Confirmation** : une fenêtre, après le clic, pour les actions **irréversibles** seulement (publier une semaine de pré-saison, démarrer ou clore une saison, démarrer les playoffs d'une division, démarrer ou clore un tournoi). Elle dit ce qui va se passer, ce qui reste possible et ce qui ne l'est plus ; son bouton nomme l'action.

## 13. v2 — Import SplatNet 3 (modèle Splatelo)

- Liaison **volontaire** du compte Nintendo sur le site ; `session_token` **chiffré au repos** (AES-256-GCM, clé hors base). Déliage = suppression immédiate.
- Token `f` via **nxapi-znca-api** : client à enregistrer auprès de nxapi-auth ; consentement explicite des joueurs (id_token/coral token transmis à un tiers). Le consentement est recueilli avant la liaison ; `nintendo_links.created_at` en est la trace, remise à jour à chaque nouvelle liaison (ADR 0003).
- Interrogation des parties privées **uniquement dans la fenêtre du match** (dès l'heure prévue, ~2 h 30 max), **une fois par minute**, en saison comme en tournoi.
- Association d'une partie : mode + carte prévus + joueurs adverses (pseudo / id npln, avec l'historique des pseudos).
- Résultat importé **validé automatiquement**. Secours : un staff sélectionne les manches dans l'historique.
- Prérequis posés dès la v1 : heure de match précise, mode et carte de chaque manche stockés.
- Risques connus : usage non officiel (CGU Nintendo), dépendance à nxapi, historique limité aux 50 dernières parties privées. Règles de nxapi, pannes et points à régler : `docs/production/import-splatnet.md`.

## 14. Stack et infrastructure

- Workspace **Cargo**, Rust (voir `docs/adr/0001-migration-rust.md`) :
  - `crates/core` : règles métier pures (calendrier, score, classement, pick/ban, playoffs, import)
  - `crates/db` : PostgreSQL via sqlx (requêtes vérifiées à la compilation, cache `.sqlx` hors-ligne), migrations `sqlx migrate`, binaire `migrate`
  - `crates/web` : axum + askama, rendu serveur, fonctionne sans JavaScript
  - `crates/bot` : serenity + poise, binaire `register-commands`, et les tâches planifiées de la saison (#56)
  - `crates/worker` : import SplatNet (v2)
- Hébergement : VPS IONOS 4 vCore / 4 Go RAM / 120 Go NVMe, **docker-compose** + **Caddy** (HTTPS), sauvegarde Postgres quotidienne.
- **Domaine** : `baguette-league.eu`. Le nom de code du dépôt reste un placeholder.
- **Remplacement** : l'application a remplacé l'ancienne plateforme de la ligue (API Symfony, front Vue, bot Discord historique) sur le même VPS, lors de la bascule du 22 décembre 2026 (`docs/production/bascule.md`, #43). Les données de l'ancienne base ont été reprises (#46), sauf les comptes sans identifiant Discord. Les joueurs historiques (un pseudo, aucun compte) sont repris à part, par saison, pour l'affichage seulement (`legacy_roster`, `docs/production/migrations.md`) : ils ne comptent ni dans les effectifs ni dans les statistiques. Un joueur connecté peut revendiquer l'un d'eux (« C'était moi ») ; le staff valide, refuse ou annule sa décision dans « À traiter » (`legacy_claims`). Aucun rapprochement automatique : l'ancienne base n'a qu'un pseudo. Une demande validée affiche ces saisons sur la page du joueur, sans créer d'entrée de roster ni de droit de capitaine. L'ancienne pile est arrêtée mais conservée pendant la période de retour arrière (#29).
- **Reverse proxy** : Caddy, HTTPS automatique (certificats Let's Encrypt émis par Caddy).
- **PostgreSQL 17** (aligné sur `docker-compose.dev.yml`).
- **Images Docker** construites par GitHub Actions et publiées sur le registre de conteneurs GitHub ; le VPS ne construit rien.
- `crates/worker` (import SplatNet 3) **n'est pas déployé** tant que le client nxapi n'est pas enregistré et l'import vérifié sur un vrai match (#193) : service derrière le profil Compose `import`. Il n'exécute pas les tâches planifiées de la saison : elles tournent dans le bot.

## 15. Exploitation

- **Migrations** : jamais au démarrage d'un service ; une étape de déploiement explicite et unique, avant le redémarrage des services ; migrations « expand/contract » pour qu'un retour au code précédent reste possible sans retour de base. Détail : `docs/production/migrations.md`.
- **Sauvegarde** : dump PostgreSQL quotidien, rétention 7 quotidiens + 4 hebdomadaires, restauration testée automatiquement. Détail : `docs/production/sauvegarde.md` (restauration testée par `deploy/backup/test-restore.sh`).
- **Déploiement** : sur push de `main` et déclenchement manuel uniquement ; un workflow qui lit une clé de déploiement n'est jamais déclenchable par une pull request (le dépôt est public).
- **Variables d'environnement** : inventaire des noms dans `docs/production/variables.md` ; aucune valeur dans le dépôt.
- **Supervision** : chaque service expose ou pousse un signal de santé ; la version déployée est lisible publiquement.

## 16. v2 — Pré-saison et placement

Vocabulaire : `GLOSSARY.md`. Décision : `docs/adr/0004-preseason-seeding-elo.md` (remplace l'ADR 0002, rondes suisses). Maquette : `docs/maquettes/seeding-preseason.html`.

### Principe

Le staff estime le niveau des équipes, la pré-saison confirme ou contredit cette estimation, le staff fixe les divisions.

1. **Premier seeding** : l'admin ordonne toutes les équipes et coupe la liste en divisions provisoires.
2. **Matchs** : proposés par l'outil entre équipes de niveau proche, et libres entre équipes volontaires. L'**Elo** évolue avec les résultats.
3. **Second seeding** : l'admin part du classement Elo actuel, le compare au classement prévu, l'ajuste, puis valide les divisions.

- Pré-saison **activée par défaut** à la création d'une saison, désactivable, avant la saison régulière. Quand il y en a une, elle est **obligatoire**. **4 semaines** par défaut, durée modifiable par saison (y compris en cours, sans déborder sur la saison régulière). Une semaine publiée, commencée ou qui porte un match libre ne peut plus être retirée ; retirer une semaine qui a un brouillon demande une confirmation.
- Les divisions provisoires servent de repère : elles ne séparent pas les équipes et n'engagent pas le placement final.

### Seeding

- Un seul écran, une seule liste ordonnée de toutes les équipes. On y déplace les **équipes** et les **limites entre divisions** ; chaque division affiche son effectif. Le nombre de divisions et leurs tailles sont libres, et peuvent différer entre les deux seedings.
- Préremplissage du premier seeding : division puis rang de la saison précédente. Les nouvelles équipes sont listées à part, à placer à la main.
- Le premier seeding est **figé** à la publication de la première semaine de matchs. Une équipe inscrite ensuite y est ajoutée à la place choisie par l'admin et joue dès la semaine suivante. Cette place reste modifiable jusqu'à la publication du **premier match** de l'équipe (match libre compris, brouillon exclu), puis se fige. Les équipes du seeding initial ne bougent plus.
- L'écran s'ouvre sur le seeding de départ, équipes à ajouter en tête (une seule ligne, quel que soit leur nombre), jusqu'à la publication de la **dernière semaine** (celle dont le numéro est la durée configurée), ou jusqu'à sa fin si elle n'est pas publiée ; ensuite, sur la répartition en divisions. La place d'une équipe tardive se corrige dans son détail.
- Écriture réservée au rôle **admin** (inchangé).

### Matchs proposés

- **Un match par équipe et par semaine**. L'outil apparie des équipes proches au classement Elo **actuel** : même division provisoire ou division voisine, jamais au-delà, en visant environ moitié-moitié. Près d'une limite, l'adversaire voisin est privilégié.
- Chaque match porte une **intention**, visible du staff seulement : « confirmer le niveau » (même zone) ou « tester la limite » (zones différentes, écart élargi compris).
- **Pas de revanche** parmi les matchs proposés ; une rencontre libre déjà jouée compte comme une rencontre.
- Si aucun appariement ne respecte ces règles, l'écart de division est élargi, et le staff en est averti.
- Nombre impair : une équipe est au **repos**, choisie sans tenir compte du classement parmi celles qui se sont le moins reposées. Aucune équipe n'a un second repos tant que toutes n'en ont pas eu un, quitte à élargir l'écart de division. Seule exception : si aucun appariement n'est possible autrement, un second repos est anticipé et le staff en est averti. Un repos ne rapporte rien.
- La semaine est d'abord un **brouillon** : généré le lundi 00:00, le staff est prévenu, l'admin échange des adversaires s'il le souhaite, puis **publie**. Rien n'est visible des joueurs avant. La publication exige les cartes de la semaine ; elle ouvre les fils Discord et annonce les matchs.
- Après publication, l'admin peut encore échanger des adversaires tant que les matchs concernés ne sont **pas planifiés**. Ces matchs sont remplacés : leurs créneaux proposés sont perdus, l'annonce est corrigée, les joueurs des deux équipes sont retirés des anciens fils, de nouveaux fils s'ouvrent. Une personne invitée à la main par le staff reste dans l'ancien fil : le bot ne peut pas lister les membres d'un fil.

### Matchs libres

- Un capitaine défie n'importe quelle équipe de la pré-saison ; un capitaine adverse accepte. **Aucune limite** de nombre, de niveau ni de revanche, aucune validation du staff. Après un refus, la même équipe attend **24 h** avant de redéfier la même adversaire (l'inverse reste possible) ; un défi relancé dans les 24 h après une annulation ne renvoie pas de message privé si l'adversaire en a déjà reçu un.
- Même déroulé qu'un match proposé : créneau, fil Discord, score validé par l'adversaire. Il compte autant pour l'Elo et pour le minimum de matchs.
- Échéance : fin de la pré-saison.

### Règles de match

- **Bo7**, **cartes imposées** par l'organisation pour chaque semaine. **Pas de pick/ban** en pré-saison. Un match libre utilise les cartes de la semaine où il est accepté.
- **Ni report ni rattrapage** (§8 ne s'applique pas). Un match non joué à l'échéance passe au statut « non joué » : ni forfait, ni sanction, aucun effet sur l'Elo ; il est signalé au staff.

### Elo

- Point de départ : la place dans le premier seeding.
- **Recalculé sur l'ensemble des matchs** après chaque score validé ou corrigé, sans dépendre de leur ordre : battre une équipe qui perd ensuite partout perd de sa valeur.
- **Le score compte, manche par manche** : un 4-0 pèse plus qu'un 4-3. Une défaite serrée contre une équipe nettement plus forte peut faire monter.
- À **deux divisions provisoires d'écart ou plus**, un match où la favorite fait au moins aussi bien que prévu ne change pas l'Elo ; il reste compté comme match joué. Une victoire moins nette que prévu fait baisser la favorite.
- L'Elo ne quitte pas la pré-saison : il ne sert ni au classement de la saison régulière, ni d'une saison à l'autre.

### Second seeding

- La **répartition en divisions** s'ouvre à la publication de la dernière semaine, ou à la fin de cette semaine si elle n'a jamais été publiée, même s'il reste des matchs à jouer (leur nombre est affiché). Avant, le classement et les comparaisons sont en lecture seule et le serveur refuse l'écriture. Allonger la durée ensuite la referme, sans effacer ce qui est enregistré. Une équipe hors seeding peut alors être placée directement dans une division. Elle peut aussi encore être ajoutée au premier seeding : ses matchs libres ne comptent dans l'Elo qu'à cette condition. Sans pré-saison, le placement est toujours ouvert.
- La répartition enregistrée reste modifiable jusqu'à la génération des calendriers ; elle ne démarre pas la saison.
- L'écran part du **classement actuel** (Elo), avec un bouton pour repartir du **classement prévu**.
- Pour chaque équipe : place et division prévues, place actuelle, écart. En la sélectionnant : tous ses matchs, avec les **résultats inattendus** d'abord (victoire contre une équipe prévue au-dessus, défaite contre une équipe prévue en dessous), leur score, la semaine et l'origine (proposé ou libre).
- **Jamais de placement sans validation.** La validation crée les divisions manquantes et y inscrit les équipes. Seule limite dure : le roster minimum.

### Roster et éligibilité

- Mouvements **libres et sans quota** pendant la pré-saison (§5), avec un minimum de **4 joueurs**. Une équipe à moins de 4 joueurs n'entre pas en pré-saison.
- Accès à la saison régulière : un minimum de matchs joués, réglable (⌈semaines / 2⌉ par défaut). Les repos et les matchs non joués ne comptent pas.
- **Forçage d'éligibilité** par l'admin, équipe par équipe : contourne le minimum de matchs, pas le minimum de 4 joueurs. Le motif d'inéligibilité est affiché tel quel dans l'écran de seeding.
- **Minimum hors d'atteinte** : quand les matchs qui restent à jouer (proposés, ou libres déjà acceptés) ne suffisent plus (repos, match non joué), le staff et les capitaines sont prévenus, une seule fois par équipe. L'équipe peut jouer un match libre ; sinon le staff décide par le forçage. Calculé seulement sur les semaines publiées, et le message aux capitaines ne dit rien du seeding ni de l'Elo.
- **Joueur lié à SplatNet**, si l'organisation l'exige (§13) : vérifié à l'inscription, il sert dès la pré-saison. Le déliage du dernier joueur lié alerte aussi pendant les inscriptions.

### Visibilité

- **Public** : matchs publiés, équipe au repos d'une semaine publiée, résultats, statistiques (filtre « pré-saison »).
- **Staff et admin seulement** : seeding, divisions provisoires, Elo, brouillons, intentions. **Aucun classement de pré-saison n'est public**, pour éviter qu'on cherche à le biaiser. L'ordre des deux équipes d'un match proposé (A et B) ne dépend donc pas de leur classement, le choix de l'équipe au repos non plus.

### Données

- **Conteneur de pré-saison** : une ligne de `divisions` avec `kind = 'preseason'` et `rank = 0` (au plus une par saison), qui porte les semaines et les matchs.
- `seasons.first_monday` reste le premier lundi de la **saison régulière** ; la pré-saison a sa colonne `preseason_first_monday`, antérieure.
- Migrations en ajout seulement.

### Hors scope

Placement automatique sans validation, montée/descente entre saisons, Elo en saison régulière.

