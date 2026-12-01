use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::client::{self, Outcome, Target, TlsMode};
use crate::delivery;
use crate::imap::{Imap, Security};
use crate::spam;
use crate::{Res, util};

/// Another mailbox (Gmail, iCloud, Proton Bridge, any IMAP server) that wren pulls into a local account.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Account {
    pub id: String,
    pub provider: String,
    pub email: String,
    pub username: String,
    pub password: String,
    pub imap_host: String,
    pub imap_port: u16,
    /// "tls", "starttls" or "plain"
    pub imap_security: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: String,
    pub verify: bool,
    pub enabled: bool,
    pub uid_validity: u32,
    pub last_uid: u32,
    pub junk_validity: u32,
    pub junk_last_uid: u32,
    pub last_sync: i64,
    pub last_error: Option<String>,
    pub imported: u64,
}

pub struct Preset {
    pub imap: (&'static str, u16, &'static str),
    pub smtp: (&'static str, u16, &'static str),
    pub verify: bool,
}

pub fn preset(provider: &str) -> Option<Preset> {
    Some(match provider {
        "gmail" => Preset { imap: ("imap.gmail.com", 993, "tls"), smtp: ("smtp.gmail.com", 465, "tls"), verify: true },
        "icloud" => Preset { imap: ("imap.mail.me.com", 993, "tls"), smtp: ("smtp.mail.me.com", 587, "starttls"), verify: true },
        "proton" => Preset { imap: ("127.0.0.1", 1143, "starttls"), smtp: ("127.0.0.1", 1025, "starttls"), verify: false },
        "yahoo" => Preset { imap: ("imap.mail.yahoo.com", 993, "tls"), smtp: ("smtp.mail.yahoo.com", 465, "tls"), verify: true },
        "gmx" => Preset { imap: ("imap.gmx.net", 993, "tls"), smtp: ("mail.gmx.net", 587, "starttls"), verify: true },
        "webde" => Preset { imap: ("imap.web.de", 993, "tls"), smtp: ("smtp.web.de", 587, "starttls"), verify: true },
        _ => return None,
    })
}

impl Account {
    /// Without the password, for the panel.
    pub fn public(&self) -> Account {
        Account { password: String::new(), ..self.clone() }
    }

    fn imap_security(&self) -> Security {
        match self.imap_security.as_str() {
            "starttls" => Security::StartTls,
            "plain" => Security::Plain,
            _ => Security::Tls,
        }
    }

    fn login_name(&self) -> &str {
        if self.username.is_empty() { &self.email } else { &self.username }
    }

    pub fn smtp_target(&self) -> Target {
        Target {
            host: self.smtp_host.clone(),
            port: self.smtp_port,
            tls: match self.smtp_security.as_str() {
                "starttls" => TlsMode::Required,
                "plain" => TlsMode::Off,
                _ => TlsMode::Implicit,
            },
            verify: self.verify,
            auth: Some((self.login_name().to_string(), self.password.clone())),
        }
    }

    pub async fn connect(&self) -> Res<Imap> {
        let mut c = Imap::connect(&self.imap_host, self.imap_port, self.imap_security(), self.verify).await?;
        c.login(self.login_name(), &self.password).await?;
        Ok(c)
    }
}

/// An account the admin connects once and shares; its mail lives in a mailbox named after the address.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Shared {
    #[serde(flatten)]
    pub account: Account,
    pub members: Vec<String>,
    pub everyone: bool,
}

impl Shared {
    pub fn allows(&self, address: &str) -> bool {
        self.everyone || self.members.iter().any(|m| m == address)
    }

    pub fn public(&self) -> Shared {
        Shared { account: self.account.public(), ..self.clone() }
    }
}

pub async fn load_shared(app: &App) -> Res<Vec<Shared>> {
    Ok(app.store.kv_json("shared-accounts").await?.unwrap_or_default())
}

pub async fn save_shared(app: &App, list: &[Shared]) -> Res<()> {
    app.store.kv_put_json("shared-accounts", &list).await
}

pub async fn sync_shared(app: &Arc<App>, only: Option<&str>) -> Res<usize> {
    let mut list = load_shared(app).await?;
    let mut total = 0;
    let mut first_error = None;
    for s in list.iter_mut().filter(|s| s.account.enabled && only.is_none_or(|id| s.account.id == id)) {
        let mailbox = s.account.email.clone();
        match sync(app, &mailbox, &mut s.account).await {
            Ok(n) => {
                total += n;
                s.account.last_error = None;
            }
            Err(e) => {
                crate::warn!("fetching shared account {mailbox} failed: {e}");
                first_error.get_or_insert_with(|| e.to_string());
                s.account.last_error = Some(e.to_string());
            }
        }
        s.account.last_sync = util::now();
    }
    let mut current = load_shared(app).await?;
    for cur in current.iter_mut() {
        if let Some(done) = list.iter().find(|s| s.account.id == cur.account.id) {
            let (a, d) = (&mut cur.account, &done.account);
            (a.uid_validity, a.last_uid, a.last_sync, a.imported) = (d.uid_validity, d.last_uid, d.last_sync, d.imported);
            (a.junk_validity, a.junk_last_uid) = (d.junk_validity, d.junk_last_uid);
            a.last_error = d.last_error.clone();
        }
    }
    save_shared(app, &current).await?;
    match (only, first_error) {
        (Some(_), Some(e)) => Err(e.into()),
        _ => Ok(total),
    }
}

fn key(owner: &str) -> String {
    format!("accounts:{owner}")
}

pub async fn load(app: &App, owner: &str) -> Res<Vec<Account>> {
    Ok(app.store.kv_json(&key(owner)).await?.unwrap_or_default())
}

