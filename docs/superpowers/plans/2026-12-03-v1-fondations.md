# v1 — Plan 1 : Fondations (monorepo, règles métier, schéma DB) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Poser le monorepo, toutes les règles métier de la ligue en fonctions pures testées, et le schéma PostgreSQL multi-organisation, sur lesquels le site et le bot s'appuieront.

**Architecture:** `packages/core` = règles métier pures (aucune I/O, aucune dépendance DB), testées unitairement. `packages/db` = schéma Drizzle + migrations + services qui persistent les résultats de `core`. Les apps (`web`, `bot`) viendront dans les plans 2 et 3 et ne contiendront que de l'orchestration.

**Tech Stack:** Node 24 LTS, pnpm 10 workspaces, TypeScript 5 (strict), Vitest, Drizzle ORM + drizzle-kit, PostgreSQL 17 (dev via docker compose), PGlite (`@electric-sql/pglite`) pour les tests DB, `date-fns` + `@date-fns/tz`.

**Spec:** `SPEC.md` (racine du repo)

## Feuille de route v1

| Plan | Contenu | Dépend de |
|---|---|---|
| **1 — Fondations** (ce document) | Monorepo, `core`, `db` | — |
| 2 — Web | Discord OAuth, pages publiques, équipes/invitations/roster, mouvements, back-office staff (config saison/semaines, placement, file « à traiter », litiges) | 1 |
| 3 — Bot | Catégories/salons/fils, planification, pick/ban, saisie scores, reports, rappels/jobs planifiés, commandes slash, notifications staff | 1 (2 pour les liens) |
| 4 — Déploiement | Dockerfiles, docker-compose prod, Caddy, sauvegardes Postgres, VPS IONOS | 2, 3 |

Charte graphique : reportée (hors plans v1 actuels).

## Global Constraints

- Tout identifiant de table métier porte `organization_id` (multi-organisation), sauf `users` et `in_game_names` (identité Discord globale).
- Organisation = 1 serveur Discord (`discord_guild_id` unique).
- Fuseau par organisation, défaut `Europe/Paris`. Semaine = lundi 00:00 → dimanche 23:59:59 locale.
- Roster max **8**. Un joueur = **une seule équipe par saison**.
- Quotas par équipe et par saison, à partir de la semaine 1 : **2 ajouts**, **2 transferts entrants** (quota de l'équipe d'arrivée).
- Transfert de la division n vers m autorisé ssi **m ≤ n + 1** (rang 1 = plus haute).
- Reports : **2 par équipe et par saison**, **1 en attente max**. Semaines de rattrapage : défaut **1**, max **2**.
- Match **Bo7** (premier à 4). Points : victoire **3**, défaite **0**. Forfait = **4-0**. Pas de double forfait.
- Départage : points → différence de manches → confrontation directe → décision staff.
- Pick/ban : manche 0 non comptée ; gagnant précédent bannit (défaut **1**), perdant choisit ; carte déjà jouée exclue ; délai défaut **120 s** par organisation ; timeout = pas de ban / pick aléatoire.
- Validation automatique du score après **24 h**.
- Textes utilisateur en français. Code et identifiants en anglais.
- Sécurité (CLAUDE.md utilisateur) : jamais `rm`, utiliser `trash-put`.

## Review Focus

1. **Nombre impair d'équipes / division à 2 équipes** : chaque équipe a exactement une exemption, aucune paire jouée deux fois → test dans Task 2.
2. **Joueur parti d'une équipe qui en rejoint une autre dans la même saison** : traité comme un transfert (quota de l'arrivée, règle de division), jamais comme un ajout ; transfert vers sa propre équipe refusé → tests dans Task 6.
3. **Liste de cartes épuisée en pick/ban** (toutes jouées/bannies) : un ban qui viderait la liste est refusé ; si plus aucune carte non jouée, les cartes jouées redeviennent disponibles → tests dans Task 4.
4. **Changement d'heure (fin mars / fin octobre)** : les bornes de semaine restent lundi 00:00 locale des deux côtés → test dans Task 8.
5. **Score incohérent** (5 victoires, manche après le 4e point, numéros non consécutifs) : rejeté avec un code d'erreur → tests dans Task 3.

---

### Task 1: Monorepo + données statiques Splatoon 3

