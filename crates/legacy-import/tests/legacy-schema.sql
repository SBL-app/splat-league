-- Sous-ensemble de l'ancien schéma (entités Doctrine de la branche `main` du dépôt `api`) : uniquement les tables
-- et colonnes lues par `etl`, avec un jeu SYNTHÉTIQUE (aucune donnée réelle). Tables facultatives absentes :
-- match_report, match_result, game_result, push_subscription.

CREATE TABLE season (id serial PRIMARY KEY, name varchar(255) NOT NULL, start_date date);
CREATE TABLE division (id serial PRIMARY KEY, name varchar(255) NOT NULL, season_id int REFERENCES season (id));
CREATE TABLE team (id serial PRIMARY KEY, name varchar(255) NOT NULL, captain_user_id int, captain_id int);
CREATE TABLE game_status (id serial PRIMARY KEY, name varchar(255) NOT NULL);
CREATE TABLE game (
    id serial PRIMARY KEY, week int, team1_id int NOT NULL, team2_id int NOT NULL, score1 int, score2 int, winner int,
    status_id int, division_id int, is_forfeit boolean NOT NULL DEFAULT false, forfeit_team int, date timestamp
);
CREATE TABLE users (id serial PRIMARY KEY, discord_id varchar(255) UNIQUE, discord_username varchar(255), username varchar(255) UNIQUE);
CREATE TABLE team_stat (
    id serial PRIMARY KEY, team_id int, division_id int, wins int, losses int, ties int, points int, win_rounds int, loose_rounds int
);
CREATE TABLE registration (id serial PRIMARY KEY, season_id int NOT NULL, team_id int NOT NULL, status varchar(20), created_at timestamp);
CREATE TABLE team_member (id serial PRIMARY KEY, team_id int NOT NULL, user_id int NOT NULL, role varchar(20) NOT NULL, joined_at timestamp NOT NULL);
CREATE TABLE match_proposal (
    id serial PRIMARY KEY, game_id int NOT NULL, proposer_id int NOT NULL, receiver_id int NOT NULL, proposed_date timestamp NOT NULL,
    status varchar(20) NOT NULL, counter_to_id int, created_at timestamp NOT NULL
);
CREATE TABLE transfer (id serial PRIMARY KEY, player_id int);
CREATE TABLE player (id serial PRIMARY KEY, name varchar(255), team_id int);

INSERT INTO season (id, name, start_date) VALUES (1, 'Saison A', '2024-01-01'), (2, 'Saison B', '2024-06-04'), (3, 'Saison C', NULL);
INSERT INTO division (id, name, season_id) VALUES
    (1, 'Division 1', 1), (2, 'Division 2', 1), (3, 'Division 1', 2), (4, 'Division 1 bis', 2), (5, 'Elite', 2);
INSERT INTO team (id, name, captain_user_id) VALUES
    (1, 'Alpha Squids', NULL), (2, 'alpha squids', NULL), (3, 'Beta Crew', NULL), (4, 'Gamma Ink', NULL), (5, 'Gamma Ink Team', NULL),
    (6, 'Delta', NULL), (7, 'Epsilon', NULL), (8, 'Zeta Zone', NULL), (9, 'ZETA ZONE', NULL), (10, 'Omega', NULL);
INSERT INTO game_status (id, name) VALUES (1, 'Terminé'), (2, 'à jouer'), (3, 'Bizarre'), (4, ' Joué ');

-- id, week, team1, team2, score1, score2, winner, status, division, is_forfeit, forfeit_team
INSERT INTO game VALUES
    (1, 1, 1, 3, 4, 2, 2, 1, 1, false, NULL),     -- conforme (winner incohérent : compté, pas un constat)
    (2, 2, 1, 4, 3, 4, 2, 1, 1, false, NULL),     -- conforme (3-4)
    (3, 3, 3, 4, 4, 4, NULL, 1, 1, false, NULL),  -- draw
    (4, 1, 5, 4, 4, 0, 1, 2, 1, true, 2),         -- forfait conforme, prioritaire sur « à jouer »
    (5, 4, 3, 5, 3, 2, 1, 1, 1, false, NULL),     -- not_bo7
    (6, 1, 6, 3, NULL, NULL, NULL, 3, 2, false, NULL), -- unknown_status ; équipe 3 dans deux divisions de la saison A
    (7, 0, 2, 6, 4, 1, 1, 4, 3, false, NULL),     -- week_missing
    (8, 1, 2, 6, 4, 1, 1, 1, NULL, false, NULL),  -- division_missing
    (9, 2, 8, 6, 4, 0, 1, 1, 3, true, NULL),      -- forfeit_side_unknown
    (10, 3, 9, 10, 4, 1, 1, 1, 3, false, NULL),   -- conforme ; 8 et 9 : variantes de casse la même saison
    (11, 4, 10, 10, 4, 0, 1, 1, 3, false, NULL),  -- same_team
    (12, 5, 6, 10, 4, 0, 1, 1, 3, true, 1),       -- forfeit_not_4_0 (forfaitaire = équipe 1 : l'équipe 2 devrait gagner)
    (13, 1, 3, 6, 0, 0, NULL, 2, 3, false, NULL), -- not_concluded + draw
    (14, 6, 3, 10, NULL, NULL, NULL, 1, 3, false, NULL), -- score_missing
    (15, 1, 3, 10, 4, 3, 1, 1, 4, false, NULL);   -- équipe 3 dans deux divisions de la saison B
INSERT INTO users (id, discord_id, discord_username) VALUES (1, '987654321000000111', 'PseudoSecretUn'), (2, '987654321000000222', 'PseudoSecretDeux'), (3, NULL, 'sans_discord');
INSERT INTO users SELECT n, 'd' || n, 'joueur_' || n FROM generate_series(10, 18) AS n;
INSERT INTO team_stat (team_id, division_id, wins, losses, ties) VALUES (1, 1, 2, 0, 0), (3, 1, 0, 1, 1), (4, 1, 1, 1, NULL);
INSERT INTO registration (season_id, team_id, status) VALUES (1, 1, 'pending'), (2, 2, 'pending'), (1, 7, 'pending');
INSERT INTO team_member (team_id, user_id, role, joined_at) VALUES
    (1, 1, 'captain', '2024-05-01 10:00'), (2, 1, 'member', '2024-03-01 10:00'), (1, 3, 'member', '2024-01-01 10:00'),
    (6, 1, 'member', '2024-02-01 10:00'), (6, 2, 'captain', '2024-02-01 10:00');
INSERT INTO team_member SELECT 100 + n, 3, n, 'member', '2024-01-01 10:00' FROM generate_series(10, 18) AS n;
INSERT INTO match_proposal (game_id, proposer_id, receiver_id, proposed_date, status, created_at) VALUES
    (1, 1, 2, '2024-01-03 20:30', 'pending', '2024-01-02 12:00');
INSERT INTO transfer (player_id) VALUES (1), (2);
INSERT INTO player (name) VALUES ('a'), ('b'), ('c');
