//! Natural bots use the travel gates of a zone like players do: to reach a
//! far hunting spot of the zone they stand in (or the gate to another zone), a
//! bot may take several gates in a row: it walks to the nearest
//! gate, pay the fee, appear at the gate group's destination closest to the
//! spot and walk on from there. Only destinations the player gate list offers
//! the bot are used (same zone, its nation, the home-nation rule), and only
//! when the walk is shortened (`MIN_SAVING_M`). Seeded hunters and
//! cross-zone travel are untouched.
use super::*;

/// The walking distance a gate must save (metres; owner rule: a gate that is
/// nearer is used).
pub(super) const MIN_SAVING_M: f32 = 50.0;
/// A bot pays a fee only when it has this many times the fee, so a warp
/// never spends the money it needs for potions and repairs.
pub(super) const FEE_SHARE: u32 = 4;
/// Whether `coins` may pay a gate fee of `fee`.
pub(super) fn affords(coins: u32, fee: u32) -> bool {
    u64::from(fee) * u64::from(FEE_SHARE) <= u64::from(coins)
}
/// Gates a bot takes one after another at most (from a castle to Lunar Valley
/// it takes three).
const MAX_HOPS: usize = 4;
/// How near the gate a bot must stand to use it (metres).
const AT_GATE_M: f32 = 15.0;
/// How far from a gate object its walkable standing point may be (metres).
const GATE_SNAP_M: f32 = 12.0;
/// How long a bot that could not use a gate walks instead (ms).
const OFF_MS: u64 = 10 * 60_000;

/// A gate object (`K_OBJECTPOS` type 5), position in metres.
#[derive(Clone, Debug)]
pub(crate) struct Gate {
    pub zone: u8,
    pub x: f32,
    pub z: f32,
    /// Gate group (`ControlNpcID`): destinations with `id / 10 == group`.
    pub group: u16,
    /// Nation that may use it (0 both).
    pub belong: u8,
}

/// A destination of a gate group inside the zone of the gate, in metres.
#[derive(Clone, Debug)]
pub(crate) struct Warp {
    pub zone: u8,
    pub x: f32,
    pub z: f32,
    pub radius: f32,
    pub coins: u32,
    /// Nation the destination is offered to (0 both).
    pub nation: u8,
    pub id: u16,
}

/// Gates and same-zone destinations read once, and the walks from each
/// destination to each area (cached; `None` when no way leads there).
#[derive(Default)]
pub(crate) struct Links {
    gates: Vec<Gate>,
    pub(super) warps: Vec<Warp>,
    /// Gates of a zone that lead to another zone (Moradon's nation gates to
    /// the castles): a zone change walks to them (`Config::zone_gate`).
    zone_gates: Vec<ZoneGate>,
    routes: GateRoutes,
}

type GateRoutes = Mutex<HashMap<(usize, usize, u8), Option<Arc<Vec<Leg>>>>>;

/// The point a gate walk heads to and the planned walk to it from the exit.
type HopTarget = ((f32, f32), Arc<Vec<Leg>>);

/// A gate of a zone with a destination in another zone, in metres.
#[derive(Clone, Debug)]
pub(crate) struct ZoneGate {
    pub zone: u8,
    pub x: f32,
    pub z: f32,
    /// Nation that may use the gate (0 both) and the destination's nation.
    pub belong: u8,
    pub nation: u8,
    /// The zone it leads to and its fee.
    pub to: u8,
    pub coins: u32,
}

/// One planned use of a gate.
#[derive(Clone, Debug)]
pub(super) struct Hop {
    /// The gate to walk to (metres).
    pub gate: (f32, f32),
    pub warp: usize,
    pub area: usize,
    /// A walk to a point (town start, a party leader) instead of an area:
    /// the target and the planned walk from the destination to it.
    pub to: Option<HopTarget>,
    /// Whether the walk goes on from this gate's exit; otherwise the bot
    /// plans again there and takes the next gate.
    pub last: bool,
    /// The whole way in metres by straight distances.
    pub walk: f32,
}