**Files:**
- Create: `package.json`, `pnpm-workspace.yaml`, `tsconfig.base.json`, `.gitignore`, `.nvmrc` (`24`), `docker-compose.dev.yml` (service `postgres:17`, port 5432, volume nommé)
- Create: `packages/core/package.json` (`@splat-league/core`), `packages/core/tsconfig.json`, `packages/core/vitest.config.ts`
- Create: `packages/core/src/splatoon.ts`, `packages/core/src/result.ts`, `packages/core/src/index.ts`
- Test: `packages/core/src/splatoon.test.ts`

**Interfaces:**
- Produces:
  - `type ModeId = "TW" | "SZ" | "TC" | "RM" | "CB"` (Guerre de territoire, Défense de zone, Mission bazookarpe, Expédition risquée, Pluie de palourdes)
  - `const MODES: readonly { id: ModeId; name: string }[]` (noms français)
  - `type StageId = string` (slug anglais, ex. `"scorch-gorge"`)
  - `const STAGES: readonly { id: StageId; name: string }[]` (noms français)
  - `function isStageId(x: string): x is StageId`
  - Type commun `type Result<T, E extends string> = { ok: true; value: T } | { ok: false; error: E }` dans `packages/core/src/result.ts`

- [ ] **Step 1:** `git init`, créer les fichiers racine. Scripts racine : `"test": "pnpm -r test"`, `"typecheck": "pnpm -r typecheck"`. `tsconfig.base.json` : `strict`, `noUncheckedIndexedAccess`, `module`/`moduleResolution` `NodeNext`, `target` `ES2023`.
- [ ] **Step 2: Test qui échoue**

```ts
test("modes: 5 modes, ids uniques", () => {
  expect(MODES.map(m => m.id)).toEqual(["TW", "SZ", "TC", "RM", "CB"]);
});
test("stages: ids uniques, slugs kebab-case, noms non vides", () => {
  const ids = STAGES.map(s => s.id);
  expect(new Set(ids).size).toBe(ids.length);
  for (const s of STAGES) { expect(s.id).toMatch(/^[a-z0-9]+(-[a-z0-9]+)*$/); expect(s.name.length).toBeGreaterThan(0); }
});
test("isStageId", () => { expect(isStageId("scorch-gorge")).toBe(true); expect(isStageId("nope")).toBe(false); });
```

- [ ] **Step 3:** `pnpm --filter @splat-league/core test` → FAIL (module introuvable).
- [ ] **Step 4:** Remplir `STAGES` avec **toutes** les cartes multijoueur de Splatoon 3 à la dernière mise à jour, en vérifiant contre https://splatoonwiki.org/wiki/List_of_stages_in_Splatoon_3 (noms FR : page FR d'Inkipedia ou jeu). Ne pas inclure les cartes Salmon Run.
- [ ] **Step 5:** Tests → PASS. `pnpm typecheck` → 0 erreur.
- [ ] **Step 6:** Commit `chore: monorepo + données statiques Splatoon 3`.

---

### Task 2: Calendrier round-robin

**Files:**
- Create: `packages/core/src/schedule/round-robin.ts`
- Test: `packages/core/src/schedule/round-robin.test.ts`

**Interfaces:**
- Produces: `type Pairing = { home: string; away: string }`; `type Round = { pairings: Pairing[]; bye: string | null }`; `function generateRoundRobin(teamIds: readonly string[]): Round[]`

- [ ] **Step 1: Tests qui échouent**

```ts
test("4 équipes → 3 rondes, 2 matchs/ronde, chaque paire une fois", ...);   // vérifie set des paires triées = C(4,2)
test("5 équipes → 5 rondes, chaque équipe exemptée exactement une fois", ...);
test("2 équipes → 1 ronde, 1 match", ...);
test("aucune équipe deux fois dans une même ronde", ...);  // pour n = 2..12
test("< 2 équipes ou doublons → throw", () => { expect(() => generateRoundRobin(["a"])).toThrow(); expect(() => generateRoundRobin(["a","a"])).toThrow(); });
```