pub async fn save(app: &App, owner: &str, list: &[Account]) -> Res<()> {
    app.store.kv_put_json(&key(owner), &list).await
}

/// New mail since the last run from the INBOX and the provider's spam folder.
/// The first run takes the latest 50 (inbox) and 20 (spam) messages.
pub async fn sync(app: &Arc<App>, owner: &str, acc: &mut Account) -> Res<usize> {
    let mut c = acc.connect().await?;
    let email = acc.email.clone();
    let mut n = pull(app, owner, &email, &mut c, "INBOX", None, (&mut acc.uid_validity, &mut acc.last_uid)).await?;
    match c.junk_folder().await {
        Ok(Some(junk)) => {
            match pull(app, owner, &email, &mut c, &junk, Some(&acc.provider), (&mut acc.junk_validity, &mut acc.junk_last_uid)).await {
                Ok(k) => n += k,
                Err(e) => crate::warn!("spam folder {junk} of {email}: {e}"),
            }
        }
        Ok(None) => {}
        Err(e) => crate::warn!("listing folders of {email}: {e}"),
    }
    c.logout().await;
    acc.imported += n as u64;
    Ok(n)
}

/// Inbox mail goes through wren's own spam check; mail from the spam folder (`junk` = provider name) lands in Spam.
async fn pull(
    app: &Arc<App>,
    owner: &str,
    email: &str,
    c: &mut Imap,
    folder: &str,
    junk: Option<&str>,
    (validity, last): (&mut u32, &mut u32),
) -> Res<usize> {
    let m = c.select(folder).await?;
    if m.uid_validity != *validity {
        *validity = m.uid_validity;
        *last = m.uid_next.saturating_sub(if junk.is_some() { 21 } else { 51 });
    }
    let start = *last;
    let mut n = 0;
    for uid in c.uids_from(start + 1).await?.into_iter().filter(|u| *u > start).take(200) {
        if let Some(raw) = c.fetch(uid).await? {
            let mut msg = format!("X-Wren-Account: {email}\r\n").into_bytes();
            msg.extend_from_slice(&raw);
            let cx = spam::Context { peer: None, fetched: true, helo: "", mail_from: "" };
            let mut verdict = spam::check(app, &cx, &raw).await;
            if let Some(provider) = junk {
                let settings = app.settings();
                let name = if provider.is_empty() { "the provider" } else { provider };
                verdict.reasons.push(format!("in the spam folder at {name}"));
                verdict.score = verdict.score.max(settings.spam.threshold);
                if settings.spam.bayes {
                    let _ = app.bayes.learn(&app.store, &raw, true).await;
                }
            }
            delivery::store_local(app, owner, &msg, &verdict, junk.map(|_| "spam")).await?;
            n += 1;
        }
        *last = uid;
    }
    Ok(n)
}

pub async fn sync_owner(app: &Arc<App>, owner: &str, only: Option<&str>) -> Res<usize> {
    let mut list = load(app, owner).await?;
    let mut total = 0;
    let mut first_error = None;
    for acc in list.iter_mut().filter(|a| a.enabled && only.is_none_or(|id| a.id == id)) {
        match sync(app, owner, acc).await {
            Ok(n) => {
                total += n;
                acc.last_error = None;
                if n > 0 {
                    crate::info!("fetched {n} message(s) from {} for {owner}", acc.email);
                }
            }
            Err(e) => {
                crate::warn!("fetching {} for {owner} failed: {e}", acc.email);
                first_error.get_or_insert_with(|| e.to_string());
                acc.last_error = Some(e.to_string());
            }
        }
        acc.last_sync = util::now();
    }
    // A sync can take a while; keep changes the user made meanwhile and only update sync state.
    let mut current = load(app, owner).await?;
    for cur in current.iter_mut() {
        if let Some(done) = list.iter().find(|a| a.id == cur.id) {
            cur.uid_validity = done.uid_validity;
            cur.last_uid = done.last_uid;
            cur.junk_validity = done.junk_validity;
            cur.junk_last_uid = done.junk_last_uid;
            cur.last_sync = done.last_sync;
            cur.last_error = done.last_error.clone();
            cur.imported = done.imported;
        }
    }
    save(app, owner, &current).await?;
    match (only, first_error) {
        (Some(_), Some(e)) => Err(e.into()),
        _ => Ok(total),
    }
}

pub async fn run(app: Arc<App>) {
    loop {
        tokio::time::sleep(Duration::from_secs(120)).await;
        if let Err(e) = sync_shared(&app, None).await {
            crate::warn!("shared account sync: {e}");
        }
        let Ok(users) = app.store.users().await else { continue };
        for u in users.iter().filter(|u| !u.disabled) {
            if let Err(e) = sync_owner(&app, &u.address, None).await {
                crate::warn!("account sync for {}: {e}", u.address);
            }
        }
    }
}

pub async fn send(acc: &Account, helo: &str, rcpts: &[String], raw: &[u8]) -> Res<()> {
    match client::send(&acc.smtp_target(), helo, &acc.email, rcpts, raw).await {
        Ok(outcomes) => {
            let failed: Vec<String> = rcpts
                .iter()
                .zip(outcomes)
                .filter_map(|(r, o)| match o {
                    Outcome::Sent => None,
                    Outcome::Temp(m) | Outcome::Perm(m) => Some(format!("{r}: {m}")),
                })
                .collect();
            if failed.is_empty() { Ok(()) } else { Err(format!("{} refused: {}", acc.smtp_host, failed.join("; ")).into()) }
        }
        Err(f) => Err(f.msg.into()),
    }
}