/// The best way over one or more gates (`Config::gate_chain`).
struct Chain {
    /// The first gate, its destination and the last destination.
    gate: (f32, f32),
    first: usize,
    last: usize,
    /// Metres walked up to the last destination, by straight distances, with
    /// `MIN_SAVING_M` for every further gate, and the same up to the target.
    to_exit: f32,
    total: f32,
}

pub(super) enum Choice {
    Use(Hop),
    Later,
    No,
}

enum Via {
    Path(Arc<Vec<Leg>>),
    Later,
    Never,
}

fn number(v: &serde_json::Value, key: &str) -> f32 {
    v[key]
        .as_str()
        .and_then(|s| s.parse::<f32>().ok())
        .or_else(|| v[key].as_f64().map(|n| n as f32))
        .unwrap_or(0.0)
}

fn length(from: (f32, f32), legs: &[Leg]) -> f32 {
    let mut at = from;
    let mut total = 0.0;
    for &(x, z, _) in legs {
        total += (x - at.0).hypot(z - at.1);
        at = (x, z);
    }
    total
}

impl Links {
    /// Reads the gates and the destinations inside their own zone for the
    /// zones with hunting areas. A save without the tables has none.
    pub(super) fn load(db: &Connection, zones: &[u8]) -> Self {
        let read = |table: &str| -> Vec<(i64, serde_json::Value)> {
            let Ok(mut query) =
                db.prepare("SELECT rule_id,data FROM world_reference_rules WHERE table_name=?1 ORDER BY rule_id")
            else {
                return Vec::new();
            };
            query
                .query_map([table], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })
                .map(|rows| {
                    rows.filter_map(Result::ok)
                        .filter_map(|(id, data)| Some((id, serde_json::from_str(&data).ok()?)))
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut links = Self::default();
        for (id, v) in read("K_OBJECTPOS") {
            let zone = (id / 100_000) as u8;
            if number(&v, "Type") as u8 == 5 && zones.contains(&zone) {
                links.gates.push(Gate {
                    zone,
                    x: number(&v, "PosX"),
                    z: number(&v, "PosZ"),
                    group: number(&v, "ControlNpcID") as u16,
                    belong: number(&v, "Belong") as u8,
                });
            }
        }
        for (id, v) in read("HISTORICAL_WARP") {
            let source = (id / 100_000) as u8;
            let to = number(&v, "zone") as u8;
            if to != 0 && to != source && zones.contains(&source) {
                let group = number(&v, "id") as u16 / 10;
                for g in links
                    .gates
                    .iter()
                    .filter(|g| g.zone == source && g.group == group)
                {
                    links.zone_gates.push(ZoneGate {
                        zone: source,
                        x: g.x,
                        z: g.z,
                        belong: g.belong,
                        nation: number(&v, "nation") as u8,
                        to,
                        coins: number(&v, "coins") as u32,
                    });
                }
            }
            if source == number(&v, "zone") as u8 && zones.contains(&source) {
                links.warps.push(Warp {
                    zone: source,
                    x: number(&v, "x"),
                    z: number(&v, "z"),
                    radius: number(&v, "radius"),
                    coins: number(&v, "coins") as u32,
                    nation: number(&v, "nation") as u8,
                    id: number(&v, "id") as u16,
                });
            }
        }
        links
    }

    /// The (gate, destination) pairs a character of `nation` may use in `zone`,
    /// with the destination's index: the player gate list's rules (same zone
    /// only, the gate's and the destination's nation, the home-nation rule).
    fn options(&self, zone: u8, nation: u8) -> Vec<(&Gate, usize)> {
        let home = crate::zone_rules::rule(zone).home_nation();
        if home.is_some_and(|h| h != nation) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for gate in &self.gates {
            if gate.zone != zone || gate.belong != 0 && gate.belong != nation {
                continue;
            }
            for (i, w) in self.warps.iter().enumerate() {
                if w.zone == zone
                    && w.id / 10 == gate.group
                    && (w.nation == 0 || w.nation == nation)
                {
                    out.push((gate, i));
                }
            }
        }
        out
    }
}

impl Config {
    /// The gate of `zone` a character of `nation` takes to `to` (Moradon's
    /// nation gate to its castle), as the walkable point next to it and its
    /// fee.
    pub(super) fn zone_gate(&self, zone: u8, nation: u8, to: u8) -> Option<((f32, f32), u32)> {
        let g = self.gates.zone_gates.iter().find(|g| {
            g.zone == zone
                && g.to == to
                && (g.belong == 0 || g.belong == nation)
                && (g.nation == 0 || g.nation == nation)
        })?;
        let spot = self
            .terrain
            .nearest(zone, g.x, g.z, GATE_SNAP_M, 2000)
            .unwrap_or((g.x, g.z));
        Some((spot, g.coins))
    }

    /// Tests: a zone gate `(zone, x, z, nation, to, coins)`.
    #[cfg(test)]
    pub(crate) fn add_zone_gate_for_test(&mut self, gate: (u8, f32, f32, u8, u8, u32)) {
        let (zone, x, z, nation, to, coins) = gate;
        self.gates.zone_gates.push(ZoneGate {
            zone,
            x,
            z,
            belong: nation,
            nation,
            to,
            coins,
        });
    }

    /// Tests: gates `(zone, x, z, group, belong)` and destinations
    /// `(zone, x, z, coins, nation, id)` instead of the save's.
    #[cfg(test)]
    pub(crate) fn set_gates_for_test(
        &mut self,
        gates: &[(u8, f32, f32, u16, u8)],
        warps: &[(u8, f32, f32, u32, u8, u16)],
    ) {
        self.gates = Links {
            zone_gates: std::mem::take(&mut self.gates.zone_gates),
            gates: gates
                .iter()
                .map(|&(zone, x, z, group, belong)| Gate {
                    zone,
                    x,
                    z,
                    group,
                    belong,
                })
                .collect(),
            warps: warps
                .iter()
                .map(|&(zone, x, z, coins, nation, id)| Warp {
                    zone,
                    x,
                    z,
                    radius: 0.0,
                    coins,
                    nation,
                    id,
                })
                .collect(),
            routes: Mutex::new(HashMap::new()),
        };
    }

    /// The walk from a destination to the area's anchor (cached; a search
    /// over the terrain is budgeted like every other).
    fn gate_route(&self, warp: usize, area: usize, nation: u8, anchor: (f32, f32)) -> Via {
        let key = (warp, area, nation);
        if let Some(cached) = self.gates.routes.lock().unwrap().get(&key) {
            return cached.clone().map_or(Via::Never, Via::Path);
        }
        let w = &self.gates.warps[warp];
        let path = if self.terrain.has_zone(w.zone) {
            match self.find_path(w.zone, (w.x, w.z), anchor, LONG_SEARCH) {
                Found::Path(p) => Some(Arc::new(
                    p.into_iter()
                        .map(|(x, z)| (x, z, None))
                        .collect::<Vec<Leg>>(),
                )),
                Found::Missing => None,
                Found::Later => return Via::Later,
            }
        } else {
            Some(Arc::new(vec![(anchor.0, anchor.1, None)]))
        };
        self.gates.routes.lock().unwrap().insert(key, path.clone());
        path.map_or(Via::Never, Via::Path)
    }
}

impl Config {
    /// The way from `from` to `to` over the gates of `zone` with the least
    /// walking, by straight distances: some places are reached only from
    /// another village's gate (Luferson to Linate through Bellua). The bot must
    /// afford the fees of all its gates together.
    fn gate_chain(
        &self,
        zone: u8,
        nation: u8,
        coins: u32,
        from: (f32, f32),
        to: (f32, f32),
    ) -> Option<Chain> {
        /// The shortest way found to a destination.
        #[derive(Clone, Copy)]
        struct Way {
            walk: f32,
            fee: u32,
            gate: (f32, f32),
            first: usize,
            exit: usize,
        }
        let options = self.gates.options(zone, nation);
        let warps = &self.gates.warps;
        let dist = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1);
        let mut best: Option<Chain> = None;
        let mut ways: Vec<Way> = Vec::new();
        for hop in 0..MAX_HOPS {
            let mut next: Vec<Way> = Vec::new();
            for &(gate, i) in &options {
                let at = (gate.x, gate.z);
                let fee = warps[i].coins;
                let first = Way {
                    walk: dist(from, at),
                    fee,
                    gate: at,
                    first: i,
                    exit: i,
                };
                let further = ways.iter().map(|w| Way {
                    walk: w.walk + MIN_SAVING_M + dist((warps[w.exit].x, warps[w.exit].z), at),
                    fee: w.fee.saturating_add(fee),
                    exit: i,
                    ..*w
                });
                let way = further
                    .chain((hop == 0).then_some(first))
                    .filter(|w| affords(coins, w.fee))
                    .min_by(|a, b| a.walk.total_cmp(&b.walk));
                let Some(way) = way else { continue };
                match next.iter_mut().find(|w| w.exit == i) {
                    Some(old) if old.walk <= way.walk => {}
                    Some(old) => *old = way,
                    None => next.push(way),
                }
            }
            for w in &next {
                let total = w.walk + dist((warps[w.exit].x, warps[w.exit].z), to);
                if best.as_ref().is_none_or(|b| total < b.total) {
                    best = Some(Chain {
                        gate: w.gate,
                        first: w.first,
                        last: w.exit,
                        to_exit: w.walk,
                        total,
                    });
                }
            }
            ways = next;
        }
        best
    }

    /// Metres of walking from `p` to `q` in `zone`: the straight line, or the
    /// walk over the best gates the bot can pay (`gate_chain`),
    /// whichever is shorter (an estimate; the warp itself counts as no walk).
    pub(super) fn walk_estimate(
        &self,
        zone: u8,
        nation: u8,
        coins: u32,
        p: (f32, f32),
        q: (f32, f32),
    ) -> f32 {
        let straight = (p.0 - q.0).hypot(p.1 - q.1);
        self.gate_chain(zone, nation, coins, p, q)
            .map_or(straight, |c| straight.min(c.total))
    }

    /// Metres of walking from `from` to the anchor of `area` through the best
    /// gates of its zone the bot can pay, and on from the last exit over the
    /// terrain. Infinite when even the straight walk is not under `bound`
    /// or no way leads there; an error while that way is still being searched.
    pub(super) fn gate_walk_from(
        &self,
        nation: u8,
        coins: u32,
        from: (f32, f32),
        area: usize,
        anchor: (f32, f32),
        bound: f32,
    ) -> Result<f32, ()> {
        let zone = self.areas[area].zone;
        let Some(chain) = self.gate_chain(zone, nation, coins, from, anchor) else {
            return Ok(f32::INFINITY);
        };
        if chain.total + MIN_SAVING_M > bound {
            return Ok(f32::INFINITY);
        }
        let w = &self.gates.warps[chain.last];
        match self.gate_route(chain.last, area, nation, anchor) {
            Via::Path(path) => Ok(chain.to_exit + length((w.x, w.z), &path)),
            Via::Never => Ok(f32::INFINITY),
            Via::Later => Err(()),
        }
    }

    /// The walk from a destination to a point (not cached here: the search
    /// pool keeps the path for a while, the hop keeps it afterwards).
    fn gate_leg(&self, warp: usize, target: (f32, f32)) -> Via {
        let w = &self.gates.warps[warp];
        if !self.terrain.has_zone(w.zone) {
            return Via::Path(Arc::new(vec![(target.0, target.1, None)]));
        }
        match self.find_path(w.zone, (w.x, w.z), target, LONG_SEARCH) {
            Found::Path(p) => {
                Via::Path(Arc::new(p.into_iter().map(|(x, z)| (x, z, None)).collect()))
            }
            Found::Missing => Via::Never,
            Found::Later => Via::Later,
        }
    }
}

#[cfg(test)]
impl Config {
    /// Gates and destinations of the save (reports).
    pub(crate) fn gate_counts(&self) -> (usize, usize) {
        (self.gates.gates.len(), self.gates.warps.len())
    }
}

impl Brain {
    /// Whether a gate beats walking to `target` (the anchor of the area the
    /// bot heads to when `to_area` is set, else a point such as the town
    /// start): `direct` is what the plain walk covers (metres), infinite when
    /// no plain walk was found (then any gate way is better than none).
    /// Chooses the gates with the shortest walk (`Config::gate_chain`), by
    /// straight distances, then confirms it with the walk over the terrain:
    /// the walk to the gate plus the walk from its exit against the plain one.
    pub(super) fn gate_choice(
        &self,
        config: &Config,
        now: u64,
        here: (f32, f32),
        target: (f32, f32),
        direct: f32,
        to_area: Option<usize>,
    ) -> Choice {
        let Some(nat) = self.nat.as_ref() else {
            return Choice::No;
        };
        if now < self.gate_off_until || self.hp == 0 {
            return Choice::No;
        }
        if to_area.is_some_and(|a| config.areas[a].zone != self.zone) {
            return Choice::No;
        }
        search::gate_event(0);
        let need = if direct.is_finite() {
            MIN_SAVING_M
        } else {
            0.0
        };
        let links = &config.gates;
        let Some(chain) = config.gate_chain(self.zone, self.nation, nat.coins, here, target) else {
            search::gate_event(1);
            return Choice::No;
        };
        if direct - chain.total < need {
            search::gate_event(2);
            return Choice::No;
        }
        let w = &links.warps[chain.last];
        let exit: Via = match to_area {
            Some(area) => config.gate_route(chain.last, area, self.nation, target),
            None => config.gate_leg(chain.last, target),
        };
        match exit {
            Via::Never => {
                search::gate_event(3);
                Choice::No
            }
            Via::Later => Choice::Later,
            Via::Path(path) => {
                let walk = chain.to_exit + length((w.x, w.z), &path);
                if direct - walk < need {
                    search::gate_event(4);
                    Choice::No
                } else {
                    // The gate object stands on or inside blocked ground: walk
                    // to the walkable ground next to it, from where the bot is.
                    let spot = config
                        .terrain
                        .nearest(self.zone, chain.gate.0, chain.gate.1, GATE_SNAP_M, 2000)
                        .unwrap_or(chain.gate);
                    if !config.terrain.connected(self.zone, here, spot) {
                        search::gate_event(3);
                        return Choice::No;
                    }
                    search::gate_event(5);
                    Choice::Use(Hop {
                        gate: spot,
                        warp: chain.first,
                        area: self.area,
                        to: to_area.is_none().then_some((target, path)),
                        last: chain.first == chain.last,
                        walk: chain.total,
                    })
                }
            }
        }
    }

