use std::net::IpAddr;
use std::sync::Arc;

use serde_json::json;

use crate::app::{App, Stats, Target};
use crate::spam::{self, Verdict};
use crate::store::Summary;
use crate::{Res, mime, settings, util, webhook};

pub struct Envelope {
    pub from: String,
    pub targets: Vec<Target>,
    pub peer: Option<IpAddr>,
    pub helo: String,
    /// Logged-in account for mail sent by our own users; spam checks are skipped for it.
    pub user: Option<String>,
}

#[derive(Debug)]
pub enum Refused {
    Reject(String),
    Temp(String),
}

pub const NOTIFY_SENDERS: [&str; 12] = [
    "noreply",
    "no-reply",
    "donotreply",
    "do-not-reply",
    "notifications",
    "notification",
    "notify",
    "alerts",
    "alert",
    "mailer-daemon",
    "bounce",
    "bounces",
];

pub async fn classify(app: &App, s: &Summary, raw: &[u8]) -> String {
    let prefs = app.prefs(&s.mailbox).await;
    let settings = app.settings();
    if settings::blocked(&prefs.blocked, &s.from) {
        return "trash".into();
    }
    if settings.spam.enabled && s.spam_score >= settings.spam.threshold {
        return "spam".into();
    }
    for r in &prefs.rules {
        let needle = r.contains.trim().to_lowercase();
        if needle.is_empty() || r.category.is_empty() {
            continue;
        }
        let hay = match r.field.as_str() {
            "subject" => s.subject.to_lowercase(),
            "to" => s.to.to_lowercase(),
            _ => format!("{} {}", s.from_name, s.from).to_lowercase(),
        };
        if hay.contains(&needle) {
            return r.category.clone();
        }
    }
    let h = mime::headers(raw);
    let precedence = mime::get(&h, "precedence").unwrap_or("").to_ascii_lowercase();
    if s.list_unsubscribe.is_some() || mime::get(&h, "list-id").is_some() || precedence == "bulk" || precedence == "list" {
        return "newsletters".into();
    }
    let local = s.from.split('@').next().unwrap_or("");
    let auto = mime::get(&h, "auto-submitted").is_some_and(|v| !v.trim().eq_ignore_ascii_case("no"));
    if auto || NOTIFY_SENDERS.contains(&local) {
        return "notifications".into();
    }
    "inbox".into()
}

/// Stores one copy in `mailbox`, sorted into a category unless `category` is given.
pub async fn store_local(app: &Arc<App>, mailbox: &str, msg: &[u8], verdict: &Verdict, category: Option<&str>) -> Res<Summary> {
    let mut s = Summary::from_raw(util::new_id(), mailbox, msg, util::now());
    s.spam_score = verdict.score;
    s.spam_reasons = verdict.reasons.clone();
    s.category = match category {
        Some(c) => c.to_string(),
        None => classify(app, &s, msg).await,
    };
    if s.category == "sent" {
        s.seen = true;
    }
    app.store.put(&s, msg).await?;
    app.mailbox_changed(mailbox);
    Stats::bump(&app.stats.delivered);
    if s.category != "sent" {
        let data = json!({
            "id": s.id, "mailbox": s.mailbox, "from": s.from, "subject": s.subject,
            "category": s.category, "spam_score": s.spam_score,
        });
        if s.category == "spam" {
            Stats::bump(&app.stats.spam);
            webhook::emit(app, "spam.detected", data.clone());
        }
        webhook::emit(app, "message.received", data);
    }
    Ok(s)
}

pub async fn deliver(app: &Arc<App>, env: &Envelope, raw: &[u8]) -> Result<String, Refused> {
    // Added before queueing, so the DKIM signature made at send time covers it.
    let signed = if env.user.is_some() { crate::signature::apply(app, raw).await } else { None };
    let raw = signed.as_deref().unwrap_or(raw);
    let settings = app.settings();
    let verdict = if env.user.is_none() {
        let cx = spam::Context { peer: env.peer, fetched: false, helo: &env.helo, mail_from: &env.from };
        spam::check(app, &cx, raw).await
    } else {
        Verdict::default()
    };
    if settings.spam.enabled && settings.spam.reject_above > 0.0 && verdict.score >= settings.spam.reject_above {
        Stats::bump(&app.stats.rejected);
        crate::info!("rejected mail from <{}>: spam score {:.1} ({})", env.from, verdict.score, verdict.reasons.join(", "));
        return Err(Refused::Reject("message rejected as spam".into()));
    }

    let mut local: Vec<String> = Vec::new();
    let mut remote: Vec<String> = Vec::new();
    for t in &env.targets {
        match t {
            Target::Local(m) if !local.contains(m) => local.push(m.clone()),
            Target::Remote(r) if !remote.contains(r) => remote.push(r.clone()),
            _ => {}
        }
    }

    let mut first_id = None;
    if verdict.spf == Some(spam::Spf::Pass) && !env.from.is_empty() {
        let header_from = mime::address_in(mime::get(&mime::headers(raw), "from").unwrap_or(""));
        if util::domain_of(&header_from) == util::domain_of(&env.from) {
            tokio::spawn(crate::avatar::learn(app.clone(), header_from));
        }
    }
    if !local.is_empty() {
        let mut head = format!("Return-Path: <{}>\r\n", env.from);
        if let (Some(spf), Some(ip)) = (verdict.spf, env.peer) {
            head.push_str(&format!("Received-SPF: {} (wren: client-ip={ip}; envelope-from=<{}>)\r\n", spf.name(), env.from));
        }
        if env.user.is_none() && settings.spam.enabled {
            head.push_str(&format!("X-Wren-Spam-Score: {:.1}\r\n", verdict.score));
        }
        let mut msg = head.into_bytes();
        msg.extend_from_slice(raw);
        for mailbox in &local {
            let s = store_local(app, mailbox, &msg, &verdict, None).await.map_err(|e| Refused::Temp(e.to_string()))?;
            first_id.get_or_insert(s.id);
        }
    }
    if !remote.is_empty() {
        let id = app.queue.enqueue(&env.from, &remote, raw).await.map_err(|e| Refused::Temp(e.to_string()))?;
        first_id.get_or_insert(id);
    }
    if let Some(user) = &env.user {
        if app.store.get_user(user).await.ok().flatten().is_some() {
            if let Err(e) = store_local(app, user, raw, &Verdict::default(), Some("sent")).await {
                crate::warn!("could not keep a copy in Sent for {user}: {e}");
            }
        }
    }
    Stats::bump(&app.stats.received);
    Ok(first_id.unwrap_or_default())
}
