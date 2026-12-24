//! Walkability of the zones server-only bots walk in, from the original
//! client's terrain height map (`.gtd`) and object collision mesh (`.opd`).
//!
//! Formats follow the public Open-KO client source (`N3Terrain::Load`,
//! `N3ShapeMgr::LoadCollisionData`): both files start with a length-prefixed
//! name and a version integer; the height map then holds a tile count and
//! `count * count` records of `f32 height + u32 packed tile data` on 4 m tiles
//! (x major); the object file holds `f32 width, f32 length, i32 faces` and
//! `faces * 3` world-space vertices in metres. The zone's files come from the
//! client's zone table (`Data/Zones.tbl`, id * 10).
//!
//! The grid has 2 m cells. A cell is blocked by a slope too steep to climb,
//! or by collision faces that obstruct a 2 m tall walker (walls, raised
//! platforms). Faces far above the ground do not block but mark the cell as
//! covered (roof, awning, bridge underside). Walkable cells are labelled by
//! connected region so reachability is a lookup. A missing file leaves the
//! zone without data: callers fall back to straight lines.
use reko_assets::{CellValue, Table};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    path::Path,
};

/// Cell edge in metres.
pub(crate) const CELL: f32 = 2.0;
/// Terrain tile edge in metres.
const TILE: f32 = 4.0;
/// Highest climbable step between neighbouring cell centres (metres).
const MAX_STEP: f32 = 2.0;
/// A walker's body: faces between these heights above the ground obstruct it.
const BODY_LOW: f32 = 0.45;
const BODY_HIGH: f32 = 2.1;

const BLOCKED: u8 = 1;
const COVERED: u8 = 2;

struct ZoneMap {
    /// Edge length in cells.
    cells: usize,
    /// Terrain height tiles per edge.
    tiles: usize,
    heights: Vec<f32>,
    /// Ground height at each cell centre.
    ground: Vec<f32>,
    /// Height of the cells of a bridge or ramp above the ground (`raise_way`).
    raised: HashMap<usize, f32>,
    flags: Vec<u8>,
    /// Connected-region label of walkable cells (0 = blocked).
    region: Vec<u32>,
    /// Size of each region (index = label).
    region_size: Vec<u32>,
}

pub(crate) struct Terrain {
    zones: HashMap<u8, ZoneMap>,
}

/// File stem of a zone from the client's zone table.
fn zone_stem(table: &Table, zone: u8) -> Option<String> {
    let row = table
        .rows
        .iter()
        .find(|r| crate::combat::integer(r, 0) == i32::from(zone) * 10)?;
    let Some(CellValue::String(path)) = row.get(1) else {
        return None;
    };
    let path = path.replace('\\', "/");
    let name = path.rsplit('/').next()?;
    Some(
        name.rsplit_once('.')
            .map_or(name, |(stem, _)| stem)
            .to_owned(),
    )
}