    /// The length of walking `legs` from `from` (metres).
    pub(super) fn legs_length(from: (f32, f32), legs: &[Leg]) -> f32 {
        length(from, legs)
    }

    /// Starts the walk to the gate of `hop`; false when it cannot (the plain
    /// route then goes on). The warp happens on arrival (`use_gate`).
    pub(super) fn walk_to_gate(&mut self, config: &Config, now: u64, hop: Hop, town: bool) -> bool {
        let here = self.at();
        if (hop.gate.0 - here.0).hypot(hop.gate.1 - here.1) <= 3.0 {
            self.gate_hop = Some(hop);
            self.use_gate(config, now);
            return true;
        }
        let back = if town {
            config.town_legs(self.zone, here, hop.gate, 12_000)
        } else {
            match config.find_path(self.zone, here, hop.gate, 12_000) {
                Found::Path(p) => {
                    life::Back::Legs(p.into_iter().map(|(x, z)| (x, z, None)).collect())
                }
                Found::Later => life::Back::Later,
                Found::Missing => life::Back::No,
            }
        };
        match back {
            life::Back::Legs(legs) => {
                search::gate_event(11);
                self.set_legs(&legs);
                self.gate_hop = Some(hop);
                self.state = State::Walk;
                self.packet_due = true;
                true
            }
            life::Back::Later => {
                search::gate_event(9);
                self.pause_for(now, config.settings.tick_ms);
                true
            }
            life::Back::No => {
                search::gate_event(10);
                self.gate_off_until = now + OFF_MS;
                false
            }
        }
    }

