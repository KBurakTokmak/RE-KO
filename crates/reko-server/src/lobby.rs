//! Temporary login-to-game association until the v1453 account token is recovered.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::Connection;

struct PendingLogin {
    account: String,
    issued: Instant,
}

pub(crate) struct Lobby {
    pub advertised_ip: Option<std::net::Ipv4Addr>,
    pub sky: Mutex<crate::environment::Sky>,
    pub social: Arc<Mutex<super::social::Hub>>,
    pub merchants: Vec<super::shops::Merchant>,
    pub db: Mutex<Connection>,
    pub rules: super::characters::CreationRules,
    pub bootstrap: super::world_entry::Bootstrap,
    pub chat: tokio::sync::broadcast::Sender<super::chat::Message>,
    pub starters: Option<super::starter::Catalog>,
    pub skills: Option<super::skills::Catalog>,
    pub combat: Option<super::combat::Catalog>,
    pub monsters: Option<std::sync::Arc<super::monsters::World>>,
    pub login_slots: Arc<tokio::sync::Semaphore>,
    /// Scheduled events; never hold while locking `db` or `social`.
    pub events: Mutex<crate::events::Controller>,
    /// Operator gain multipliers; leaf lock, never held across other locks.
    pub rates: Mutex<crate::rates::Rates>,
    /// Active king bonus events; leaf lock.
    pub king: Mutex<crate::king::Bonuses>,
    pending: Mutex<HashMap<IpAddr, Vec<PendingLogin>>>,
    active_accounts: Mutex<HashMap<String, Arc<KickSignal>>>,
    /// Single-use permissions for a native `WIZ_KICKOUT`, issued only after
    /// `LS_LOGIN` verified the password of an account that is already in game.
    kick_tickets: Mutex<Vec<KickTicket>>,
}

struct KickTicket {
    account: String,
    ip: IpAddr,
    issued: Instant,
}

const TICKET_LIFETIME: Duration = Duration::from_secs(60);

/// Wakes a live game connection so it closes (duplicate-login kick).
#[derive(Default)]
pub(crate) struct KickSignal {
    requested: AtomicBool,
    pub notify: tokio::sync::Notify,
}

impl KickSignal {
    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }
}

pub(crate) struct AccountLease<'a> {
    account: String,
    active: &'a Mutex<HashMap<String, Arc<KickSignal>>>,
    signal: Arc<KickSignal>,
}

impl AccountLease<'_> {
    pub fn name(&self) -> &str {
        &self.account
    }

    pub fn signal(&self) -> &Arc<KickSignal> {
        &self.signal
    }
}

impl Drop for AccountLease<'_> {
    fn drop(&mut self) {
        let mut active = self.active.lock().unwrap();
        // A newer lease for the same name must not be released by an old one.
        if active
            .get(&self.account)
            .is_some_and(|signal| Arc::ptr_eq(signal, &self.signal))
        {
            active.remove(&self.account);
        }
    }
}

impl Lobby {
    pub fn new(
        db: Connection,
        rules: super::characters::CreationRules,
        bootstrap: super::world_entry::Bootstrap,
    ) -> rusqlite::Result<Self> {
        super::database::initialize(&db)?;
        let rates = crate::rates::load(&db)?;
        Ok(Self {
            rates: Mutex::new(rates),
            king: Mutex::default(),
            advertised_ip: None,
            sky: Mutex::default(),
            social: Arc::new(Mutex::new(super::social::Hub::default())),
            merchants: Vec::new(),
            db: Mutex::new(db),
            rules,
            bootstrap,
            chat: tokio::sync::broadcast::channel(64).0,
            starters: None,
            skills: None,
            combat: None,
            monsters: None,
            login_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            events: Mutex::default(),
            pending: Mutex::new(HashMap::new()),
            active_accounts: Mutex::new(HashMap::new()),
            kick_tickets: Mutex::new(Vec::new()),
        })
    }