fn read_f32(bytes: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Height tiles and their count per edge.
fn parse_heights(bytes: &[u8]) -> Option<(usize, Vec<f32>)> {
    let name = read_u32(bytes, 0)? as usize;
    let head = 4usize.checked_add(name)?;
    let version = read_u32(bytes, head)?;
    let tiles = read_u32(bytes, head + 4)? as usize;
    let start = head + 8;
    if version != 0 || !(2..=4100).contains(&tiles) {
        return None;
    }
    let end = start.checked_add(tiles.checked_mul(tiles)?.checked_mul(8)?)?;
    if bytes.len() < end {
        return None;
    }
    let heights: Vec<f32> = bytes[start..end]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    heights
        .iter()
        .all(|h| h.is_finite())
        .then_some((tiles, heights))
}

/// World-space collision triangles.
fn parse_faces(bytes: &[u8]) -> Option<Vec<[[f32; 3]; 3]>> {
    let name = read_u32(bytes, 0)? as usize;
    let head = 4usize.checked_add(name)?;
    let version = read_u32(bytes, head)?;
    let width = read_f32(bytes, head + 4)?;
    let length = read_f32(bytes, head + 8)?;
    let count = read_u32(bytes, head + 12)? as usize;
    let start = head + 16;
    if version != 0
        || !(width > 0.0 && width <= 16_400.0 && length > 0.0 && length <= 16_400.0)
        || bytes.len() < start.checked_add(count.checked_mul(36)?)?
    {
        return None;
    }
    let raw = &bytes[start..start + count * 36];
    let mut faces = Vec::with_capacity(count);
    for chunk in raw.as_chunks::<36>().0 {
        let mut face = [[0f32; 3]; 3];
        for (i, value) in chunk.as_chunks::<4>().0.iter().enumerate() {
            face[i / 3][i % 3] = f32::from_le_bytes([value[0], value[1], value[2], value[3]]);
        }
        if face.iter().flatten().all(|v| v.is_finite()) {
            faces.push(face);
        }
    }
    Some(faces)
}

impl ZoneMap {
    fn height_at(&self, x: f32, z: f32) -> f32 {
        let top = (self.tiles - 1) as f32;
        let fx = (x / TILE).clamp(0.0, top);
        let fz = (z / TILE).clamp(0.0, top);
        let ix = (fx.floor() as usize).min(self.tiles - 2);
        let iz = (fz.floor() as usize).min(self.tiles - 2);
        let (tx, tz) = (fx - ix as f32, fz - iz as f32);
        let h = |gx: usize, gz: usize| self.heights[gx * self.tiles + gz];
        let h0 = h(ix, iz) + (h(ix, iz + 1) - h(ix, iz)) * tz;
        let h1 = h(ix + 1, iz) + (h(ix + 1, iz + 1) - h(ix + 1, iz)) * tz;
        h0 + (h1 - h0) * tx
    }

    fn index(&self, x: f32, z: f32) -> Option<usize> {
        if x < 0.0 || z < 0.0 {
            return None;
        }
        let (cx, cz) = ((x / CELL) as usize, (z / CELL) as usize);
        (cx < self.cells && cz < self.cells).then_some(cx * self.cells + cz)
    }

    fn build(tiles: usize, heights: Vec<f32>, faces: &[[[f32; 3]; 3]]) -> Self {
        let cells = (tiles - 1) * TILE as usize / CELL as usize;
        let mut map = Self {
            cells,
            tiles,
            heights,
            ground: Vec::new(),
            raised: HashMap::new(),
            flags: vec![0; cells * cells],
            region: Vec::new(),
            region_size: Vec::new(),
        };
        map.ground = (0..cells * cells)
            .map(|i| {
                let (cx, cz) = (i / cells, i % cells);
                map.height_at((cx as f32 + 0.5) * CELL, (cz as f32 + 0.5) * CELL)
            })
            .collect();
        // Slopes: a cell is blocked when a neighbour is too much higher or lower.
        for cx in 0..cells {
            for cz in 0..cells {
                let here = map.ground[cx * cells + cz];
                let steep = [(1i32, 0i32), (0, 1), (-1, 0), (0, -1)]
                    .iter()
                    .any(|(dx, dz)| {
                        let (nx, nz) = (cx as i32 + dx, cz as i32 + dz);
                        nx >= 0
                            && nz >= 0
                            && (nx as usize) < cells
                            && (nz as usize) < cells
                            && (map.ground[nx as usize * cells + nz as usize] - here).abs()
                                > MAX_STEP
                    });
                if steep {
                    map.flags[cx * cells + cz] |= BLOCKED;
                }
            }
        }
        for face in faces {
            map.rasterize(face);
        }
        map.label();
        map
    }

    fn rasterize(&mut self, face: &[[f32; 3]; 3]) {
        let [a, b, c] = *face;
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let normal = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        if length < 1e-6 {
            return;
        }
        let flat = (normal[1] / length).abs() >= 0.7;
        let (y_min, y_max) = (a[1].min(b[1]).min(c[1]), a[1].max(b[1]).max(c[1]));
        // Faces taller than this are full-height curtains (border walls).
        let curtain = y_max - y_min > 60.0;
        let edge = |p: [f32; 3], q: [f32; 3]| {
            ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
        };
        if !curtain {
            // Faces that cannot reach body height above the ground under them
            // need no sampling: compare with the tile heights below the face.
            let (x0, x1) = (a[0].min(b[0]).min(c[0]), a[0].max(b[0]).max(c[0]));
            let (z0, z1) = (a[2].min(b[2]).min(c[2]), a[2].max(b[2]).max(c[2]));
            let (lo, hi) = self.ground_range(x0, x1, z0, z1);
            if y_max < lo + BODY_LOW || (!flat && y_min > hi + BODY_HIGH) {
                return;
            }
        }
        // Start from the vertex opposite the longest edge: the two edges that
        // leave it are the short ones, so a sliver is not oversampled.
        let (ab, bc, ca) = (edge(a, b), edge(b, c), edge(c, a));
        let [a, b, c] = if bc >= ab && bc >= ca {
            [a, b, c]
        } else if ca >= ab {
            [b, c, a]
        } else {
            [c, a, b]
        };
        // A curtain blocks every height, so only its footprint matters.
        let reach = |p: [f32; 3], q: [f32; 3]| {
            if curtain {
                (p[0] - q[0]).hypot(p[2] - q[2])
            } else {
                edge(p, q)
            }
        };
        let n1 = ((reach(a, b) / 0.7).ceil() as usize).clamp(1, 3_000);
        let n2 = ((reach(a, c) / 0.7).ceil() as usize).clamp(1, 3_000);
        // Sample spacing is at most 0.7 m in 3D, so a thin wall leaves no gap.
        for i in 0..=n1 {
            for j in 0..=n2 {
                let (s, t) = (i as f32 / n1 as f32, j as f32 / n2 as f32);
                if s + t > 1.0 {
                    break;
                }
                let r = 1.0 - s - t;
                let x = a[0] * r + b[0] * s + c[0] * t;
                let z = a[2] * r + b[2] * s + c[2] * t;
                let Some(cell) = self.index(x, z) else {
                    continue;
                };
                let ground = self.ground[cell];
                let y = a[1] * r + b[1] * s + c[1] * t;
                let above = y - ground;
                if curtain {
                    self.flags[cell] |= BLOCKED;
                } else if flat && above > BODY_HIGH {
                    self.flags[cell] |= COVERED;
                } else if above > BODY_LOW && above < BODY_HIGH {
                    self.flags[cell] |= BLOCKED;
                }
            }
        }
    }

    /// Lowest and highest terrain height under a box (metres), from the tile
    /// corners one tile beyond it.
    fn ground_range(&self, x0: f32, x1: f32, z0: f32, z1: f32) -> (f32, f32) {
        let top = self.tiles - 1;
        let tile = |v: f32, up: bool| -> usize {
            let t = v / TILE;
            let t = if up { t.ceil() } else { t.floor() };
            (t.max(0.0) as usize).min(top)
        };
        let (ix0, ix1) = (tile(x0, false), tile(x1, true));
        let (iz0, iz1) = (tile(z0, false), tile(z1, true));
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for ix in ix0..=ix1 {
            for iz in iz0..=iz1 {
                let h = self.heights[ix * self.tiles + iz];
                lo = lo.min(h);
                hi = hi.max(h);
            }
        }
        (lo, hi)
    }

    fn walkable_cell(&self, cell: usize) -> bool {
        self.flags[cell] & BLOCKED == 0
    }

    /// Labels connected walkable cells (8-neighbour, no corner cutting).
    fn label(&mut self) {
        let n = self.cells;
        self.region = vec![0; n * n];
        self.region_size = vec![0];
        let mut stack = Vec::new();
        for start in 0..n * n {
            if self.region[start] != 0 || !self.walkable_cell(start) {
                continue;
            }
            let label = self.region_size.len() as u32;
            let mut size = 0;
            self.region[start] = label;
            stack.push(start);
            while let Some(cell) = stack.pop() {
                size += 1;
                let (list, count) = self.neighbours(cell);
                for &next in &list[..count] {
                    if self.region[next] == 0 {
                        self.region[next] = label;
                        stack.push(next);
                    }
                }
            }
            self.region_size.push(size);
        }
    }

    /// Walkable neighbours reachable in one step (up to eight).
    fn neighbours(&self, cell: usize) -> ([usize; 8], usize) {
        let n = self.cells;
        let (cx, cz) = (cell / n, cell % n);
        let mut out = [0usize; 8];
        let mut count = 0;
        for dx in 0..3usize {
            for dz in 0..3usize {
                if dx == 1 && dz == 1 {
                    continue;
                }
                // Offsets are stored shifted by one to stay unsigned.
                if (cx == 0 && dx == 0)
                    || (cz == 0 && dz == 0)
                    || (cx + 1 >= n && dx == 2)
                    || (cz + 1 >= n && dz == 2)
                {
                    continue;
                }
                let (nx, nz) = (cx + dx - 1, cz + dz - 1);
                let next = nx * n + nz;
                if !self.walkable_cell(next)
                    || (self.ground[next] - self.ground[cell]).abs() > MAX_STEP
                {
                    continue;
                }
                if dx != 1
                    && dz != 1
                    && (!self.walkable_cell(nx * n + cz) || !self.walkable_cell(cx * n + nz))
                {
                    continue;
                }
                out[count] = next;
                count += 1;
            }
        }
        (out, count)
    }
}

impl Terrain {
    /// Loads the given zones from the client directory. Zones whose files are
    /// missing or unreadable are left out with a warning.
    pub(crate) fn load(game: &Path, zones: &[u8]) -> Self {
        let table = std::fs::read(game.join("Data/Zones.tbl"))
            .ok()
            .and_then(|bytes| Table::from_encrypted_bytes(&bytes).ok());
        let mut maps = HashMap::new();
        let table = table.as_ref();
        // Zones build on their own threads: the collision raster dominates.
        let loaded: Vec<(u8, Option<String>, Option<ZoneMap>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = zones
                .iter()
                .map(|&zone| {
                    scope.spawn(move || {
                        let stem = table.and_then(|t| zone_stem(t, zone));
                        let map = stem.as_deref().and_then(|stem| Self::load_zone(game, stem));
                        (zone, stem, map)
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        for (zone, stem, map) in loaded {
            match (stem, map) {
                (None, _) => tracing::warn!(zone, "terrain: zone is not in the client zone table"),
                (Some(_), Some(map)) => {
                    maps.insert(zone, map);
                }
                (Some(stem), None) => {
                    tracing::warn!(zone, stem, "terrain: height or collision file unreadable");
                }
            }
        }
        Self { zones: maps }
    }

    fn load_zone(game: &Path, stem: &str) -> Option<ZoneMap> {
        let find = |extension: &str| {
            std::fs::read_dir(game.join("Zones"))
                .ok()?
                .flatten()
                .find(|e| {
                    let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                    name == format!("{}.{extension}", stem.to_ascii_lowercase())
                })
                .map(|e| e.path())
        };
        let (tiles, heights) = parse_heights(&std::fs::read(find("gtd")?).ok()?)?;
        let faces = find("opd")
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| parse_faces(&bytes))
            .unwrap_or_default();
        Some(ZoneMap::build(tiles, heights, &faces))
    }

    /// Opens a narrow way the two-metre cells do not show, such as a gap
    /// between two walls: the cells along the line (metres) become walkable.
    pub(crate) fn open_way(&mut self, zone: u8, line: &[(f32, f32)]) {
        let Some(map) = self.zones.get_mut(&zone) else {
            return;
        };
        for leg in line.windows(2) {
            let (a, b) = (leg[0], leg[1]);
            let steps = ((b.0 - a.0).hypot(b.1 - a.1) / 0.25).ceil().max(1.0) as usize;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                if let Some(cell) = map.index(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t) {
                    map.flags[cell] &= !BLOCKED;
                }
            }
        }
        map.label();
    }

    /// Lays a bridge or ramp of the collision mesh over the ground: a way three
    /// cells wide along the line (x, z and height in metres). What lies below
    /// it is no longer part of the walk map.
    pub(crate) fn raise_way(&mut self, zone: u8, line: &[(f32, f32, f32)]) {
        let Some(map) = self.zones.get_mut(&zone) else {
            return;
        };
        // (The height of a cell is that of the nearest point of the line.)
        let mut cells: HashMap<usize, (f32, f32)> = HashMap::new();
        for leg in line.windows(2) {
            let (a, b) = (leg[0], leg[1]);
            let steps = ((b.0 - a.0).hypot(b.1 - a.1) / 0.25).ceil().max(1.0) as usize;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let (x, z) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
                    let (px, pz) = (x + dx as f32 * 1.5, z + dz as f32 * 1.5);
                    let Some(cell) = map.index(px, pz) else {
                        continue;
                    };
                    let centre = (
                        ((px / CELL).floor() + 0.5) * CELL,
                        ((pz / CELL).floor() + 0.5) * CELL,
                    );
                    let off = (centre.0 - x).hypot(centre.1 - z);
                    let known = cells.entry(cell).or_insert((off, a.2 + (b.2 - a.2) * t));
                    if off < known.0 {
                        *known = (off, a.2 + (b.2 - a.2) * t);
                    }
                }
            }
        }
        for (cell, (_, height)) in cells {
            if height > map.ground[cell] + BODY_LOW {
                map.ground[cell] = height;
                map.raised.insert(cell, height);
            }
            map.flags[cell] &= !BLOCKED;
        }
        map.label();
    }

    /// A flat test zone of `tiles` height tiles per edge with the given
    /// squares (x, z, half-width in metres) blocked.
    #[cfg(test)]
    pub(crate) fn flat(zone: u8, tiles: usize, blocked: &[(f32, f32, f32)]) -> Self {
        let mut map = ZoneMap::build(tiles, vec![10.0; tiles * tiles], &[]);
        for &(x, z, half) in blocked {
            for cx in 0..map.cells {
                for cz in 0..map.cells {
                    let (px, pz) = ((cx as f32 + 0.5) * CELL, (cz as f32 + 0.5) * CELL);
                    if (px - x).abs() <= half && (pz - z).abs() <= half {
                        map.flags[cx * map.cells + cz] |= BLOCKED;
                    }
                }
            }
        }
        map.label();
        Self {
            zones: HashMap::from([(zone, map)]),
        }
    }

    pub(crate) fn empty() -> Self {
        Self {
            zones: HashMap::new(),
        }
    }

    pub(crate) fn has_zone(&self, zone: u8) -> bool {
        self.zones.contains_key(&zone)
    }

    /// Ground height in metres.
    pub(crate) fn height(&self, zone: u8, x: f32, z: f32) -> Option<f32> {
        let map = self.zones.get(&zone)?;
        let raised = map.index(x, z).and_then(|cell| map.raised.get(&cell));
        Some(raised.copied().unwrap_or_else(|| map.height_at(x, z)))
    }

    /// Whether a walker can stand there (true for zones without data).
    pub(crate) fn walkable(&self, zone: u8, x: f32, z: f32) -> bool {
        match self.zones.get(&zone) {
            None => true,
            Some(map) => map.index(x, z).is_some_and(|i| map.walkable_cell(i)),
        }
    }

    #[cfg(test)]
    /// Whether collision faces cover the spot from above (roof, awning).
    pub(crate) fn covered(&self, zone: u8, x: f32, z: f32) -> bool {
        self.zones
            .get(&zone)
            .and_then(|m| m.index(x, z).map(|i| m.flags[i] & COVERED != 0))
            .unwrap_or(false)
    }

    /// Whether the point and every sampled point within `radius` metres of it
    /// are walkable (clear of walls, columns and the zone edge).
    pub(crate) fn open_around(&self, zone: u8, x: f32, z: f32, radius: f32) -> bool {
        if !self.walkable(zone, x, z) {
            return false;
        }
        let rings = (radius / 1.0).ceil() as u32;
        (1..=rings).all(|ring| {
            let r = radius * ring as f32 / rings as f32;
            (0..16).all(|k| {
                let a = k as f32 * std::f32::consts::TAU / 16.0;
                self.walkable(zone, x + r * a.cos(), z + r * a.sin())
            })
        })
    }

    /// Whether both points are walkable and in the same connected region.
    pub(crate) fn connected(&self, zone: u8, a: (f32, f32), b: (f32, f32)) -> bool {
        let Some(map) = self.zones.get(&zone) else {
            return true;
        };
        match (map.index(a.0, a.1), map.index(b.0, b.1)) {
            (Some(i), Some(j)) => map.region[i] != 0 && map.region[i] == map.region[j],
            _ => false,
        }
    }

    /// Straight walk between two points over walkable cells.
    pub(crate) fn clear(&self, zone: u8, a: (f32, f32), b: (f32, f32)) -> bool {
        let Some(map) = self.zones.get(&zone) else {
            return true;
        };
        // Supercover: every cell the segment touches, corners included, so a
        // line cannot clip a blocked cell between two samples.
        if a.0 < 0.0 || a.1 < 0.0 || b.0 < 0.0 || b.1 < 0.0 {
            return false;
        }
        let (dx, dz) = (b.0 - a.0, b.1 - a.1);
        let (mut cx, mut cz) = ((a.0 / CELL) as i64, (a.1 / CELL) as i64);
        let (ex, ez) = ((b.0 / CELL) as i64, (b.1 / CELL) as i64);
        let (sx, sz) = (if dx > 0.0 { 1 } else { -1 }, if dz > 0.0 { 1 } else { -1 });
        let next = |c: i64, s: i64| ((c + i64::from(s > 0)) as f32) * CELL;
        let mut tx = if dx == 0.0 {
            f32::INFINITY
        } else {
            (next(cx, sx) - a.0) / dx
        };
        let mut tz = if dz == 0.0 {
            f32::INFINITY
        } else {
            (next(cz, sz) - a.1) / dz
        };
        let (ddx, ddz) = (
            if dx == 0.0 {
                f32::INFINITY
            } else {
                CELL / dx.abs()
            },
            if dz == 0.0 {
                f32::INFINITY
            } else {
                CELL / dz.abs()
            },
        );
        let cell_at = |x: i64, z: i64| -> Option<usize> {
            (x >= 0 && z >= 0 && (x as usize) < map.cells && (z as usize) < map.cells)
                .then(|| x as usize * map.cells + z as usize)
        };
        let mut last: Option<usize> = None;
        let mut guard = 0;
        loop {
            let Some(cell) = cell_at(cx, cz) else {
                return false;
            };
            if !map.walkable_cell(cell) {
                return false;
            }
            if let Some(previous) = last
                && previous != cell
                && (map.ground[cell] - map.ground[previous]).abs() > MAX_STEP
            {
                return false;
            }
            last = Some(cell);
            if (cx, cz) == (ex, ez) {
                return true;
            }
            guard += 1;
            if guard > 100_000 {
                return false;
            }
            let corner = (tx - tz).abs() < 1e-6;
            if corner {
                // The line passes through a corner: both side cells count.
                for (x, z) in [(cx + sx, cz), (cx, cz + sz)] {
                    if !cell_at(x, z).is_some_and(|c| map.walkable_cell(c)) {
                        return false;
                    }
                }
                cx += sx;
                cz += sz;
                tx += ddx;
                tz += ddz;
            } else if tx < tz {
                cx += sx;
                tx += ddx;
            } else {
                cz += sz;
                tz += ddz;
            }
            if tx > 1.0 + 1e-4 && tz > 1.0 + 1e-4 && (cx, cz) != (ex, ez) {
                // Rounding left the end cell: finish there.
                cx = ex;
                cz = ez;
            }
        }
    }

    /// The closest walkable point to `(x, z)` within `radius` metres that is in a
    /// region of at least `min_cells` cells, searching in growing rings.
    pub(crate) fn nearest(
        &self,
        zone: u8,
        x: f32,
        z: f32,
        radius: f32,
        min_cells: u32,
    ) -> Option<(f32, f32)> {
        let Some(map) = self.zones.get(&zone) else {
            return Some((x, z));
        };
        let rings = (radius / CELL).ceil() as i32;
        let (cx, cz) = ((x / CELL) as i32, (z / CELL) as i32);
        let mut best: Option<(f32, (f32, f32))> = None;
        for ring in 0..=rings {
            for dx in -ring..=ring {
                for dz in -ring..=ring {
                    if dx.abs().max(dz.abs()) != ring {
                        continue;
                    }
                    let (nx, nz) = (cx + dx, cz + dz);
                    if nx < 0 || nz < 0 {
                        continue;
                    }
                    let (px, pz) = ((nx as f32 + 0.5) * CELL, (nz as f32 + 0.5) * CELL);
                    let Some(cell) = map.index(px, pz) else {
                        continue;
                    };
                    if map.region[cell] != 0
                        && map.region_size[map.region[cell] as usize] >= min_cells
                    {
                        let d = (px - x).hypot(pz - z);
                        if d <= radius && best.is_none_or(|(bd, _)| d < bd) {
                            best = Some((d, (px, pz)));
                        }
                    }
                }
            }
            if best.is_some_and(|(d, _)| d <= ring as f32 * CELL) {
                break;
            }
        }
        best.map(|(_, p)| p)
    }

    /// A* over walkable cells from `a` to `b`, string-pulled into waypoints
    /// (excluding `a`, including `b`). Gives up after `max_nodes` expansions.
    /// A zone without data returns the straight leg.
    pub(crate) fn path(
        &self,
        zone: u8,
        a: (f32, f32),
        b: (f32, f32),
        max_nodes: usize,
    ) -> Option<Vec<(f32, f32)>> {
        self.path_counted(zone, a, b, max_nodes, &mut 0)
    }

    /// Like `path`, adding the nodes it expanded to `spent`.
    pub(crate) fn path_counted(
        &self,
        zone: u8,
        a: (f32, f32),
        b: (f32, f32),
        max_nodes: usize,
        spent: &mut usize,
    ) -> Option<Vec<(f32, f32)>> {
        let Some(map) = self.zones.get(&zone) else {
            return Some(vec![b]);
        };
        if self.clear(zone, a, b) {
            return Some(vec![b]);
        }
        let (start, goal) = (map.index(a.0, a.1)?, map.index(b.0, b.1)?);
        if map.region[start] == 0 || map.region[start] != map.region[goal] {
            return None;
        }
        let n = map.cells;
        let centre = |cell: usize| {
            (
                ((cell / n) as f32 + 0.5) * CELL,
                ((cell % n) as f32 + 0.5) * CELL,
            )
        };
        let goal_at = centre(goal);
        let heuristic = |cell: usize| {
            let c = centre(cell);
            (c.0 - goal_at.0).hypot(c.1 - goal_at.1)
        };
        let mut best: HashMap<usize, f32> = HashMap::new();
        let mut parent: HashMap<usize, usize> = HashMap::new();
        let mut open = BinaryHeap::new();
        best.insert(start, 0.0);
        open.push(Reverse((OrdF32(heuristic(start)), start)));
        let base = *spent;
        while let Some(Reverse((_, cell))) = open.pop() {
            if cell == goal {
                let mut cells = vec![cell];
                let mut at = cell;
                while let Some(&p) = parent.get(&at) {
                    cells.push(p);
                    at = p;
                }
                cells.reverse();
                let mut points: Vec<(f32, f32)> = cells.iter().map(|&c| centre(c)).collect();
                points[0] = a;
                *points.last_mut()? = b;
                return Some(self.pull(zone, &points));
            }
            *spent += 1;
            if *spent - base > max_nodes {
                return None;
            }
            let cost = best[&cell];
            let here = centre(cell);
            let (list, count) = map.neighbours(cell);
            for &next in &list[..count] {
                let there = centre(next);
                let step = cost + (here.0 - there.0).hypot(here.1 - there.1);
                if best.get(&next).is_none_or(|&known| step < known) {
                    best.insert(next, step);
                    parent.insert(next, cell);
                    open.push(Reverse((OrdF32(step + heuristic(next)), next)));
                }
            }
        }
        None
    }

    /// Drops waypoints a straight clear line can skip.
    fn pull(&self, zone: u8, points: &[(f32, f32)]) -> Vec<(f32, f32)> {
        let mut out = Vec::new();
        let mut anchor = 0;
        while anchor + 1 < points.len() {
            let mut far = anchor + 1;
            for candidate in (anchor + 1..points.len()).rev() {
                if self.clear(zone, points[anchor], points[candidate]) {
                    far = candidate;
                    break;
                }
            }
            out.push(points[far]);
            anchor = far;
        }
        out
    }
}

#[derive(PartialEq, Clone, Copy)]
struct OrdF32(f32);
impl Eq for OrdF32 {}
impl PartialOrd for OrdF32 {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for OrdF32 {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[cfg(test)]
#[path = "terrain_tests.rs"]
pub(crate) mod tests;
