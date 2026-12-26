//! `splat-recette` : outillage de la recette #95 (guide `docs/recette/saison-complete.md`). Lit `DATABASE_URL`, qui
//! doit viser une base `*_recette`. Jamais en production : l'outil refuse toute autre base.

use std::collections::BTreeMap;
use std::process::ExitCode;

use anyhow::{Result, anyhow, bail};
use jiff::Timestamp;
use splat_db::DivisionKind;
use splat_recette as r;
use uuid::Uuid;

const USAGE: &str = "usage : splat-recette <commande> [--option valeur]…
  amorcer --guild-id <id> --admin-role-id <id> --staff-role-id <id> [--premier-lundi AAAA-MM-JJ] [--pre-saison <semaines>]
  nouvelle-saison --pre-saison <semaines>              (base déjà amorcée : nouvelle saison, équipes fictives réinscrites)
  inscrire-tournoi [--equipes N]                       (équipes fictives, au tournoi ouvert aux inscriptions)
  avancer (--heures N | --jours N | --semaine N | --semaine-pre-saison N | --realigner oui)
  matchs
  jouer --match <id> --score A-B                       (deux équipes fictives : tout le match)
  proposer-creneau --match <id> --dans-minutes N [--equipe <nom>]
  accepter-creneau --match <id>
  saisir-score --match <id> --score A-B [--equipe <nom>]
  confirmer-score --match <id>
  accepter-report --match <id>
  defier --equipe <nom> --adversaire <nom>             (match libre de pré-saison)
      si l'adversaire est votre équipe, le bot envoie un vrai message privé Discord à ses capitaines
  repondre-defi --equipe <nom> [--adversaire <nom>] [--refuser oui]
  repondre-transfert --joueur <pseudo> [--refuser oui]
  quitter-equipe --joueur <pseudo>
  rejoindre --invitation <lien> --joueur <pseudo>
