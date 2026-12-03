use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use tokio_rustls::TlsAcceptor;

use crate::config::Config;
use crate::queue::Queue;
use crate::settings::{Prefs, Settings};
use crate::spam::Bayes;
use crate::store::{Store, UserRecord};
use crate::{Res, auth, dns, tls, util};

#[derive(Default)]
pub struct Stats {
    pub connections: AtomicU64,
    pub received: AtomicU64,
    pub delivered: AtomicU64,
    pub sent: AtomicU64,
    pub bounced: AtomicU64,
    pub rejected: AtomicU64,
    pub spam: AtomicU64,
}

impl Stats {
    pub fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> serde_json::Value {
        let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
        serde_json::json!({
            "connections": g(&self.connections),
            "received": g(&self.received),
            "delivered": g(&self.delivered),
            "sent": g(&self.sent),
            "bounced": g(&self.bounced),
            "rejected": g(&self.rejected),
            "spam": g(&self.spam),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Local(String),
    Remote(String),
}

pub enum Resolve {
    Targets(Vec<Target>),
    Foreign,
    Unknown,
    TempFail(String),
}

struct Session {
    address: String,
    expires: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TokenRecord {
    pub id: String,
    pub address: String,
    pub name: String,
    pub created: i64,
}

pub struct App {
    pub cfg: Config,
    pub store: Store,
    settings: RwLock<Settings>,
    pub queue: Queue,
    pub stats: Stats,
    pub started: i64,
    pub tls: Option<TlsAcceptor>,
    pub dns: SocketAddr,
    pub bayes: Bayes,
    sessions: Mutex<HashMap<String, Session>>,
    setup_code: Mutex<Option<String>>,
    failures: Mutex<HashMap<IpAddr, (u32, i64)>>,
    changes: Mutex<HashMap<String, u64>>,
    pub changed: tokio::sync::Notify,
    pub update: Mutex<crate::update::State>,
    /// Fired after an update has replaced the binary.
    pub restart: tokio::sync::Notify,
}

const SESSION_DAYS: i64 = 30;
const HANDOVER: &str = "session-handover";

pub async fn hash_blocking(password: String) -> Res<String> {
    tokio::task::spawn_blocking(move || auth::hash(&password)).await?
}

impl App {
    pub async fn new(cfg: Config) -> Res<Arc<App>> {
        let store = Store::from_config(&cfg.storage).await?;
        let settings = match store.kv_json::<Settings>("settings").await? {
            Some(mut s) => {
                s.normalize();
                s
            }
            None => {
                let s = Settings::seed(&cfg);
                store.kv_put_json("settings", &s).await?;
                s
            }
        };
        let tls = match &cfg.tls {
            Some(t) => Some(TlsAcceptor::from(tls::server_config(&t.cert, &t.key)?)),
            None => None,
        };
        let queue = Queue::open(&cfg.relay.queue_dir).await?;
        let bayes = Bayes::load(&store).await;
        let dns = dns::resolver(cfg.relay.dns.as_deref());
        let app = Arc::new(App {
            cfg,
            store,
            settings: RwLock::new(settings),
            queue,
            stats: Stats::default(),
            started: util::now(),
            tls,
            dns,
            bayes,
            sessions: Mutex::new(HashMap::new()),
            setup_code: Mutex::new(None),
            failures: Mutex::new(HashMap::new()),
            changes: Mutex::new(HashMap::new()),
            changed: tokio::sync::Notify::new(),
            update: Mutex::new(Default::default()),
            restart: tokio::sync::Notify::new(),
        });
        app.seed_admin().await?;
        if let Err(e) = app.take_sessions().await {
            crate::warn!("sessions from before the restart: {e}");
        }
        if app.needs_setup().await? {
            *app.setup_code.lock().unwrap() = Some(auth::token(3).to_uppercase());
        }
        Ok(app)
    }

    async fn seed_admin(&self) -> Res<()> {
        let (Some(email), Some(pw)) = (&self.cfg.seed.admin_email, &self.cfg.seed.admin_password) else { return Ok(()) };
        let email = email.trim().to_ascii_lowercase();
        if !util::valid_address(&email) || self.store.get_user(&email).await?.is_some() {
            return Ok(());
        }
        let hash = hash_blocking(pw.clone()).await?;
        self.store
            .put_user(&UserRecord {
                address: email.clone(),
                hash,
                name: String::new(),
                admin: true,
                disabled: false,
                created: util::now(),
                ..Default::default()
            })
            .await?;
        let mut s = self.settings();
        let domain = util::domain_of(&email).to_string();
        if !s.is_local_domain(&domain) {
            s.domains.push(domain);
            self.save_settings(s).await?;
        }
        crate::info!("created admin account {email}");
        Ok(())
    }

    /// Wakes browsers waiting on `/api/mailbox/wait` for this mailbox.
    pub fn mailbox_changed(&self, mailbox: &str) {
        *self.changes.lock().unwrap().entry(mailbox.to_string()).or_insert(0) += 1;
        self.changed.notify_waiters();
    }

    pub fn mailbox_version(&self, mailbox: &str) -> u64 {
        self.changes.lock().unwrap().get(mailbox).copied().unwrap_or(0)
    }

    pub async fn needs_setup(&self) -> Res<bool> {
        Ok(!self.store.users().await?.iter().any(|u| u.admin))
    }

    pub fn setup_code(&self) -> Option<String> {
        self.setup_code.lock().unwrap().clone()
    }

    pub fn finish_setup(&self) {
        *self.setup_code.lock().unwrap() = None;
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    pub async fn save_settings(&self, mut s: Settings) -> Res<()> {
        s.normalize();
        s.validate()?;
        self.store.kv_put_json("settings", &s).await?;
        *self.settings.write().unwrap() = s;
        Ok(())
    }

    pub async fn resolve(&self, addr: &str) -> Resolve {
        let addr = addr.trim().to_ascii_lowercase();
        let s = self.settings();
        let domain = util::domain_of(&addr).to_string();
        if !s.is_local_domain(&domain) {
            return Resolve::Foreign;
        }
        let to_targets = |v: &str| -> Vec<Target> {
            v.split(',')
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| util::valid_address(t))
                .map(|t| if s.is_local_domain(util::domain_of(&t)) { Target::Local(t) } else { Target::Remote(t) })
                .collect()
        };
        if let Some(v) = s.aliases.get(&addr) {
            return Resolve::Targets(to_targets(v));
        }
        match self.store.get_user(&addr).await {
            Ok(Some(u)) if !u.disabled => return Resolve::Targets(vec![Target::Local(addr)]),
            Ok(_) => {}
            Err(e) => return Resolve::TempFail(e.to_string()),
        }
        if let Some(v) = s.aliases.get(&format!("@{domain}")) {
            return Resolve::Targets(to_targets(v));
        }
        let local = addr.split('@').next().unwrap_or("");
        if matches!(local, "postmaster" | "abuse") {
            if let Ok(users) = self.store.users().await {
                if let Some(admin) = users.iter().find(|u| u.admin && !u.disabled) {
                    return Resolve::Targets(vec![Target::Local(admin.address.clone())]);
                }
            }
        }
        if let Some(c) = &s.catch_all {
            return Resolve::Targets(to_targets(c));
        }
        Resolve::Unknown
    }

    pub async fn login(&self, address: &str, password: &str) -> Option<UserRecord> {
        let address = address.trim().to_ascii_lowercase();
        let user = self.store.get_user(&address).await.ok().flatten();
        let pw = password.to_string();
        match user {
            Some(u) if !u.disabled => {
                let h = u.hash.clone();
                let ok = tokio::task::spawn_blocking(move || auth::verify(&h, &pw)).await.unwrap_or(false);
                ok.then_some(u)
            }
            _ => {
                let _ = tokio::task::spawn_blocking(move || auth::burn(&pw)).await;
                None
            }
        }
    }

    /// Ten failed logins from one address within fifteen minutes lock it out for the rest of that window.
    pub fn throttled(&self, ip: IpAddr) -> bool {
        let map = self.failures.lock().unwrap();
        map.get(&ip).is_some_and(|(n, since)| *n >= 10 && util::now() - since < 900)
    }

    pub fn note_failure(&self, ip: IpAddr) {
        let mut map = self.failures.lock().unwrap();
        let now = util::now();
        let e = map.entry(ip).or_insert((0, now));
        if now - e.1 >= 900 {
            *e = (0, now);
        }
        e.0 += 1;
        if map.len() > 10_000 {
            map.retain(|_, (_, since)| now - *since < 900);
        }
    }

    pub fn clear_failures(&self, ip: IpAddr) {
        self.failures.lock().unwrap().remove(&ip);
    }

    pub fn create_session(&self, address: &str) -> String {
        let token = auth::token(32);
        let now = util::now();
        let mut map = self.sessions.lock().unwrap();
        map.retain(|_, s| s.expires > now);
        map.insert(auth::sha256_hex(token.as_bytes()), Session { address: address.to_string(), expires: now + SESSION_DAYS * 86400 });
        token
    }

    pub fn session(&self, token: &str) -> Option<String> {
        let map = self.sessions.lock().unwrap();
        map.get(&auth::sha256_hex(token.as_bytes())).filter(|s| s.expires > util::now()).map(|s| s.address.clone())
    }

    pub fn drop_session(&self, token: &str) {
        self.sessions.lock().unwrap().remove(&auth::sha256_hex(token.as_bytes()));
    }

    /// Keeps panel logins across an update restart; only token hashes are written.
    pub async fn hand_over_sessions(&self) -> Res<()> {
        let list: Vec<(String, String, i64)> =
            self.sessions.lock().unwrap().iter().map(|(k, s)| (k.clone(), s.address.clone(), s.expires)).collect();
        self.store.kv_put_json(HANDOVER, &list).await
    }

    async fn take_sessions(&self) -> Res<()> {
        let Some(list) = self.store.kv_json::<Vec<(String, String, i64)>>(HANDOVER).await? else { return Ok(()) };
        self.store.kv_del(HANDOVER).await?;
        let now = util::now();
        let mut map = self.sessions.lock().unwrap();
        for (hash, address, expires) in list.into_iter().filter(|s| s.2 > now) {
            map.insert(hash, Session { address, expires });
        }
        Ok(())
    }

    pub fn drop_sessions_of(&self, address: &str) {
        self.sessions.lock().unwrap().retain(|_, s| s.address != address);
    }

    pub async fn create_token(&self, address: &str, name: &str) -> Res<(String, TokenRecord)> {
        let token = format!("wren_{}", auth::token(24));
        let rec = TokenRecord { id: auth::sha256_hex(token.as_bytes()), address: address.into(), name: name.into(), created: util::now() };
        self.store.kv_put_json(&format!("token:{}", rec.id), &rec).await?;
        let mut list = self.tokens(address).await?;
        list.push(rec.clone());
        self.store.kv_put_json(&format!("tokens:{address}"), &list).await?;
        Ok((token, rec))
    }

    pub async fn token_user(&self, token: &str) -> Option<String> {
        if !token.starts_with("wren_") {
            return None;
        }
        let rec: TokenRecord = self.store.kv_json(&format!("token:{}", auth::sha256_hex(token.as_bytes()))).await.ok()??;
        Some(rec.address)
    }

    pub async fn tokens(&self, address: &str) -> Res<Vec<TokenRecord>> {
        Ok(self.store.kv_json(&format!("tokens:{address}")).await?.unwrap_or_default())
    }

    pub async fn delete_token(&self, address: &str, id: &str) -> Res<bool> {
        let mut list = self.tokens(address).await?;
        let before = list.len();
        list.retain(|t| t.id != id);
        if list.len() == before {
            return Ok(false);
        }
        self.store.kv_del(&format!("token:{id}")).await?;
        self.store.kv_put_json(&format!("tokens:{address}"), &list).await?;
        Ok(true)
    }

    pub async fn prefs(&self, address: &str) -> Prefs {
        self.store.kv_json(&format!("prefs:{address}")).await.ok().flatten().unwrap_or_default()
    }

    pub async fn save_prefs(&self, address: &str, p: &Prefs) -> Res<()> {
        self.store.kv_put_json(&format!("prefs:{address}"), p).await
    }
}