- [ ] **Step 2:** Run → FAIL.
- [ ] **Step 3:** Méthode du cercle : si n impair, ajouter un fantôme `null` (son adversaire = `bye`) ; fixer l'élément 0, tourner les autres ; alterner `home`/`away` par ronde pour l'équilibre.
- [ ] **Step 4:** Run → PASS.
- [ ] **Step 5:** Commit `feat(core): génération round-robin`.

---

### Task 3: Score d'un match (Bo7)

**Files:**
- Create: `packages/core/src/match/score.ts`
- Test: `packages/core/src/match/score.test.ts`

**Interfaces:**
- Consumes: `ModeId`, `StageId`, `Result` (Task 1)
- Produces:
  - `type Side = "A" | "B"`
  - `type Game = { number: number; mode: ModeId; stage: StageId; winner: Side }` (`number` 0 = manche de pick/ban, 1..7 = manches comptées)
  - `const WINS_NEEDED = 4`
  - `type ScoreError = "EMPTY" | "NON_CONSECUTIVE" | "GAME_AFTER_DECIDED" | "UNDECIDED"`
  - `function computeScore(games: readonly Game[]): Result<{ a: number; b: number; winner: Side }, ScoreError>` — ignore la manche 0
  - `function forfeitScore(loser: Side): { a: number; b: number; winner: Side }` → 4-0 pour l'autre

Cette tâche est indépendante de Task 4 (pick/ban) ; Task 4 consomme `Game`.

- [ ] **Step 1: Tests qui échouent**

```ts
test("4-2 → winner A", ...);                              // 6 manches 1..6
test("manche 0 ignorée", ...);                            // games 0..4, manche 0 gagnée par B, 1-4 par A → 4-0
test("5e victoire / manche après 4 → GAME_AFTER_DECIDED", ...);
test("numéros 1,2,4 → NON_CONSECUTIVE", ...);
test("3-2 → UNDECIDED", ...);
test("[] → EMPTY", ...);
test("forfeitScore('B') → {a:4,b:0,winner:'A'}", ...);
```

- [ ] **Step 2:** Run → FAIL. **Step 3:** Implémenter. **Step 4:** Run → PASS.
- [ ] **Step 5:** Commit `feat(core): score Bo7 et forfait`.

---

### Task 4: Pick/ban (machine à états)

**Files:**
- Create: `packages/core/src/match/pickban.ts`
- Test: `packages/core/src/match/pickban.test.ts`

**Interfaces:**
- Consumes: `Game`, `Side`, `WINS_NEEDED` (Task 3), `ModeId`, `StageId`
- Produces:

```ts
type PickBanConfig = {
  game0Stage: StageId;                         // manche 0, toujours mode de config.game0Mode
  game0Mode: ModeId;                           // "TW" en pratique, non codé en dur
  modes: readonly ModeId[];                    // longueur 7, mode des manches 1..7
  pools: Readonly<Record<ModeId, readonly StageId[]>>; // liste par mode (option « toutes les cartes » résolue en amont)
  bansPerTurn: number;                         // défaut 1
};
type PickBanPhase =
  | { kind: "awaiting_result"; game: number; stage: StageId }   // manche en cours
  | { kind: "ban"; game: number; by: Side; remaining: number }
  | { kind: "pick"; game: number; by: Side }
  | { kind: "done"; winner: Side };
type PickBanState = { config: PickBanConfig; games: Game[]; bans: StageId[]; phase: PickBanPhase };
type PickBanAction =
  | { type: "result"; winner: Side }
  | { type: "ban"; by: Side; stage: StageId }
  | { type: "pick"; by: Side; stage: StageId }
  | { type: "timeout" };
type PickBanError = "WRONG_PHASE" | "WRONG_SIDE" | "STAGE_UNAVAILABLE" | "BAN_WOULD_EMPTY_POOL";
function startPickBan(config: PickBanConfig): PickBanState;   // phase awaiting_result game 0
function availableStages(state: PickBanState): StageId[];      // pool du mode de la prochaine manche − jouées − bans courants ; si vide → pool − bans courants
function applyPickBan(state: PickBanState, action: PickBanAction, rng?: () => number): Result<PickBanState, PickBanError>;
```