    /// The gate could not be used, or another follows: plans again (a point target
    /// waits for the plan that asked for it to decide once more).
    fn after_failed_gate(&mut self, config: &Config, now: u64, hop: &Hop) {
        if hop.to.is_none() {
            self.route_path(config, now);
        } else {
            self.pause_for(now, config.settings.tick_ms);
        }
    }

    /// The bot stands at its gate: pays, appears at the destination (the
    /// other bots and players see it leave and arrive, as after a respawn) and
    /// walks on to its spot. Cannot pay or no way on: it walks the plain route.
    pub(super) fn use_gate(&mut self, config: &Config, now: u64) {
        let Some(hop) = self.gate_hop.take() else {
            return;
        };
        search::gate_event(6);
        let w = config.gates.warps[hop.warp].clone();
        let area = &config.areas[hop.area];
        let anchor = {
            let cached = config.route_to_area(hop.area, self.nation);
            cached.last().map_or((area.x, area.z), |&(x, z, _)| (x, z))
        };
        let route = match &hop.to {
            // On the way to the next gate: planned again at the exit.
            _ if !hop.last => Some(Arc::new(Vec::new())),
            Some((_, legs)) => Some(legs.clone()),
            None => match config.gate_route(hop.warp, hop.area, self.nation, anchor) {
                Via::Path(path) => Some(path),
                _ => None,
            },
        };
        let coins = self.nat.as_ref().map_or(0, |n| n.coins);
        let (x, z) = self.at();
        let at_gate = (hop.gate.0 - x).hypot(hop.gate.1 - z) <= AT_GATE_M;
        let (Some(route), true) = (
            route,
            at_gate && affords(coins, w.coins) && self.hp > 0 && self.zone == w.zone,
        ) else {
            search::gate_event(7);
            self.gate_off_until = now + OFF_MS;
            self.after_failed_gate(config, now, &hop);
            return;
        };
        if let Some(nat) = self.nat.as_mut() {
            nat.coins -= w.coins;
        }
        search::gate_event(8);
        // (Town-bound warps at info: a bot should take the town command
        // instead; the usual warps back to a spot at debug.)
        if self.plan != Plan::Hunt {
            tracing::info!(
                bot = self.name,
                plan = ?self.plan,
                from = ?(x.round(), z.round()),
                to = ?(w.x.round(), w.z.round()),
                warp = w.id,
                "natural bot used a travel gate off a hunt"
            );
        }
        tracing::debug!(
            bot = self.name,
            plan = ?self.plan,
            party = ?self.party,
            hp = self.hp,
            max_hp = self.max_hp,
            from = ?(x.round(), z.round()),
            to = ?(w.x.round(), w.z.round()),
            warp = w.id,
            "natural bot used a travel gate"
        );
        self.gate_warps += 1;
        self.gate_coins += u64::from(w.coins);
        self.row_dirty = true;
        // Anywhere inside the destination's radius, as for a player.
        let mut point = (w.x, w.z);
        if w.radius > 0.0 {
            let offset = |rng: &mut Rng| (rng.range(0, 2000) as f32 / 1000.0 - 1.0) * w.radius;
            let candidate = (w.x + offset(&mut self.rng), w.z + offset(&mut self.rng));
            if config.terrain.walkable(w.zone, candidate.0, candidate.1)
                && config.terrain.connected(w.zone, (w.x, w.z), candidate)
            {
                point = candidate;
            }
        }
        self.put(config, metres(point.0), metres(point.1));
        self.respawned = true;
        // Monsters that chased it, and its claims, stay behind.
        self.left_claims = true;
        self.dirty = true;
        if !hop.last {
            self.packet_due = true;
            self.after_failed_gate(config, now, &hop);
            return;
        }
        let mut legs: Vec<Leg> = route.iter().copied().collect();
        if hop.to.is_none() {
            let end = self.area_point(config, anchor);
            if let Found::Path(leg) = config.find_path(self.zone, anchor, end, 20_000) {
                legs.extend(leg.into_iter().map(|(x, z)| (x, z, None)));
            }
        }
        self.walk_tag = search::GATE;
        self.set_legs(&legs);
        self.state = State::Walk;
        self.packet_due = true;
    }
}

/// What a walk of one bot to its area did (tests).
#[cfg(test)]
pub(crate) struct Trip {
    /// Where the bot stood right after the warp, in metres.
    pub warped: Option<(f32, f32)>,
    pub end: (f32, f32),
    /// Where it stood right after planning the trip (the town start after
    /// the town command).
    pub planned_at: (f32, f32),
    pub coins_before: u32,
    pub coins_after: u32,
}

#[cfg(test)]
impl Squad {
    pub(crate) fn gate_warps_for_test(&self, id: u16) -> u32 {
        self.brains[Self::slot(id)].gate_warps
    }

