//! Experience, Noah and national point gain modifiers (PROG-03).
//!
//! Known 1453 server behavior: experience is scaled by the active experience
//! buff percentage (default 100) plus equipment bonus percent, then by a
//! global event percentage; Noah pickups use the Noah buff percentage plus
//! equipment bonus and an event percentage; national points use the loyalty
//! buff, then the event percentage. Buff categories are the Type 4 buff types
//! 11 (experience), 15 (loyalty) and 16 (Noah); the percentage is the
//! `ExpPct` column. Premium accounts, king events and PK-zone experience
//! bonuses are not modelled (see quests-progression.md).
use crate::{combat, skills};
use rusqlite::{Connection, params};

pub(crate) const EXP_BUFF: u8 = 11;
pub(crate) const NP_BUFF: u8 = 15;
pub(crate) const NOAH_BUFF: u8 = 16;
/// `ExpPct` column of a Type 4 effect row in the client table.
const EXP_PCT_COLUMN: usize = 25;
/// Operator multipliers are stored in percent: 100 is 1x.
pub(crate) const MIN_PERCENT: u32 = 100;
pub(crate) const MAX_PERCENT: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rates {
    pub exp: u32,
    pub np: u32,
    pub coin: u32,
}

impl Default for Rates {
    fn default() -> Self {
        Self {
            exp: 100,
            np: 100,
            coin: 100,
        }
    }
}

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS server_rates (
        kind TEXT PRIMARY KEY CHECK(kind IN ('exp','np','coin')),
        percent INTEGER NOT NULL CHECK(percent BETWEEN 100 AND 1000));",
    )
}

pub(crate) fn load(db: &Connection) -> rusqlite::Result<Rates> {
    let mut rates = Rates::default();
    let mut statement = db.prepare("SELECT kind,percent FROM server_rates")?;
    let rows = statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))?;
    for row in rows {
        let (kind, percent) = row?;
        match kind.as_str() {
            "exp" => rates.exp = percent,
            "np" => rates.np = percent,
            "coin" => rates.coin = percent,
            _ => {}
        }
    }
    Ok(rates)
}

pub(crate) fn save(db: &Connection, kind: &str, percent: u32) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO server_rates(kind,percent) VALUES(?1,?2)
         ON CONFLICT(kind) DO UPDATE SET percent=excluded.percent",
        params![kind, percent],
    )?;
    Ok(())
}

/// Parses a multiplier such as `2` or `1.5` into percent (1x to 10x).
pub(crate) fn parse_multiplier(text: &str) -> Option<u32> {
    let value: f64 = text.trim_end_matches(['x', 'X']).parse().ok()?;
    let percent = (value * 100.0).round();
    (value.is_finite() && (f64::from(MIN_PERCENT)..=f64::from(MAX_PERCENT)).contains(&percent))
        .then_some(percent as u32)
}

pub(crate) fn describe(percent: u32) -> String {
    if percent.is_multiple_of(100) {
        format!("{}x", percent / 100)
    } else {
        format!("{}.{:02}x", percent / 100, percent % 100)
    }
}

/// Percentage of the active, unexpired buff of `category` (default 100).
pub(crate) fn buff_percent(
    state: &skills::State,
    catalog: Option<&skills::Catalog>,
    category: u8,
) -> u32 {
    state
        .buffs
        .get(&category)
        .filter(|b| skills::now_ms() < b.until)
        .and_then(|b| catalog.and_then(|c| c.effects.get(&(4, b.skill))))
        .map(|row| combat::integer(row, EXP_PCT_COLUMN).clamp(0, 255) as u32)
        .filter(|percent| *percent > 0)
        .unwrap_or(100)
}

fn scale(amount: u32, percent: u64) -> u32 {
    (u64::from(amount) * percent / 100).min(u64::from(u32::MAX)) as u32
}

/// Experience or Noah: (buff percent + equipment bonus) then the event rate.
pub(crate) fn gain(amount: u32, buff: u32, equipment: u16, event: u32) -> u32 {
    let amount = scale(amount, u64::from(buff) + u64::from(equipment));
    scale(amount, u64::from(event))
}

/// National points: loyalty buff, then the event rate.
pub(crate) fn np_gain(amount: u32, buff: u32, event: u32) -> u32 {
    scale(scale(amount, u64::from(buff)), u64::from(event))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiplier_parsing_is_bounded() {
        assert_eq!(parse_multiplier("2"), Some(200));
        assert_eq!(parse_multiplier("1.5x"), Some(150));
        assert_eq!(parse_multiplier("10"), Some(1000));
        for bad in ["0", "0.5", "11", "-2", "abc", "NaN", "inf", ""] {
            assert_eq!(parse_multiplier(bad), None, "{bad}");
        }
        assert_eq!(describe(100), "1x");
        assert_eq!(describe(250), "2.50x");
    }

    #[test]
    fn modifiers_stack_additively_then_by_event() {
        // Defaults change nothing.
        assert_eq!(gain(1000, 100, 0, 100), 1000);
        // Valkyrie +2 percent costume is unchanged.
        assert_eq!(gain(1000, 100, 2, 100), 1020);
        // Buff 150 plus costume 2 percent, then a 2x event.
        assert_eq!(gain(1000, 150, 2, 200), 3040);
        assert_eq!(np_gain(100, 150, 200), 300);
        assert_eq!(gain(u32::MAX, 200, 0, 1000), u32::MAX);
    }

    #[test]
    fn rates_persist_and_default() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        initialize(&db).unwrap();
        assert_eq!(load(&db).unwrap(), Rates::default());
        save(&db, "exp", 200).unwrap();
        save(&db, "exp", 300).unwrap();
        save(&db, "coin", 150).unwrap();
        assert_eq!(
            load(&db).unwrap(),
            Rates {
                exp: 300,
                np: 100,
                coin: 150
            }
        );
        assert!(save(&db, "bad", 200).is_err());
        assert!(save(&db, "np", 50).is_err());
    }

    #[test]
    fn original_scroll_rows_carry_the_buff_percentages() {
        let game = reko_common::game_dir();
        if !game.join("Data/Skill_Magic_4.tbl").exists() {
            return;
        }
        let catalog = skills::Catalog::load(&game).unwrap();
        for (skill, category, percent) in [
            (501004u32, EXP_BUFF, 150u32),
            (504006, EXP_BUFF, 200),
            (504001, NP_BUFF, 150),
            (504003, NOAH_BUFF, 150),
            (504004, NOAH_BUFF, 200),
        ] {
            let mut state = skills::State::default();
            assert_eq!(buff_percent(&state, Some(&catalog), category), 100);
            state.buffs.insert(
                category,
                skills::Buff {
                    skill,
                    until: skills::now_ms() + 60_000,
                },
            );
            assert_eq!(buff_percent(&state, Some(&catalog), category), percent);
            state.buffs.get_mut(&category).unwrap().until = 0;
            assert_eq!(buff_percent(&state, Some(&catalog), category), 100);
        }
    }
}