Règles : après `result` de la manche k, si un camp atteint `WINS_NEEDED` (manches ≥ 1 seulement) → `done` ; sinon phase `ban` par le gagnant de k (sauter si `bansPerTurn = 0`), puis `pick` par le perdant de k, puis `awaiting_result` manche k+1. Les bans sont remis à zéro à chaque manche. `timeout` en `ban` → passe au `pick` sans bannir ; en `pick` → carte aléatoire de `availableStages` via `rng` (défaut `Math.random`). Le délai lui-même (120 s) est géré par le bot (Plan 3).

- [ ] **Step 1: Tests qui échouent**

```ts
test("manche 0 ne compte pas : B gagne manche 0, A gagne 1..4 → done winner A", ...);
test("après manche 0 gagnée par A : phase ban by A, puis pick by B", ...);
test("ban/pick par le mauvais camp → WRONG_SIDE", ...);
test("carte déjà jouée ou bannie non disponible → STAGE_UNAVAILABLE", ...);
test("ban qui viderait la liste → BAN_WOULD_EMPTY_POOL", ...);      // pool de 2, 1 jouée
test("toutes les cartes du mode jouées → les jouées redeviennent disponibles", ...);
test("timeout en ban → phase pick, aucun ban", ...);
test("timeout en pick → carte = availableStages[floor(rng()*n)]", () => { /* rng = () => 0 → première carte */ });
test("bansPerTurn = 2 → deux bans successifs du même camp", ...);
test("action après done → WRONG_PHASE", ...);
```

- [ ] **Step 2:** Run → FAIL. **Step 3:** Implémenter (fonctions pures, état immuable). **Step 4:** Run → PASS.
- [ ] **Step 5:** Commit `feat(core): machine à états pick/ban`.

---

### Task 5: Classement

**Files:**
- Create: `packages/core/src/standings.ts`
- Test: `packages/core/src/standings.test.ts`

**Interfaces:**
- Consumes: `Side` (Task 3)
- Produces:

```ts
type PlayedMatch = { kind: "regular" | "tiebreak"; teamA: string; teamB: string; scoreA: number; scoreB: number };  // forfait déjà converti en 4-0
type StandingRow = { teamId: string; played: number; wins: number; losses: number; points: number;
  gamesWon: number; gamesLost: number; gameDiff: number; rank: number; tiedNeedsStaff: boolean };
const POINTS_WIN = 3, POINTS_LOSS = 0;
function computeStandings(teamIds: readonly string[], matches: readonly PlayedMatch[]): StandingRow[];
```

Les matchs `tiebreak` sont exclus de `played/wins/losses/points/games*`. Départage : points ↓, `gameDiff` ↓, puis confrontation directe **restreinte au groupe à égalité** (points obtenus dans les matchs `regular` entre équipes du groupe), puis victoires dans les matchs `tiebreak` entre équipes du groupe ; si toujours égal → même `rank` et `tiedNeedsStaff = true`. En cours de saison, l'égalité est normale (affichée, rang partagé, aucune alerte). L'alerte staff n'est levée qu'**à la clôture de la saison** (Plans 2/3) : seul cas restant possible = égalité circulaire à 3+ équipes avec mêmes différences de manches.

- [ ] **Step 1: Tests qui échouent**

```ts
test("3 points victoire, 0 défaite, équipe sans match présente avec 0", ...);
test("égalité points → différence de manches", ...);
test("égalité points + diff → confrontation directe (2 équipes)", ...);
test("3 équipes à égalité en cercle (A>B, B>C, C>A, mêmes diffs) → même rank, tiedNeedsStaff", ...);
test("forfait 4-0 compté comme 4 manches gagnées", ...);
test("égalité circulaire à 3 + matchs tiebreak A>B, A>C, B>C → ordre A, B, C, tiedNeedsStaff=false", ...);
test("match tiebreak n'ajoute ni points ni manches", ...);
```

- [ ] **Step 2:** FAIL. **Step 3:** Implémenter. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(core): classement et départage`.

---

### Task 6: Règles de mouvements de joueurs

**Files:**
- Create: `packages/core/src/roster.ts`
- Test: `packages/core/src/roster.test.ts`

**Interfaces:**
- Consumes: `Result`
- Produces:

```ts
const ROSTER_MAX = 8, ADD_QUOTA = 2, TRANSFER_QUOTA = 2;
type SeasonTeamCtx = { seasonTeamId: string; divisionRank: number; rosterSize: number; addsUsed: number; transfersInUsed: number };
type PlayerSeasonCtx =
  | { kind: "none" }                                                          // jamais inscrit cette saison
  | { kind: "active"; seasonTeamId: string; divisionRank: number }
  | { kind: "left"; lastSeasonTeamId: string; divisionRank: number };        // a quitté une équipe cette saison