Score A-B : manches de l'équipe A puis de l'équipe B, dans l'ordre affiché par `matchs`.";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("erreur : {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let commande = args.next().ok_or_else(|| anyhow!(USAGE))?;
    let mut flags = BTreeMap::new();
    while let Some(flag) = args.next() {
        let flag = flag.strip_prefix("--").ok_or_else(|| anyhow!(USAGE))?.to_string();
        flags.insert(flag, args.next().ok_or_else(|| anyhow!(USAGE))?);
    }
    let get = |k: &str| flags.get(k).map(String::as_str);
    let req = |k: &str| get(k).ok_or_else(|| anyhow!("option --{k} manquante\n{USAGE}"));
    let match_id = || -> Result<Uuid> { Ok(req("match")?.parse()?) };
    let url = std::env::var("DATABASE_URL").map_err(|_| anyhow!("variable DATABASE_URL absente"))?;
    let db = splat_db::connect(&url).await?;
    let now = Timestamp::now();

    if commande == "amorcer" {
        let a = r::Amorce {
            guild_id: req("guild-id")?.into(),
            admin_role_id: req("admin-role-id")?.into(),
            staff_role_id: req("staff-role-id")?.into(),
            premier_lundi: get("premier-lundi").map(Into::into),
            pre_saison: get("pre-saison").map(str::parse).transpose()?,
        };
        r::amorcer(&db, &a, now).await?;
        let format = a.pre_saison.map_or("2 divisions".into(), |n| format!("pré-saison de {n} semaine(s)"));
        println!("Base amorcée : organisation « Ligue de recette {} », saison en inscription, {format}.", r::MARQUEUR);
        for (i, (nom, n)) in r::EQUIPES.iter().enumerate() {
            println!(
                "  Fictifs {nom} : {n} joueurs, pseudos {nom}1#{:04} … {nom}{n}#{:04}",
                (i + 1) * 10 + 1,
                (i + 1) * 10 + *n as usize
            );
        }
        println!("  Agents libres : Libre1#0081, Libre2#0082, Libre3#0083");
        println!("Suite : créer votre équipe sur le site (docs/recette/saison-complete.md).");
        return Ok(());
    }
    let rec = r::ouvrir(db).await?;
    match commande.as_str() {
        "avancer" => {
            let fois = |v: &str, n: i64| -> Result<i64> {
                v.parse::<i64>()?.checked_mul(n).ok_or_else(|| anyhow!("décalage trop grand"))
            };
            let secondes = match flags.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>()[..] {
                [("heures", h)] => fois(h, 3600)?,
                [("jours", j)] => fois(j, 86_400)?,
                [("semaine", s)] => r::secondes_jusqu_a_semaine(&rec, DivisionKind::Division, s.parse()?, now).await?,
                [("semaine-pre-saison", s)] => {
                    r::secondes_jusqu_a_semaine(&rec, DivisionKind::Preseason, s.parse()?, now).await?
                }
                [("realigner", _)] => match r::desalignees(&rec).await?.first() {
                    Some(d) => d.a_avancer,
                    None => {
                        println!("Décalage cumulé déjà multiple de 7 jours : rien à faire.");
                        return Ok(());
                    }
                },
                _ => bail!("avancer : une seule option parmi --heures, --jours, --semaine, --semaine-pre-saison, --realigner"),
            };
            let (lignes, desalignees) = r::avancer(&rec, secondes).await?;
            println!("Dates décalées de {} h {} min ({lignes} lignes).", secondes / 3600, secondes % 3600 / 60);
            for d in desalignees {
                println!(
                    "Attention : « {} » : décalage cumulé non multiple de 7 jours. Une durée de pré-saison modifiée \
                     maintenant ne suivrait pas le calendrier décalé ; avant : `avancer --realigner oui` \
                     (+{} h {} min).",
                    d.saison,
                    d.a_avancer / 3600,
                    d.a_avancer % 3600 / 60
                );
            }
        }
        "matchs" => r::lister_matchs(&rec).await?.iter().for_each(|l| println!("{l}")),
        "jouer" => r::jouer(&rec, match_id()?, req("score")?, now).await?,
        "proposer-creneau" => r::proposer_creneau(&rec, match_id()?, req("dans-minutes")?.parse()?, get("equipe"), now).await?,
        "accepter-creneau" => r::accepter_creneau(&rec, match_id()?, now).await?,
        "saisir-score" => r::saisir_score(&rec, match_id()?, req("score")?, get("equipe"), now).await?,
        "confirmer-score" => r::confirmer_score(&rec, match_id()?, now).await?,
        "accepter-report" => r::accepter_report(&rec, match_id()?).await?,
        "nouvelle-saison" => {
            let (nom, equipes) = r::nouvelle_saison(&rec, req("pre-saison")?.parse()?, now).await?;
            println!("« {nom} » ouverte aux inscriptions. Équipes réinscrites : {}.", equipes.join(", "));
        }
        "inscrire-tournoi" => {
            let (nom, equipes) = r::inscrire_tournoi(&rec, get("equipes").map(str::parse).transpose()?, now).await?;
            println!("« {nom} » : {} équipe(s) inscrite(s) : {}.", equipes.len(), equipes.join(", "));
        }
        "defier" => r::defier(&rec, req("equipe")?, req("adversaire")?, now).await?,
        "repondre-defi" => {
            let equipe = req("equipe")?;
            if let Some(m) = r::repondre_defi(&rec, equipe, get("adversaire"), get("refuser").is_none(), now).await? {
                println!("Match libre : {m}");
            }
        }
        "repondre-transfert" => r::repondre_transfert(&rec, req("joueur")?, get("refuser").is_none(), now).await?,
        "quitter-equipe" => r::quitter_equipe(&rec, req("joueur")?, now).await?,
        "rejoindre" => r::rejoindre(&rec, req("invitation")?, req("joueur")?, now).await?,
        _ => bail!(USAGE),
    }
    if !["avancer", "matchs"].contains(&commande.as_str()) {
        println!("Fait.");
    }
    Ok(())
}