    pub fn record_login(&self, ip: IpAddr, account: &str) -> rusqlite::Result<()> {
        if account.is_empty()
            || account.len() > 32
            || !account
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Ok(());
        }
        let account = account.to_ascii_lowercase();
        super::characters::ensure_account(&self.db.lock().unwrap(), &account)?;
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, entries| {
            entries.retain(|entry| entry.issued.elapsed() < Duration::from_secs(60));
            !entries.is_empty()
        });
        let entries = pending.entry(ip).or_default();
        entries.retain(|entry| entry.account != account);
        if entries.len() < super::MAX_PLAYERS {
            entries.push(PendingLogin {
                account,
                issued: Instant::now(),
            });
        }
        Ok(())
    }

    pub fn claim_login(&self, ip: IpAddr) -> Option<String> {
        let mut entries = self.pending.lock().unwrap().remove(&ip)?;
        entries.retain(|entry| entry.issued.elapsed() < Duration::from_secs(60));
        // TODO(re): Verify game-token binding for simultaneous logins behind one IP.
        if entries.len() == 1 {
            entries.pop().map(|entry| entry.account)
        } else {
            None
        }
    }

    pub fn claim_game_login(&self, ip: IpAddr) -> Option<AccountLease<'_>> {
        let account = self.claim_login(ip)?;
        self.lease_account(ip, &account)
    }

    pub fn lease_account(&self, ip: IpAddr, account: &str) -> Option<AccountLease<'_>> {
        let account = account.to_ascii_lowercase();
        let mut pending = self.pending.lock().unwrap();
        if let Some(entries) = pending.get_mut(&ip) {
            entries.retain(|entry| entry.account != account);
            if entries.is_empty() {
                pending.remove(&ip);
            }
        }
        drop(pending);
        // A ban issued after LS_LOGIN, or a direct WIZ_LOGIN, still gets the
        // existing game login failure (`01 FF`).
        if super::bans::is_banned(&self.db.lock().unwrap(), &account) {
            tracing::info!(%account, "banned account game login refused");
            return None;
        }
        let signal = Arc::new(KickSignal::default());
        match self.active_accounts.lock().unwrap().entry(account.clone()) {
            std::collections::hash_map::Entry::Occupied(_) => {
                tracing::info!(%account, "duplicate game login refused");
                return None;
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(signal.clone());
            }
        }
        Some(AccountLease {
            account,
            active: &self.active_accounts,
            signal,
        })
    }

    pub fn is_in_game(&self, account: &str) -> bool {
        self.active_accounts
            .lock()
            .unwrap()
            .contains_key(&account.to_ascii_lowercase())
    }

    /// Records that this peer proved the account password while the account is
    /// in game, so its client may ask the game server to drop the old session.
    pub fn issue_kick_ticket(&self, ip: IpAddr, account: &str) {
        let account = account.to_ascii_lowercase();
        let mut tickets = self.kick_tickets.lock().unwrap();
        tickets.retain(|t| t.issued.elapsed() < TICKET_LIFETIME);
        tickets.retain(|t| !(t.ip == ip && t.account == account));
        if tickets.len() < 256 {
            tickets.push(KickTicket {
                account,
                ip,
                issued: Instant::now(),
            });
        }
    }

    /// Native `WIZ_KICKOUT`: consumes this peer's ticket and disconnects the
    /// account's live game connection. Returns whether a ticket matched.
    pub fn kick_with_ticket(&self, ip: IpAddr, account: &str) -> bool {
        let account = account.to_ascii_lowercase();
        {
            let mut tickets = self.kick_tickets.lock().unwrap();
            tickets.retain(|t| t.issued.elapsed() < TICKET_LIFETIME);
            let Some(at) = tickets
                .iter()
                .position(|t| t.ip == ip && t.account == account)
            else {
                return false;
            };
            tickets.remove(at);
        }
        self.request_disconnect(&account);
        true
    }

    /// Asks the account's live game connection to save and close.
    pub fn request_disconnect(&self, account: &str) {
        let account = account.to_ascii_lowercase();
        if let Some(signal) = self.active_accounts.lock().unwrap().get(&account) {
            signal.requested.store(true, Ordering::SeqCst);
            // notify_one stores a permit, so a kick during a busy tick is kept.
            signal.notify.notify_one();
        }
    }

    pub fn clear_login(&self, ip: IpAddr) {
        self.pending.lock().unwrap().remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn association_is_single_use_and_rejects_ambiguity_and_expiry() {
        let lobby = Lobby::new(
            Connection::open_in_memory().unwrap(),
            super::super::characters::CreationRules::fixture(),
            super::super::world_entry::Bootstrap { next_level_exp: 50 },
        )
        .unwrap();
        let ip = "127.0.0.1".parse().unwrap();
        lobby.record_login(ip, "ADMIN").unwrap();
        assert_eq!(lobby.claim_login(ip).as_deref(), Some("admin"));
        assert_eq!(lobby.claim_login(ip), None);
        lobby.record_login(ip, "admin").unwrap();
        lobby.record_login(ip, "other").unwrap();
        assert_eq!(lobby.claim_login(ip), None);
        lobby.record_login(ip, "admin").unwrap();
        lobby.pending.lock().unwrap().get_mut(&ip).unwrap()[0].issued =
            Instant::now() - Duration::from_secs(61);
        assert_eq!(lobby.claim_login(ip), None);
    }
}
