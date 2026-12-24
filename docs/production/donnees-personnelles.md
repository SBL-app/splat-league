# Données personnelles : traiter une demande

Page publique : `/confidentialite` (`crates/web/templates/legal/privacy.html`). Délai de réponse : un mois.

## Vérifier la demande

Demander une confirmation par message privé depuis le compte Discord concerné. Pour un joueur de l'ancienne plateforme
sans compte, il n'existe qu'un pseudo : juger au cas par cas.

## Effacer un compte

Un `DELETE` sur `users` échoue (clés étrangères des matchs, rosters et mouvements) : le compte est **anonymisé**, les
résultats restent. Le joueur doit d'abord avoir quitté son équipe si une saison est en cours, sinon le bot tenterait de
le mentionner. Faire un dump avant (`docs/production/sauvegarde.md`), puis dans `psql` :

```sql
\set uid '<users.id>'
BEGIN;
UPDATE legacy_roster r SET name = 'Joueur supprimé'
  FROM legacy_claims c
  WHERE c.user_id = :'uid' AND c.status = 'approved'
    AND c.organization_id = r.organization_id AND c.legacy_player_id = r.legacy_player_id;
DELETE FROM legacy_claims WHERE user_id = :'uid';
DELETE FROM in_game_names WHERE user_id = :'uid';
DELETE FROM nintendo_links WHERE user_id = :'uid';
DELETE FROM division_staff WHERE user_id = :'uid';
UPDATE users SET discord_id = 'supprime-' || id, discord_username = 'Joueur supprimé', npln_id = NULL
  WHERE id = :'uid';
COMMIT;
```

- Relire les textes libres écrits par la personne : `SELECT id, reason FROM disputes WHERE opened_by = :'uid';`.
- Une nouvelle connexion avec le même compte Discord crée un compte neuf.
- Les sauvegardes expirent seules (environ un mois). Après une restauration, refaire les effacements traités depuis.
- Les messages Discord ne sont pas concernés.

## Joueur de l'ancienne plateforme sans compte

`UPDATE legacy_roster SET name = 'Joueur supprimé' WHERE legacy_player_id = <n>;`
