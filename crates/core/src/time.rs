//! Semaines de saison : lundi 00:00 → dimanche 23:59:59.999, dans le fuseau de l'organisation (SPEC §6). Un
//! tournoi, lui, commence n'importe quel jour.

use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};

pub const DEFAULT_TIMEZONE: &str = "Europe/Paris";
pub const SCORE_AUTO_VALIDATION: SignedDuration = SignedDuration::from_hours(24);
/// Tournoi : les tours s'enchaînent, un score sans réponse ne doit pas bloquer le suivant.
pub const TOURNAMENT_SCORE_AUTO_VALIDATION: SignedDuration = SignedDuration::from_mins(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeekBounds {
    /// 1-based ; les semaines de rattrapage suivent la numérotation des semaines régulières.
    pub index: i32,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub is_catchup: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TimeError {
    #[error("regular_weeks doit être ≥ 1")]
    InvalidWeekCount,
    #[error("fuseau inconnu : {0}")]
    InvalidTimezone(String),
    #[error("date invalide : {0}")]
    InvalidDate(String),
    #[error("pas un lundi : {0}")]
    NotAMonday(String),
}

/// Fuseau IANA valide ?
pub fn is_valid_timezone(tz: &str) -> bool {
    TimeZone::get(tz).is_ok()
}

/// Date `AAAA-MM-JJ`.
pub fn parse_date(s: &str) -> Result<Date, TimeError> {
    let valid = s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-';
    s.parse().ok().filter(|_| valid).ok_or_else(|| TimeError::InvalidDate(s.into()))
}

/// Date `AAAA-MM-JJ` qui tombe un lundi.
pub fn parse_monday(s: &str) -> Result<Date, TimeError> {
    let date = parse_date(s)?;
    if date.weekday() != Weekday::Monday {
        return Err(TimeError::NotAMonday(s.into()));
    }
    Ok(date)
}

pub fn build_season_weeks(
    first_monday: &str,
    regular_weeks: i32,
    catchup_weeks: i32,
    tz: &str,
) -> Result<Vec<WeekBounds>, TimeError> {
    build_weeks(parse_monday(first_monday)?, regular_weeks, catchup_weeks, tz)
}

/// Périodes de 7 jours à partir de `first`, quel que soit son jour.
pub fn build_weeks(first: Date, regular_weeks: i32, catchup_weeks: i32, tz: &str) -> Result<Vec<WeekBounds>, TimeError> {
    if regular_weeks < 1 {
        return Err(TimeError::InvalidWeekCount);
    }
    let zone = TimeZone::get(tz).map_err(|_| TimeError::InvalidTimezone(tz.into()))?;
    let start_of = |i: i32| -> Timestamp {
        // Arithmétique calendaire dans le fuseau : 00:00 local même à travers un changement d'heure.
        let day = first.checked_add(i.weeks()).expect("date hors bornes");
        day.to_zoned_datetime(zone.clone()).expect("date hors bornes").timestamp()
    };
    Ok((0..regular_weeks + catchup_weeks)
        .map(|i| WeekBounds {
            index: i + 1,
            starts_at: start_of(i),
            ends_at: start_of(i + 1) - SignedDuration::from_millis(1),
            is_catchup: i >= regular_weeks,
        })
        .collect())
}

/// Premier lundi des playoffs : celui qui suit la dernière semaine (terminée à `last_end`), ou celui de la semaine en cours
/// si les playoffs démarrent plus tard.
pub fn playoffs_first_monday(last_end: Timestamp, now: Timestamp, tz: &str) -> Result<Date, TimeError> {
    let zone = TimeZone::get(tz).map_err(|_| TimeError::InvalidTimezone(tz.into()))?;
    let monday = |t: Timestamp| {
        let day = t.to_zoned_datetime(zone.clone()).date();
        day.checked_sub(i32::from(day.weekday().to_monday_zero_offset()).days()).expect("date hors bornes")
    };
    let next = monday(last_end).checked_add(1.week()).expect("date hors bornes");
    Ok(next.max(monday(now)))
}

/// Jeudi 00:00, dans le fuseau, de la semaine qui commence à `week_starts_at` : arithmétique calendaire, donc juste
/// même si l'heure change entre le lundi et le jeudi.
pub fn thursday(week_starts_at: Timestamp, tz: &TimeZone) -> Timestamp {
    let day = week_starts_at.to_zoned_datetime(tz.clone()).date().checked_add(3.days()).expect("date hors bornes");
    day.to_zoned_datetime(tz.clone()).expect("date hors bornes").timestamp()
}

pub fn week_containing(weeks: &[WeekBounds], at: Timestamp) -> Option<&WeekBounds> {
    weeks.iter().find(|w| w.starts_at <= at && at <= w.ends_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premier_lundi_des_playoffs() {
        let at = |s: &str| s.parse::<Timestamp>().unwrap();
        let monday = |now| playoffs_first_monday(at("2027-01-31T22:59:59.999Z"), at(now), "Europe/Paris").unwrap().to_string();
        assert_eq!(monday("2027-01-28T12:00:00Z"), "2027-02-01", "fin anticipée : après la dernière semaine");
        assert_eq!(monday("2027-02-01T09:00:00Z"), "2027-02-01", "le lundi même");
        assert_eq!(monday("2027-02-07T23:30:00Z"), "2027-02-08", "démarrage tardif : semaine en cours, à Paris");
    }

    fn iso(t: Timestamp) -> String {
        format!("{t:.3}")
    }

    #[test]
    fn premiere_semaine_hiver() {
        let w1 = &build_season_weeks("2027-01-04", 3, 1, "Europe/Paris").unwrap()[0];
        assert_eq!(w1.index, 1);
        assert_eq!(iso(w1.starts_at), "2027-01-03T23:00:00.000Z");
        assert_eq!(iso(w1.ends_at), "2027-01-10T22:59:59.999Z");
        assert!(!w1.is_catchup);
    }

    #[test]
    fn passage_heure_ete() {
        let weeks = build_season_weeks("2027-03-22", 2, 1, "Europe/Paris").unwrap();
        assert_eq!(iso(weeks[0].starts_at), "2027-03-21T23:00:00.000Z");
        assert_eq!(iso(weeks[0].ends_at), "2027-03-28T21:59:59.999Z");
        assert_eq!(iso(weeks[1].starts_at), "2027-03-28T22:00:00.000Z");
    }

    #[test]
    fn debut_un_jour_quelconque() {
        // Du samedi 27 mars au vendredi 2 avril : le changement d'heure tombe dans la première semaine.
        let weeks = build_weeks("2027-03-27".parse().unwrap(), 2, 0, "Europe/Paris").unwrap();
        assert_eq!(iso(weeks[0].starts_at), "2027-03-26T23:00:00.000Z");
        assert_eq!(iso(weeks[0].ends_at), "2027-04-02T21:59:59.999Z");
        assert_eq!(iso(weeks[1].starts_at), "2027-04-02T22:00:00.000Z");
    }

    #[test]
    fn rattrapage() {
        let weeks = build_season_weeks("2027-01-04", 5, 2, "Europe/Paris").unwrap();
        assert_eq!(weeks.iter().map(|w| w.index).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(weeks.iter().map(|w| w.is_catchup).collect::<Vec<_>>(), [false, false, false, false, false, true, true]);
    }

    #[test]
    fn erreurs() {
        assert!(matches!(build_season_weeks("2027-01-05", 3, 1, "Europe/Paris"), Err(TimeError::NotAMonday(_))));
        assert!(build_season_weeks("n'importe quoi", 3, 1, "Europe/Paris").is_err());
        assert!(build_season_weeks("2027-01-04", 0, 1, "Europe/Paris").is_err());
        assert!(build_season_weeks("2027-01-04", 3, 1, "Mars/Olympus").is_err());
        assert!(build_season_weeks("2027-13-03", 3, 1, "Europe/Paris").is_err());
        assert!(build_season_weeks("2027-1-04", 3, 1, "Europe/Paris").is_err());
    }

    #[test]
    fn jeudi_de_la_semaine_du_changement_d_heure_d_octobre() {
        let paris = TimeZone::get("Europe/Paris").unwrap();
        let weeks = build_season_weeks("2027-10-25", 2, 0, "Europe/Paris").unwrap();
        // Heure d'été jusqu'au dimanche 31 octobre : jeudi 28 à 00:00 CEST ; la semaine suivante, 00:00 CET.
        assert_eq!(iso(thursday(weeks[0].starts_at, &paris)), "2027-10-27T22:00:00.000Z");
        assert_eq!(iso(thursday(weeks[1].starts_at, &paris)), "2027-11-03T23:00:00.000Z");
        // Changement en pleine semaine (Téhéran, fin de l'heure d'été le mardi 21 septembre 2021 à minuit) :
        // jeudi 00:00 +03:30, pas lundi 00:00 +04:30 + 72 h.
        let tehran = TimeZone::get("Asia/Tehran").unwrap();
        let monday = "2021-09-19T19:30:00Z".parse().unwrap();
        assert_eq!(iso(thursday(monday, &tehran)), "2021-09-22T20:30:00.000Z");
    }

    #[test]
    fn semaine_contenant() {
        let weeks = build_season_weeks("2027-01-04", 2, 1, "Europe/Paris").unwrap();
        assert_eq!(week_containing(&weeks, weeks[1].starts_at).unwrap().index, 2);
        assert_eq!(week_containing(&weeks, weeks[0].ends_at).unwrap().index, 1);
        assert!(week_containing(&weeks, "2027-01-03T22:59:59.999Z".parse().unwrap()).is_none());
        assert!(week_containing(&weeks, weeks[2].ends_at + SignedDuration::from_millis(1)).is_none());
    }
}
