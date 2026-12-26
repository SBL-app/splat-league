# Import SplatNet 3 : ce qu'il faut savoir

À lire avant d'activer l'import, et en cas de panne. Conditions de nxapi relues le 24 décembre 2026.

L'import dépend d'une API non officielle de Nintendo et d'un service tenu par un tiers, nxapi. Il peut s'arrêter du
jour au lendemain : **la ligue doit toujours pouvoir saisir ses scores à la main.**

Rien n'a encore été testé avec un vrai compte (#193). Les causes de panne ci-dessous viennent du code et du
fonctionnement connu, pas de pannes observées.

## Fonctionnement

1. Le joueur se connecte chez Nintendo et confie à la ligue un **jeton de session** longue durée, stocké chiffré.
2. **nxapi** fabrique la signature que Nintendo exige de son application mobile. Les jetons du joueur passent donc par
   ce tiers.
3. Nintendo ouvre l'accès à SplatNet 3, où le worker lit les **50 dernières** parties privées.

Le worker fait un cycle par minute, en saison comme en tournoi. Nintendo ne publie aucune limite ; les outils existants ne
descendent pas sous 60 secondes (s3s le refuse, nxapi s'y tient). nxapi n'est appelé qu'à la connexion, pas à chaque cycle.
Le worker ne traite un match que de son heure prévue à **2 h 30** après. Si la
panne dure plus longtemps, le match n'est pas rattrapé : il faut saisir le score à la main.

## Règles de nxapi

Source : [conditions de l'API publique](https://github.com/samuelthomas2774/nxapi-znca-api/blob/docs/docs/public-api-terms.md).

- **Avant la connexion**, le joueur est informé et accepte explicitement que ses données passent par un tiers et que la
  ligue garde son jeton. L'écran contient un lien vers le projet nxapi.
- **Requêtes automatiques** : seulement si le joueur les a autorisées et a utilisé le service récemment.
- **Seul le joueur** peut déclencher des requêtes avec son compte, pas un administrateur : pas de bouton « forcer
  l'import » pour le staff.
- **Suppression** : le joueur peut effacer son jeton, avec effet immédiat, y compris les jetons temporaires.
- **Gratuit et sans publicité** pour tout ce qui utilise ces données.
- **Pas de nouvel essai automatique** après une erreur. Ne jamais « réparer » une panne en insistant.
- `NXAPI_CLIENT_VERSION` est fixe : on la change après avoir vérifié le client, jamais par calcul.

## En cas de panne

Le journal du worker indique l'étape en échec. **Un seul joueur touché** : son compte. **Tous les joueurs** : nxapi,
Nintendo ou notre configuration.

| Dans le journal | Cause probable | Que faire |
|---|---|---|
| `nxapi-auth : HTTP 400` ou `401` | client refusé ou secret erroné | vérifier les variables `NXAPI_*` (`docs/production/variables.md`) |
| `nxapi f`, `nxapi decrypt-response` | nxapi en panne, ou dépassé par une mise à jour de l'application Nintendo | voir son [statut](https://nxapi-status.fancy.org.uk) et son [Discord](https://discord.com/invite/4D82rFkXRv), puis attendre |
| `Coral` | Nintendo refuse la connexion : application mise à jour, ou compte concerné | regarder si un seul joueur est touché |
| `SplatNet 3 : version ou requêtes introuvables dans le script` | script de SplatNet modifié | corriger `parse_web_view` (`crates/worker/src/splatnet.rs`) |
| `réponse inattendue : champ … absent ou invalide` | format de réponse modifié | corriger la lecture dans `crates/worker/src/splatnet.rs` |
| `LinkRevoked` | jeton expiré ou révoqué, liaison supprimée | le joueur refait sa liaison |
| `connexion récemment refusée, nouvel essai différé` | attente de 15 min après un échec | chercher l'erreur précédente du même match |
| `Partie privée ignorée` | souvent une nouvelle carte | l'ajouter à `stage` (`splatnet.rs`) et à `splat_core::STAGES` |
| `ce compte n'a jamais joué en ligne` | compte sans partie en ligne | lier un autre joueur |

## Risques non techniques

- **Nintendo n'autorise pas officiellement cet usage.** Il peut le bloquer, et une sanction sur un compte ne peut pas
  être exclue. Les joueurs doivent le savoir avant de lier leur compte.
- **Fuite d'un jeton** : il donne accès au compte du joueur dans l'application Nintendo. En cas de doute, arrêter le
  worker, supprimer les liaisons et prévenir les joueurs. Changer `NINTENDO_TOKEN_KEY` ne révoque rien chez Nintendo.
- **Perte de `NINTENDO_TOKEN_KEY`** : chaque joueur doit refaire sa liaison.

## À régler avant l'activation

- [ ] Client enregistré auprès de nxapi-auth, import vérifié sur un vrai match (#193).
- [ ] Écran d'information, d'accord et de liaison (#209).
- [ ] Activité récente du joueur : décider ce qui compte comme « récent », puis le vérifier dans le worker.
- [ ] Déliaison : effacer aussi les jetons temporaires gardés en mémoire par le worker. Ils ne servent plus, mais seul un
      redémarrage garantit leur effacement.
- [ ] Image `worker` publiée par `.github/workflows/cd.yml`.
