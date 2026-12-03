//! Operator Moira's treasure-chest exchange (Moradon, prototype 16047).
//!
//! Known 1453 behavior: Moira's greeting (helper 4040, event 240) opens the
//! native quest list, whose chest entries are helpers 4041 (event 280, Blue
//! and Green Treasure Chests) and 9857 (event 500, Red Treasure Chest). Each
//! chest has twenty `ITEM_EXCHANGE` rows with `bRandomFlag` 101; the script
//! picks one row uniformly (`RollDice(UID, 19)`, inclusive) and `RunExchange`
//! then picks one of that row's five prizes by its weight out of 10000. The
//! prize data is the imported 1453 `ITEM_EXCHANGE` table in SQLite.
//!
//! Her Jewel of the Abyss trade (helper 4133, event 300) works the same way
//! over the sixty 1453 rows 2001-2060, each taking one Abyss Gem (379106000);
//! no 1453 script survives, so its events (300 question, 301 confirmation)
//! and talks (4141, 4142) follow the later supplementary script, clamped to
//! the rows the 1453 table has.
//!
//! The lottery trade (helper 4427, quest 448, event 400, exchange 2070) takes
//! one Lotto ticket (379095000) for a weighted prize of a random row of the
//! twenty 1453 rows 2070-2089. Again no 1453 script survives: events 400/401
//! and talks 4665 (question) and 4664 (no ticket) follow the later
//! supplementary script, whose rows are replaced by the 1453 ones.
//!
//! The later supplementary script for this NPC shows dialog 8898 for a full
//! bag, which the original client lacks; this script uses 1453 talk 4645.

/// NPC prototype of `[Operator] Moira`.
pub(crate) const MOIRA: u16 = 16047;

/// A chest exchange: item, first exchange row, row count, question event,
/// confirmation event, question talk and missing-chest talk.
pub(crate) struct Chest {
    pub item: u32,
    pub first: u32,
    pub rows: u32,
    pub ask: i32,
    pub confirm: i32,
    pub talk: i32,
    pub missing: i32,
}

pub(crate) const CHESTS: [Chest; 3] = [
    // Blue Treasure Chest ("1st grade").
    Chest {
        item: 379156000,
        first: 410,
        rows: ROWS,
        ask: 285,
        confirm: 289,
        talk: 4034,
        missing: 4032,
    },
    // Green Treasure Chest ("2nd grade").
    Chest {
        item: 379155000,
        first: 430,
        rows: ROWS,
        ask: 286,
        confirm: 290,
        talk: 4033,
        missing: 4032,
    },
    // Red (Crimson) Treasure Chest.
    Chest {
        item: 379154000,
        first: 2200,
        rows: ROWS,
        ask: 500,
        confirm: 584,
        talk: 4920,
        missing: 4912,
    },
];

/// Exchange rows per chest.
pub(crate) const ROWS: u32 = 20;

/// Jewel of the Abyss trade: one Abyss Gem for a weighted prize of a random
/// row of 2001-2060.
pub(crate) const ABYSS: Chest = Chest {
    item: 379106000,
    first: 2001,
    rows: 60,
    ask: 300,
    confirm: 301,
    talk: 4141,
    missing: 4142,
};

/// Lottery trade: one Lotto ticket for a weighted prize of a random row of
/// 2070-2089.
pub(crate) const LOTTO: Chest = Chest {
    item: 379095000,
    first: 2070,
    rows: ROWS,
    ask: 400,
    confirm: 401,
    talk: 4665,
    missing: 4664,
};

/// The built-in `16047_Moira.lua` chest script, or `None` for other files.
pub(crate) fn script(file: &str) -> Option<Vec<u8>> {
    if file != "16047_Moira.lua" {
        return None;
    }
    let [blue, green, _] = &CHESTS;
    let mut script = format!(
        r#"local NPC={MOIRA}
if EVENT==240 then NpcMsg(UID,4031,NPC) end
if EVENT==280 then
    local blue=HowmuchItem(UID,{})
    local green=HowmuchItem(UID,{})
    if blue>0 and green>0 then SelectMsg(UID,3,-1,4035,NPC,4007,{},4008,{},27,999)
    elseif blue>0 then EVENT={}
    elseif green>0 then EVENT={}
    else SelectMsg(UID,2,-1,4032,NPC,10,999) end
end
"#,
        blue.item, green.item, blue.ask, green.ask, blue.ask, green.ask
    );
    // The confirmation is a plain type-2 choice: the native type-4 quest
    // dialog sends no reply without a valid quest flag, which left the Yes
    // button dead in game.
    for c in CHESTS.iter().chain([&ABYSS, &LOTTO]) {
        let (item, missing) = (c.item, c.missing);
        script.push_str(&format!(
            r#"if EVENT=={} then
    if HowmuchItem(UID,{item})<1 then SelectMsg(UID,2,-1,{missing},NPC,10,999)
    else SelectMsg(UID,2,-1,{},NPC,4006,{},27,999) end
end
if EVENT=={} then
    if HowmuchItem(UID,{item})<1 then SelectMsg(UID,2,-1,{missing},NPC,10,999)
    elseif not CheckGiveSlot(UID,1) then SelectMsg(UID,2,-1,4645,NPC,10,999)
    elseif CheckExchange(UID,{}) then RunExchange(UID,{}+RollDice(UID,{}))
    else SelectMsg(UID,2,-1,4645,NPC,10,999) end
end
"#,
            c.ask,
            c.talk,
            c.confirm,
            c.confirm,
            c.first + c.rows - 1,
            c.first,
            c.rows - 1
        ));
    }
    Some(script.into_bytes())
}