type MoveKind = "add" | "transfer";
type MoveError = "ROSTER_FULL" | "ADD_QUOTA" | "TRANSFER_QUOTA" | "DIVISION_RULE" | "ALREADY_IN_TEAM" | "SAME_TEAM";
function classifyJoin(player: PlayerSeasonCtx, target: SeasonTeamCtx, seasonStarted: boolean):
  Result<{ kind: MoveKind; consumesQuota: boolean }, MoveError>;
function canTransferDivision(fromRank: number, toRank: number): boolean;     // toRank <= fromRank + 1
```

`classifyJoin` : `active` dans la même équipe → `SAME_TEAM` ; `active` ailleurs → transfert (le joueur quitte A à la validation) ; `left` → transfert depuis `lastSeasonTeamId` ; `none` → ajout. Avant le début de saison (`seasonStarted = false`) : `consumesQuota = false` et aucune règle de quota/division, mais roster max et « une équipe » s'appliquent.

- [ ] **Step 1: Tests qui échouent**

```ts
test("canTransferDivision: D1→D2 ok, D1→D3 non, D7→D1 ok, D3→D3 ok", ...);
test("roster à 8 → ROSTER_FULL (avant et après début)", ...);
test("ajout en saison: 3e ajout → ADD_QUOTA", ...);
test("transfert en saison: 3e transfert entrant → TRANSFER_QUOTA", ...);
test("joueur 'left' d'une D1 rejoint une D3 → DIVISION_RULE (pas un ajout)", ...);
test("joueur 'left' rejoint une D2 → transfer, consumesQuota", ...);
test("même équipe → SAME_TEAM", ...);
test("avant saison: transfert D1→D5 autorisé, consumesQuota=false", ...);
```

- [ ] **Step 2:** FAIL. **Step 3:** Implémenter. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(core): règles de mouvements de joueurs`.

---

### Task 7: Règles de reports et deadlines

**Files:**
- Create: `packages/core/src/postpone.ts`
- Test: `packages/core/src/postpone.test.ts`

**Interfaces:**
- Consumes: `Side`, `Result`
- Produces:

```ts
const POSTPONE_QUOTA = 2, POSTPONE_MAX_PENDING = 1;
type TeamPostponeCtx = { used: number; pending: number };   // used inclut les pending
function canRequestPostpone(team: TeamPostponeCtx): boolean;   // used < 2 && pending < 1
type DeadlineOutcome =
  | { kind: "auto_postpone" }                 // compté pour les deux équipes
  | { kind: "forfeit"; loser: Side }
  | { kind: "staff_decision"; reason: "BOTH_OVER_QUOTA" | "SCHEDULED_NOT_PLAYED" | "CATCHUP_NOT_PLAYED" };
function resolveDeadline(input: { scheduled: boolean; inCatchup: boolean; a: TeamPostponeCtx; b: TeamPostponeCtx }): DeadlineOutcome;
```

Ordre : `inCatchup` → `CATCHUP_NOT_PLAYED` ; `scheduled` → `SCHEDULED_NOT_PLAYED` ; sinon équipes hors quota (`!canRequestPostpone`) : aucune → `auto_postpone`, une → `forfeit` de celle-ci, deux → `BOTH_OVER_QUOTA`.

