//! Premier message du fil de match (#86) : sa rangée de boutons suit l'état du match.

use splat_db::week_start::match_thread;
use splat_db::{Db, MapMode, MatchStatus};
use uuid::Uuid;

use crate::interactions::Action;
use crate::messages::{Button, ButtonStyle, Message, ThreadMessenger};

/// Boutons du premier message selon l'état du match ; un ticket qui ajoute un bouton complète cette fonction.
/// `imposed` : semaine en cartes imposées (le pick/ban a son propre déroulé). `postponable` : hors rattrapage, playoffs
/// et pré-saison (`MatchThread::postponable`).
pub fn first_message_buttons(match_id: Uuid, status: MatchStatus, imposed: bool, postponable: bool) -> Vec<Button> {
    let mut buttons = vec![];
    if status == MatchStatus::Unscheduled {
        let custom_id = Action::ProposeSlot(match_id).custom_id();
        buttons.push(Button { custom_id, label: "Proposer un créneau", style: ButtonStyle::Primary });
    }
    if imposed && matches!(status, MatchStatus::Scheduled | MatchStatus::InProgress) {
        let custom_id = Action::ScoreStart(match_id).custom_id();
        buttons.push(Button { custom_id, label: "Saisir le score", style: ButtonStyle::Primary });
    }
    if !imposed && status == MatchStatus::Scheduled {
        let custom_id = Action::PickbanStart(match_id).custom_id();
        buttons.push(Button { custom_id, label: "Lancer le match", style: ButtonStyle::Success });
    }
    if postponable && matches!(status, MatchStatus::Unscheduled | MatchStatus::Scheduled) {
        let custom_id = Action::RequestPostponement(match_id).custom_id();
        buttons.push(Button { custom_id, label: "Demander un report", style: ButtonStyle::Secondary });
    }
    buttons
}

/// Remet les boutons du premier message d'après l'état courant : à appeler après chaque changement d'état du match.
/// Sans fil ou sans premier message connu : rien.
pub async fn refresh_first_message<G: ThreadMessenger>(db: &Db, gw: &G, match_id: Uuid) -> anyhow::Result<()> {
    let Some(t) = match_thread(db, match_id).await? else { return Ok(()) };
    let (Some(thread), Some(message)) = (&t.thread_id, &t.first_message_id) else { return Ok(()) };
    // Contenu vide : seul le rang de boutons change.
    let buttons = first_message_buttons(match_id, t.status, t.map_mode == MapMode::Imposed, t.postponable);
    let msg = Message { buttons, ..Default::default() };
    gw.edit_message(thread, message, &msg).await
}
