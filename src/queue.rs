use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Mutex, Notify};

use crate::app::{App, Stats};
use crate::client::{self, Outcome, Target, TlsMode};
use crate::delivery;
use crate::settings::RelayMode;
use crate::spam::Verdict;
use crate::{Res, dns, mime, util, webhook};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Pending,
    Failed,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Item {
    pub id: String,
    pub from: String,
    pub rcpts: Vec<String>,
    pub subject: String,
    pub size: u64,
    pub attempts: u32,
    pub created: i64,
    pub next_attempt: i64,
    pub last_error: Option<String>,
    pub state: State,
}

/// Outgoing mail on disk: `<id>.eml` plus `<id>.json`.
pub struct Queue {
    dir: PathBuf,
    pub notify: Notify,
    lock: Mutex<()>,
}

const BACKOFF: [i64; 7] = [60, 300, 900, 1800, 3600, 7200, 14400];

impl Queue {
    pub async fn open(dir: &Path) -> Res<Queue> {
        tokio::fs::create_dir_all(dir).await.map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Queue { dir: dir.to_path_buf(), notify: Notify::new(), lock: Mutex::new(()) })
    }

    fn eml(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.eml"))
    }

    fn meta(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    async fn save(&self, item: &Item) -> Res<()> {
        let tmp = self.dir.join(format!("{}.tmp", item.id));
        tokio::fs::write(&tmp, serde_json::to_vec_pretty(item)?).await?;
        tokio::fs::rename(&tmp, self.meta(&item.id)).await?;
        Ok(())
    }

    pub async fn enqueue(&self, from: &str, rcpts: &[String], raw: &[u8]) -> Res<String> {
        let id = util::new_id();
        let h = mime::headers(raw);
        tokio::fs::write(self.eml(&id), raw).await?;
        let item = Item {
            id: id.clone(),
            from: from.to_string(),
            rcpts: rcpts.to_vec(),
            subject: mime::decode_words(mime::get(&h, "subject").unwrap_or("")),
            size: raw.len() as u64,
            attempts: 0,
            created: util::now(),
            next_attempt: 0,
            last_error: None,
            state: State::Pending,
        };
        {
            let _g = self.lock.lock().await;
            self.save(&item).await?;
        }
        self.notify.notify_one();
        Ok(id)
    }

    pub async fn list(&self) -> Res<Vec<Item>> {
        let mut out = Vec::new();
        let mut rd = tokio::fs::read_dir(&self.dir).await?;
        while let Some(e) = rd.next_entry().await? {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".json") {
                if util::is_id(id) {
                    if let Ok(b) = tokio::fs::read(e.path()).await {
                        if let Ok(item) = serde_json::from_slice::<Item>(&b) {
                            out.push(item);
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    pub async fn get(&self, id: &str) -> Res<Option<Item>> {
        if !util::is_id(id) {
            return Ok(None);
        }
        match tokio::fs::read(self.meta(id)).await {
            Ok(b) => Ok(Some(serde_json::from_slice(&b)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn raw(&self, id: &str) -> Res<Vec<u8>> {
        Ok(tokio::fs::read(self.eml(id)).await?)
    }

    pub async fn retry(&self, id: &str) -> Res<bool> {
        let _g = self.lock.lock().await;
        let Some(mut item) = self.get(id).await? else { return Ok(false) };
        item.state = State::Pending;
        item.next_attempt = 0;
        item.created = util::now();
        self.save(&item).await?;
        drop(_g);
        self.notify.notify_one();
        Ok(true)
    }

    pub async fn remove(&self, id: &str) -> Res<bool> {
        if !util::is_id(id) {
            return Ok(false);
        }
        let _g = self.lock.lock().await;
        let existed = tokio::fs::remove_file(self.meta(id)).await.is_ok();
        let _ = tokio::fs::remove_file(self.eml(id)).await;
        Ok(existed)
    }
}

pub async fn run(app: Arc<App>) {
    loop {
        if app.settings().relay.mode != RelayMode::Off {
            match app.queue.list().await {
                Ok(items) => {
                    let now = util::now();
                    for item in items.into_iter().filter(|i| i.state == State::Pending && i.next_attempt <= now) {
                        if let Err(e) = attempt(&app, item).await {
                            crate::error!("queue: {e}");
                        }
                    }
                }
                Err(e) => crate::error!("queue: {e}"),
            }
        }
        tokio::select! {
            _ = app.queue.notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
        }
    }
}

fn smarthost(app: &App) -> Target {
    let r = app.settings().relay;
    let (host, port_in_host) = match r.host.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_string(), p.parse().ok()),
        _ => (r.host.clone(), None),
    };
    let port = if r.port != 0 { r.port } else { port_in_host.unwrap_or(if r.tls == "implicit" { 465 } else { 587 }) };
    let tls = match r.tls.as_str() {
        "implicit" => TlsMode::Implicit,
        "none" => TlsMode::Off,
        "starttls" => TlsMode::Required,
        _ if port == 465 => TlsMode::Implicit,
        _ if port == 25 => TlsMode::Opportunistic,
        _ => TlsMode::Required,
    };
    let auth = (!r.username.is_empty()).then(|| (r.username.clone(), r.password.clone()));
    Target { host, port, tls, verify: true, auth }
}

async fn direct(app: &App, helo: &str, from: &str, rcpts: &[String], raw: &[u8]) -> Vec<(String, Outcome)> {
    let mut by_domain: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in rcpts {
        by_domain.entry(util::domain_of(r).to_string()).or_default().push(r.clone());
    }
    let mut out = Vec::new();
    for (domain, list) in by_domain {
        let hosts = match dns::mx(app.dns, &domain).await {
            Ok(h) => h,
            Err(dns::MxError::Perm(m)) => {
                out.extend(list.into_iter().map(|r| (r, Outcome::Perm(m.clone()))));
                continue;
            }
            Err(dns::MxError::Temp(m)) => {
                out.extend(list.into_iter().map(|r| (r, Outcome::Temp(m.clone()))));
                continue;
            }
        };
        if hosts == [domain.clone()] && dns::ips(app.dns, &domain).await.is_empty() {
            let m = format!("{domain} has no mail server (no MX and no address record)");
            out.extend(list.into_iter().map(|r| (r, Outcome::Perm(m.clone()))));
            continue;
        }
        let mut result: Option<Vec<Outcome>> = None;
        let mut last = String::from("no MX host answered");
        let mut perm = false;
        'hosts: for host in hosts.iter().take(5) {
            for tls in [TlsMode::Opportunistic, TlsMode::Off] {
                let t = Target { host: host.clone(), port: 25, tls, verify: false, auth: None };
                match client::send(&t, helo, from, &list, raw).await {
                    Ok(o) => {
                        result = Some(o);
                        break 'hosts;
                    }
                    Err(f) if f.tls => last = f.msg,
                    Err(f) => {
                        last = f.msg;
                        if f.perm {
                            perm = true;
                            break 'hosts;
                        }
                        break;
                    }
                }
            }
        }
        match result {
            Some(o) => out.extend(list.into_iter().zip(o)),
            None => out.extend(list.into_iter().map(|r| (r, if perm { Outcome::Perm(last.clone()) } else { Outcome::Temp(last.clone()) }))),
        }
    }
    out
}

async fn attempt(app: &Arc<App>, mut item: Item) -> Res<()> {
    let raw = crate::dkim::maybe_sign(app, app.queue.raw(&item.id).await?).await;
    let settings = app.settings();
    let helo = settings.hostname.clone();
    let outcomes: Vec<(String, Outcome)> = match settings.relay.mode {
        RelayMode::Off => return Ok(()),
        RelayMode::Smarthost => {
            let t = smarthost(app);
            match client::send(&t, &helo, &item.from, &item.rcpts, &raw).await {
                Ok(o) => item.rcpts.iter().cloned().zip(o).collect(),
                Err(f) => {
                    let o = if f.perm { Outcome::Perm(f.msg) } else { Outcome::Temp(f.msg) };
                    item.rcpts.iter().map(|r| (r.clone(), o.clone())).collect()
                }
            }
        }
        RelayMode::Direct => direct(app, &helo, &item.from, &item.rcpts, &raw).await,
    };

    let mut remaining = Vec::new();
    let mut failed = Vec::new();
    for (rcpt, o) in outcomes {
        match o {
            Outcome::Sent => {
                Stats::bump(&app.stats.sent);
                crate::info!("sent {} to <{rcpt}>", item.id);
                webhook::emit(app, "message.sent", json!({ "queue_id": item.id, "from": item.from, "to": rcpt, "subject": item.subject }));
            }
            Outcome::Temp(m) => {
                item.last_error = Some(m);
                remaining.push(rcpt);
            }
            Outcome::Perm(m) => failed.push((rcpt, m)),
        }
    }
    item.attempts += 1;
    let give_up = util::now() - item.created > app.cfg.relay.give_up_hours as i64 * 3600;
    if give_up && !remaining.is_empty() {
        let why = format!("gave up after {} hours: {}", app.cfg.relay.give_up_hours, item.last_error.clone().unwrap_or_default());
        failed.extend(remaining.drain(..).map(|r| (r, why.clone())));
    }
    if !failed.is_empty() {
        for (rcpt, why) in &failed {
            Stats::bump(&app.stats.bounced);
            crate::warn!("could not deliver {} to <{rcpt}>: {why}", item.id);
            webhook::emit(app, "message.bounced", json!({ "queue_id": item.id, "from": item.from, "to": rcpt, "error": why }));
        }
        bounce(app, &item, &failed, &raw).await;
    }
    if remaining.is_empty() {
        if failed.is_empty() {
            app.queue.remove(&item.id).await?;
        } else {
            item.state = State::Failed;
            item.rcpts = failed.iter().map(|f| f.0.clone()).collect();
            item.last_error = failed.first().map(|f| f.1.clone());
            app.queue.save(&item).await?;
        }
    } else {
        item.rcpts = remaining;
        item.next_attempt = util::now() + BACKOFF[(item.attempts as usize - 1).min(BACKOFF.len() - 1)];
        app.queue.save(&item).await?;
    }
    Ok(())
}

async fn bounce(app: &Arc<App>, item: &Item, failed: &[(String, String)], raw: &[u8]) {
    let settings = app.settings();
    if item.from.is_empty() || !settings.is_local_domain(util::domain_of(&item.from)) {
        return;
    }
    let mut text =
        format!("This is the mail server at {}.\n\nYour message \"{}\" could not be delivered to:\n\n", settings.hostname, item.subject);
    for (rcpt, why) in failed {
        text.push_str(&format!("  {rcpt}\n    {why}\n\n"));
    }
    text.push_str("The headers of your message follow.\n\n");
    text.push_str(&String::from_utf8_lossy(mime::split_head(raw).0));
    let from = format!("mailer-daemon@{}", settings.hostname);
    let msg = mime::compose(&mime::Compose {
        hostname: &settings.hostname,
        from: &from,
        from_name: Some("Mail Delivery System"),
        to: std::slice::from_ref(&item.from),
        cc: &[],
        reply_to: None,
        in_reply_to: None,
        subject: &format!("Undelivered: {}", item.subject),
        text: Some(&text),
        html: None,
        attachments: &[],
    });
    if let Err(e) = delivery::store_local(app, &item.from, &msg, &Verdict::default(), Some("inbox")).await {
        crate::warn!("could not store bounce for <{}>: {e}", item.from);
    }
}