- [ ] **Step 1: Tests qui échouent** — un test par branche ci-dessus + `canRequestPostpone({used:1,pending:1}) === false`, `({used:2,pending:0}) === false`, `({used:1,pending:0}) === true`.
- [ ] **Step 2:** FAIL. **Step 3:** Implémenter. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(core): règles de reports et deadlines`.

---

### Task 8: Semaines et fuseaux

**Files:**
- Create: `packages/core/src/time.ts`
- Test: `packages/core/src/time.test.ts`
- Modify: `packages/core/package.json` (deps `date-fns`, `@date-fns/tz`)

**Interfaces:**
- Produces:

```ts
const DEFAULT_TIMEZONE = "Europe/Paris";
const SCORE_AUTO_VALIDATION_MS = 24 * 3600 * 1000;
type WeekBounds = { index: number; startsAt: Date; endsAt: Date; isCatchup: boolean };   // endsAt = dimanche 23:59:59.999 locale
function buildSeasonWeeks(firstMonday: string /* YYYY-MM-DD */, regularWeeks: number, catchupWeeks: 1 | 2, tz: string): WeekBounds[];
function weekContaining(weeks: readonly WeekBounds[], at: Date): WeekBounds | null;
```

- [ ] **Step 1: Tests qui échouent**

```ts
test("semaine 1 commence lundi 00:00 Paris (UTC 23:00 dimanche en hiver)", ...);
test("semaine traversant le passage à l'heure d'été (2027-03-28) : fin dimanche 23:59:59.999 Paris, suivante lundi 00:00 Paris", ...);
test("rattrapage: regularWeeks=5, catchup=2 → 7 semaines, 2 dernières isCatchup", ...);
test("firstMonday pas un lundi → throw", ...);
test("weekContaining: instant hors saison → null", ...);
```

- [ ] **Step 2:** FAIL. **Step 3:** Implémenter avec `TZDate` de `@date-fns/tz` + `addWeeks`/`endOfWeek({ weekStartsOn: 1 })`. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(core): semaines et fuseaux`.

---

### Task 9: Schéma PostgreSQL (Drizzle)

**Files:**
- Create: `packages/db/package.json` (`@splat-league/db`, deps `drizzle-orm`, `pg`; dev `drizzle-kit`, `@electric-sql/pglite`), `packages/db/drizzle.config.ts`, `packages/db/src/schema.ts`, `packages/db/src/client.ts`, `packages/db/src/test-db.ts`, `packages/db/migrations/` (généré)
- Test: `packages/db/src/schema.test.ts`

**Interfaces:**
- Produces: `createDb(url: string)` (node-postgres) ; `createTestDb(): Promise<Db>` (PGlite en mémoire + migrations appliquées) ; type `Db` ; toutes les tables exportées depuis `schema.ts`.

Tables (ids `uuid` `defaultRandom()`, `created_at timestamptz default now()` partout) :

| Table | Colonnes clés | Contraintes |
|---|---|---|
| `organizations` | `discord_guild_id`, `name`, `timezone` (défaut `Europe/Paris`), `pickban_timeout_sec` (défaut 120), `admin_role_id`, `staff_role_id`, `staff_channel_id` | `discord_guild_id` unique |
| `users` | `discord_id`, `discord_username` | `discord_id` unique |
| `in_game_names` | `user_id`, `name` (`nom#1234`), `valid_from` | historique, le plus récent = courant |
| `leagues` | `organization_id`, `name` | |
| `seasons` | `organization_id`, `league_id`, `name`, `status` enum `draft/registration/running/finished`, `first_monday` date, `catchup_weeks` (1..2, check) | |
| `divisions` | `organization_id`, `season_id`, `rank` int ≥1, `name`, `discord_category_id`, `results_channel_id`, `weekly_channel_id`, `chat_channel_id` | unique (`season_id`,`rank`) |
| `division_staff` | `division_id`, `user_id` | PK composite |
| `teams` | `organization_id`, `name` | unique (`organization_id`,`name`) |
| `season_teams` | `organization_id`, `season_id`, `team_id`, `division_id` nullable | unique (`season_id`,`team_id`) |
| `roster_entries` | `organization_id`, `season_id`, `season_team_id`, `user_id`, `is_captain`, `joined_at`, `left_at` nullable | **index unique partiel (`season_id`,`user_id`) WHERE `left_at` IS NULL** |
| `roster_moves` | `organization_id`, `season_id`, `kind` enum `add/transfer/leave`, `user_id`, `from_season_team_id`, `to_season_team_id`, `consumes_quota`, `status` enum `pending_player/pending_staff/approved/rejected`, `decided_by`, `decided_at` | |
| `team_invites` | `organization_id`, `season_team_id`, `token` unique, `expires_at` | |
| `weeks` | `organization_id`, `division_id`, `index`, `starts_at`, `ends_at`, `kind` enum `regular/catchup/tiebreak`, `map_mode` enum `imposed/pickban`, `game0_mode`, `game0_stage`, `bans_per_turn` (défaut 1) | unique (`division_id`,`index`) |
| `week_games` | `week_id`, `number` 1..7, `mode`, `stage` nullable (rempli si `imposed`) | PK (`week_id`,`number`) |
| `week_pools` | `week_id`, `mode`, `all_stages` bool, `stages` text[] | PK (`week_id`,`mode`) |
| `matches` | `organization_id`, `division_id`, `week_id`, `original_week_id`, `team_a_id`, `team_b_id` (→ `season_teams`), `kind` enum `regular/tiebreak` (défaut `regular`), `status` enum `unscheduled/scheduled/in_progress/awaiting_validation/validated/disputed/staff_decision/forfeit`, `scheduled_at`, `discord_thread_id`, `reported_by`, `validation_deadline`, `forfeit_loser` (`A`/`B`) | check `team_a_id <> team_b_id` |
| `slot_proposals` | `match_id`, `proposed_by` (user), `starts_at`, `status` enum `open/accepted/withdrawn` | |
| `postponements` | `organization_id`, `match_id`, `season_team_id`, `automatic` bool, `status` enum `pending_team/pending_staff/approved/rejected` | une ligne par équipe concernée (report auto = 2 lignes) |
| `games` | `match_id`, `number` 0..7, `mode`, `stage`, `winner` (`A`/`B`) | PK (`match_id`,`number`) |
| `pickban_actions` | `match_id`, `game_number`, `kind` enum `ban/pick`, `side`, `stage`, `timed_out` bool, `at` | |
| `disputes` | `organization_id`, `match_id`, `opened_by`, `reason`, `status` enum `open/resolved`, `resolved_by`, `resolution` | |

