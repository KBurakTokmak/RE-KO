//! Path searches off the bot tick: a small pool of worker threads runs the
//! long searches (the terrain is read-only and shared), the bots ask again
//! on a later tick (`Found::Later`) and take the finished path from a cache.
//! Short searches stay on the tick (cheap and budgeted, `hunt_bot.rs`).
//!
//! Also the per-minute walk counters (what the walking natural bots walk
//! for, and how far), grouped here so `hunt_load.rs` only prints them.
use crate::terrain::Terrain;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Nodes one background search may expand: about the whole 2 m grid of a
/// zone, so a connected route is always found.
pub(super) const ASYNC_NODES: usize = 3_000_000;
/// Searches asking for more nodes than this run in the pool.
pub(super) const SYNC_MAX: usize = 4_000;
/// Searches waiting for a worker; more are answered `Later` unqueued.
const MAX_QUEUED: usize = 4_096;
/// Finished and pending searches kept at once.
const MAX_KEPT: usize = 8_192;

/// Zone, the bit patterns of both ends and the node allowance.
pub(super) type Key = (u8, [u32; 4], usize);
type Path = Option<Arc<Vec<(f32, f32)>>>;

pub(super) fn key(zone: u8, a: (f32, f32), b: (f32, f32), cap: usize) -> Key {
    (
        zone,
        [a.0.to_bits(), a.1.to_bits(), b.0.to_bits(), b.1.to_bits()],
        cap,
    )
}

/// The node allowance of a pool search that the caller asked `max_nodes` for:
/// the real long searches get the whole zone grid, the others a bounded
/// multiple (so a close walk cannot turn into a huge detour).
pub(super) fn cap_for(max_nodes: usize, long: bool) -> usize {
    if long {
        ASYNC_NODES
    } else {
        (max_nodes * 8).min(ASYNC_NODES)
    }
}

struct Entry {
    /// `None` while queued or running; the path (or `None` for no way) and
    /// the nodes spent once finished.
    done: Option<(Path, usize)>,
    /// Whether the finished search was counted already.
    counted: bool,
    used: Instant,
}

struct Job {
    key: Key,
    cap: usize,
    zone: u8,
    a: (f32, f32),
    b: (f32, f32),
}

struct Shared {
    queue: Mutex<VecDeque<Job>>,
    wake: Condvar,
    results: Mutex<HashMap<Key, Entry>>,
    stop: AtomicBool,
    terrain: Arc<Terrain>,
}

/// What asking for a search gave.
pub(super) enum Poll {
    /// Finished: the path (`None`: none exists within the allowance), the
    /// nodes spent when this is the first look at the result.
    Done(Path, Option<usize>),
    Pending,
    /// Too many searches queued.
    Full,
}

pub(super) struct Pool {
    shared: Arc<Shared>,
    /// Workers that started; none means searches run on the caller.
    workers: usize,
}

impl Pool {
    /// Starts `threads` workers over the shared terrain.
    pub(super) fn start(terrain: Arc<Terrain>, threads: usize) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            results: Mutex::new(HashMap::new()),
            stop: AtomicBool::new(false),
            terrain,
        });
        let mut workers = 0;
        for n in 0..threads.max(1) {
            let shared = shared.clone();
            match std::thread::Builder::new()
                .name(format!("path-search-{n}"))
                .spawn(move || worker(&shared))
            {
                Ok(_) => workers += 1,
                Err(e) => tracing::warn!("path search worker {n} did not start: {e}"),
            }
        }
        Self { shared, workers }
    }

    /// Whether any worker is running.
    pub(super) fn alive(&self) -> bool {
        self.workers > 0
    }

    /// Worker threads for this machine: all cores but one (the tick and the
    /// network keep one), at least one, at most eight.
    pub(super) fn default_threads() -> usize {
        std::thread::available_parallelism()
            .map_or(2, |n| n.get().saturating_sub(1))
            .clamp(1, 8)
    }

    /// The finished path of a search, or queues it.
    pub(super) fn poll(&self, zone: u8, a: (f32, f32), b: (f32, f32), cap: usize) -> Poll {
        let key = key(zone, a, b, cap);
        let now = Instant::now();
        let mut results = self.shared.results.lock().unwrap();
        if let Some(entry) = results.get_mut(&key) {
            entry.used = now;
            return match &entry.done {
                Some((path, spent)) => {
                    let first = !std::mem::replace(&mut entry.counted, true);
                    Poll::Done(path.clone(), first.then_some(*spent))
                }
                None => Poll::Pending,
            };
        }
        if results.len() >= MAX_KEPT {
            // Finished paths nobody used lately make room, oldest first.
            results.retain(|_, e| {
                e.done.is_none() || now.duration_since(e.used) < Duration::from_secs(10)
            });
            if results.len() >= MAX_KEPT {
                let mut done: Vec<(Key, Instant)> = results
                    .iter()
                    .filter(|(_, e)| e.done.is_some())
                    .map(|(k, e)| (*k, e.used))
                    .collect();
                done.sort_by_key(|&(_, used)| used);
                for (k, _) in done.iter().take(done.len() / 2 + 1) {
                    results.remove(k);
                }
            }
        }
        if self.shared.queue.lock().unwrap().len() >= MAX_QUEUED {
            return Poll::Full;
        }
        results.insert(
            key,
            Entry {
                done: None,
                counted: false,
                used: now,
            },
        );
        drop(results);
        self.shared.queue.lock().unwrap().push_back(Job {
            key,
            cap,
            zone,
            a,
            b,
        });
        self.shared.wake.notify_one();
        Poll::Pending
    }

    /// Drops finished paths nobody asked for within `age` (a bot that changed
    /// plan or zone never takes its result).
    pub(super) fn expire(&self, age: Duration) -> usize {
        let now = Instant::now();
        let mut results = self.shared.results.lock().unwrap();
        let before = results.len();
        results.retain(|_, e| e.done.is_none() || now.duration_since(e.used) < age);
        before - results.len()
    }

    /// Searches queued, running or kept (tests).
    #[cfg(test)]
    pub(super) fn held(&self) -> usize {
        self.shared.results.lock().unwrap().len()
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // Set and notify under the queue lock: a worker between its stop check
        // and its wait cannot miss it.
        let _queue = self.shared.queue.lock().unwrap();
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.wake.notify_all();
    }
}