    /// Puts a bot at `from` (metres) and plans its way to `area`; then, if
    /// `interrupt`, a new plan interrupts the walk; then the walk "ends" where
    /// the bot stands (as `go_town` does when the bot is already near town).
    /// Returns whether a gate trip was planned and the warps afterwards.
    pub(crate) fn gate_interrupted_for_test(
        &mut self,
        config: &Config,
        id: u16,
        from: (f32, f32),
        area: usize,
        interrupt: bool,
        now: u64,
    ) -> (bool, u32) {
        let b = &mut self.brains[Self::slot(id)];
        b.area = area;
        b.zone = config.areas[area].zone;
        b.plan = Plan::Hunt;
        b.hp = b.max_hp.max(1);
        b.gate_off_until = 0;
        b.put(config, metres(from.0), metres(from.1));
        b.route_path(config, now);
        let planned = b.gate_hop.is_some();
        if interrupt {
            b.interrupt(now);
        }
        b.arrive(config, now);
        (planned, b.gate_warps)
    }

    pub(crate) fn set_coins_for_test(&mut self, id: u16, coins: u32) {
        if let Some(nat) = self.brains[Self::slot(id)].nat.as_mut() {
            nat.coins = coins;
        }
    }

    /// Puts a bot at `from` (metres), sends it to `area` the way a hunter
    /// outside its area goes, and walks it until it stops.
    pub(crate) fn gate_trip_for_test(
        &mut self,
        config: &Config,
        id: u16,
        from: (f32, f32),
        area: usize,
        now: u64,
    ) -> Trip {
        let b = &mut self.brains[Self::slot(id)];
        let coins_before = b.nat.as_ref().map_or(0, |n| n.coins);
        b.area = area;
        b.zone = config.areas[area].zone;
        b.plan = Plan::Hunt;
        b.hp = b.max_hp.max(1);
        b.gate_off_until = 0;
        b.put(config, metres(from.0), metres(from.1));
        b.route_path(config, now);
        let planned_at = b.at();
        let step = f32::from(b.speed(&config.settings)) * config.settings.tick_ms as f32 / 1000.0;
        let mut warped = None;
        for _ in 0..50_000 {
            if !matches!(b.state, State::Walk) {
                break;
            }
            let before = b.gate_warps;
            if b.walk(config, step) {
                b.arrive(config, now);
            }
            if b.gate_warps != before {
                warped = Some(b.at());
            }
        }
        Trip {
            warped,
            end: b.at(),
            planned_at,
            coins_before,
            coins_after: b.nat.as_ref().map_or(0, |n| n.coins),
        }
    }
}