- [ ] **Step 1: Tests qui échouent**

```ts
test("migrations appliquées et chaîne org→league→season→division→season_team insérable", async () => { const db = await createTestDb(); /* inserts + select */ });
test("un joueur actif dans deux équipes de la même saison → violation d'unicité", ...);
test("après left_at renseigné, le joueur peut rejoindre une autre équipe de la saison", ...);
test("match avec team_a = team_b → violation de check", ...);
```

- [ ] **Step 2:** `pnpm --filter @splat-league/db test` → FAIL.
- [ ] **Step 3:** Écrire `schema.ts`, `pnpm --filter @splat-league/db drizzle-kit generate`, `client.ts`, `test-db.ts` (`drizzle-orm/pglite` + `migrate`).
- [ ] **Step 4:** Run → PASS. `docker compose -f docker-compose.dev.yml up -d` puis `drizzle-kit migrate` sur Postgres réel → OK.
- [ ] **Step 5:** Commit `feat(db): schéma multi-organisation`.

---

### Task 10: Service de génération de saison

**Files:**
- Create: `packages/db/src/services/season.ts`
- Test: `packages/db/src/services/season.test.ts`

**Interfaces:**
- Consumes: `generateRoundRobin` (Task 2), `buildSeasonWeeks` (Task 8), `createTestDb`, tables (Task 9)
- Produces: `function generateDivisionSchedule(db: Db, divisionId: string): Promise<{ weeks: number; matches: number }>` — lit les `season_teams` de la division, le `first_monday`/`catchup_weeks` de la saison et le `timezone` de l'organisation ; crée `weeks` (rondes + rattrapage, `map_mode` `imposed` par défaut, config des manches vide) et `matches` (`unscheduled`, `original_week_id = week_id`) dans une transaction. Refuse (throw `ScheduleExistsError`) si la division a déjà des semaines, ou si la saison n'est pas `registration`/`draft`.

- [ ] **Step 1: Tests qui échouent**

```ts
test("division de 5 équipes, catchup 1 → 6 semaines, 10 matchs, toutes semaines ont le bon organization_id", ...);
test("second appel → ScheduleExistsError, aucune ligne en plus", ...);
test("saison running → refus", ...);
```

- [ ] **Step 2:** FAIL. **Step 3:** Implémenter. **Step 4:** PASS. `pnpm test && pnpm typecheck` à la racine → tout vert.
- [ ] **Step 5:** Commit `feat(db): génération du calendrier d'une division`.