fn worker(shared: &Shared) {
    loop {
        let job = {
            let mut queue = shared.queue.lock().unwrap();
            loop {
                if shared.stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(job) = queue.pop_front() {
                    break job;
                }
                queue = shared.wake.wait(queue).unwrap();
            }
        };
        // A panicking search must not leave its entry pending forever.
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut spent = 0;
            let path = shared
                .terrain
                .path_counted(job.zone, job.a, job.b, job.cap, &mut spent)
                .map(Arc::new);
            (path, spent)
        }));
        let (path, spent) = found.unwrap_or((None, 0));
        if let Some(entry) = shared.results.lock().unwrap().get_mut(&job.key) {
            entry.done = Some((path, spent));
            entry.used = Instant::now();
        }
    }
}

// ---- Walk counters --------------------------------------------------------

/// What a walk is for (index into the counter arrays).
pub(super) const TO_SPOT: u8 = 1;
pub(super) const WANDER: u8 = 2;
pub(super) const FOLLOW: u8 = 3;
pub(super) const CHASE: u8 = 4;
pub(super) const TOWN: u8 = 5;
pub(super) const TRANSFER: u8 = 6;
pub(super) const LOGOUT: u8 = 7;
pub(super) const PICKUP: u8 = 8;
pub(super) const GATE: u8 = 9;
pub(super) const STALL: u8 = 10;
pub(super) const EDGE: u8 = 11;
pub(super) const KINDS: usize = 12;
pub(super) const KIND_NAMES: [&str; KINDS] = [
    "other", "to_spot", "wander", "follow", "chase", "town", "transfer", "logout", "pickup",
    "gate", "stall", "edge",
];

/// Walks started, and their metres, by purpose (every hunter, all time).
pub(super) static WALKS: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
pub(super) static WALK_M: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

pub(super) fn walk_started(kind: u8, metres: f32) {
    let k = usize::from(kind).min(KINDS - 1);
    WALKS[k].fetch_add(1, Ordering::Relaxed);
    WALK_M[k].fetch_add(metres as u64, Ordering::Relaxed);
}

pub(super) fn walk_snapshot() -> [[u64; KINDS]; 2] {
    let mut out = [[0; KINDS]; 2];
    for k in 0..KINDS {
        out[0][k] = WALKS[k].load(Ordering::Relaxed);
        out[1][k] = WALK_M[k].load(Ordering::Relaxed);
    }
    out
}

/// Gate decisions of natural bots (all time): asked, nothing affordable or
/// offered, estimate too small, no walk from the exit, route too small, used.
pub(super) static GATE_N: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
pub(super) const GATE_NAMES: [&str; 12] = [
    "asked",
    "no_option",
    "small_estimate",
    "no_exit_route",
    "small_route",
    "planned",
    "arrived",
    "arrive_failed",
    "warped",
    "to_gate_later",
    "to_gate_no_way",
    "to_gate_walking",
];

pub(super) fn gate_event(k: usize) {
    GATE_N[k].fetch_add(1, Ordering::Relaxed);
}

/// Town trips of natural bots: the town command, a walk to a field shop NPC,
/// a walk (or gate) to town where the command was not used.
pub(super) static TOWN_N: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

pub(super) fn town_event(k: usize) {
    TOWN_N[k].fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(pool: &Pool, a: (f32, f32), b: (f32, f32), cap: usize) -> Option<usize> {
        for _ in 0..4_000 {
            if let Poll::Done(path, _) = pool.poll(21, a, b, cap) {
                return path.map(|p| p.len());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer from the pool");
    }

    #[test]
    fn a_search_gets_a_bounded_allowance_unless_it_is_a_real_long_one() {
        assert_eq!(cap_for(12_000, false), 96_000);
        assert_eq!(cap_for(20_000, false), 160_000);
        assert_eq!(cap_for(80_000, true), ASYNC_NODES);
        assert_eq!(cap_for(1_000_000, false), 3_000_000);
    }

    #[test]
    fn the_pool_searches_within_the_allowance_of_each_ask() {
        // A wall with a gap: the way round is long.
        let wall: Vec<(f32, f32, f32)> = (0..30)
            .map(|n| (500.0, 5.0 + 10.0 * n as f32, 6.0))
            .collect();
        let terrain = Arc::new(Terrain::flat(21, 257, &wall));
        let pool = Pool::start(terrain, 2);
        assert!(pool.alive());
        let (a, b) = ((400.0, 100.0), (600.0, 100.0));
        // A small allowance runs out on the detour, a large one finds it, and
        // the two asks do not share an answer.
        assert_eq!(wait(&pool, a, b, 500), None);
        assert!(wait(&pool, a, b, 1_000_000).is_some());
        assert_eq!(wait(&pool, a, b, 500), None);
    }
}
