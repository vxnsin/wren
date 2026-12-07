use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, header};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::app::{App, Resolve, Target, hash_blocking};
use crate::delivery::{self, Envelope, Refused};
use crate::settings::{self, BUILTIN_CATEGORIES, Prefs, RelayMode, Settings};
use crate::store::{Summary, UserRecord};
use crate::{BoxErr, VERSION, accounts, dns, httpc, mime, util, web, webhook};

type Resp = Response<Full<Bytes>>;

struct E(u16, String);

impl From<BoxErr> for E {
    fn from(e: BoxErr) -> E {
        E(500, e.to_string())
    }
}

fn bad(msg: impl Into<String>) -> E {
    E(400, msg.into())
}

fn not_found() -> E {
    E(404, "not found".into())
}

type R = Result<Resp, E>;

fn respond(status: u16, ctype: &str, body: Vec<u8>) -> Resp {
    let mut r = Response::new(Full::new(Bytes::from(body)));
    *r.status_mut() = hyper::StatusCode::from_u16(status).unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(ctype).unwrap_or(header::HeaderValue::from_static("application/octet-stream")),
    );
    h.insert("X-Content-Type-Options", header::HeaderValue::from_static("nosniff"));
    h.insert("Referrer-Policy", header::HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    r
}

fn ok(v: Value) -> R {
    Ok(respond(200, "application/json", v.to_string().into_bytes()))
}

fn picture_response(p: &crate::avatar::Picture, cache: &'static str) -> Resp {
    let mut r = respond(200, &p.content_type, util::b64_decode(&p.data).unwrap_or_default());
    r.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static(cache));
    r
}

/// The panel already cleans the signature; this keeps scripts and handlers out of mail even when the API is called directly.
pub fn sanitize_signature(html: &str) -> String {
    let mut s: String = html.chars().take(20_000).collect();
    for tag in ["script", "style", "iframe", "object", "embed", "form"] {
        while let Some(start) = s.to_ascii_lowercase().find(&format!("<{tag}")) {
            let lower = s.to_ascii_lowercase();
            let end = lower[start..].find(&format!("</{tag}>")).map(|e| start + e + tag.len() + 3).unwrap_or(s.len());
            s.replace_range(start..end, "");
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    let mut i = 0;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'<' {
            in_tag = true;
        } else if c == b'>' {
            in_tag = false;
        }
        if in_tag && (c == b' ' || c == b'\t' || c == b'\n') {
            let rest = s[i + 1..].to_ascii_lowercase();
            if rest.starts_with("on") && rest[2..].find('=').is_some_and(|eq| rest[2..2 + eq].chars().all(|ch| ch.is_ascii_alphabetic())) {
                let skip_to = rest.find(['"', '\'']).and_then(|q| {
                    let quote = rest.as_bytes()[q];
                    rest[q + 1..].find(quote as char).map(|e| q + e + 2)
                });
                i += 1 + skip_to.unwrap_or(0);
                out.push(' ');
                continue;
            }
        }
        out.push(c as char);
        i += 1;
    }
    let out = String::from_utf8(out.chars().map(|c| c as u8).collect()).unwrap_or_default();
    out.replace("javascript:", "").replace("JavaScript:", "")
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, E> {
    serde_json::from_slice(body).map_err(|e| bad(format!("invalid JSON: {e}")))
}

fn clean_line(s: &str) -> Result<&str, E> {
    if s.contains(['\r', '\n']) { Err(bad("line breaks are not allowed here")) } else { Ok(s.trim()) }
}

pub async fn serve(app: Arc<App>, listener: TcpListener) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                crate::warn!("web accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let app = app.clone();
        tokio::spawn(async move {
            let svc = service_fn(move |req| {
                let app = app.clone();
                async move { Ok::<_, Infallible>(handle(app, req, peer).await) }
            });
            let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), svc).await;
        });
    }
}

async fn handle(app: Arc<App>, req: Request<Incoming>, peer: SocketAddr) -> Resp {
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    if path == "/health" {
        return match app.store.ping().await {
            Ok(()) => respond(200, "application/json", br#"{"status":"ok"}"#.to_vec()),
            Err(e) => respond(503, "application/json", json!({ "status": "error", "error": e.to_string() }).to_string().into_bytes()),
        };
    }
    if let Some(addr) = path.strip_prefix("/avatar/") {
        let addr = util::percent_decode(addr).to_ascii_lowercase();
        if app.prefs(&addr).await.avatar_public {
            if let Some(p) = crate::avatar::local(&app, &addr).await {
                return picture_response(&p, "public, max-age=86400");
            }
        }
        return respond(404, "text/plain", b"no picture".to_vec());
    }
    if let Some(domain) = path.strip_prefix("/signature/").and_then(|p| p.strip_suffix("/banner")) {
        let domain = util::percent_decode(domain).to_ascii_lowercase();
        if app.settings().is_local_domain(&domain) {
            if let Some(p) = crate::signature::banner(&app, &domain).await {
                return picture_response(&p, "public, max-age=31536000, immutable");
            }
        }
        return respond(404, "text/plain", b"no banner".to_vec());
    }
    if !path.starts_with("/api/") {
        if method != "GET" && method != "HEAD" {
            return respond(405, "text/plain", b"method not allowed".to_vec());
        }
        return web::serve(&path);
    }
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(|v| v.trim().to_string());
    let limit = app.settings().max_message_bytes() * 2 + (1 << 20);
    let body = match Limited::new(req.into_body(), limit).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return respond(413, "application/json", br#"{"error":"request too large"}"#.to_vec()),
    };
    let segs: Vec<String> = path["/api/".len()..].split('/').filter(|s| !s.is_empty()).map(util::percent_decode).collect();
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    let cx = Cx { app: &app, query: &query, body: &body, peer };
    match route(&cx, &method, &segs, bearer.as_deref()).await {
        Ok(r) => r,
        Err(E(status, msg)) => {
            if status >= 500 {
                crate::error!("{method} {path}: {msg}");
            }
            respond(status, "application/json", json!({ "error": msg }).to_string().into_bytes())
        }
    }
}

struct Cx<'a> {
    app: &'a Arc<App>,
    query: &'a str,
    body: &'a [u8],
    peer: SocketAddr,
}

impl Cx<'_> {
    fn q(&self, key: &str) -> Option<String> {
        util::query_param(self.query, key).filter(|v| !v.is_empty())
    }
}

struct Caller {
    address: Option<String>,
    admin: bool,
}

impl Caller {
    fn can(&self, mailbox: &str) -> bool {
        // Admins manage the server, not other people's mail. Only the server token reaches every mailbox.
        self.address.as_deref() == Some(mailbox) || (self.address.is_none() && self.admin)
    }

    /// Own mailbox, any for admins, plus shared accounts this caller is a member of.
    async fn allowed(&self, app: &App, mailbox: &str) -> bool {
        if self.can(mailbox) {
            return true;
        }
        let Some(me) = &self.address else { return false };
        accounts::load_shared(app).await.is_ok_and(|l| l.iter().any(|s| s.account.email == mailbox && s.allows(me)))
    }

    async fn mailbox(&self, cx: &Cx<'_>) -> Result<String, E> {
        if let Some(m) = cx.q("mailbox") {
            let m = m.to_ascii_lowercase();
            if self.allowed(cx.app, &m).await {
                return Ok(m);
            }
            return Err(E(403, "not your mailbox".into()));
        }
        self.address.clone().ok_or_else(|| bad("this token has no mailbox of its own, pass ?mailbox="))
    }
}

async fn caller(app: &App, bearer: Option<&str>) -> Option<Caller> {
    let t = bearer?;
    if let Some(master) = &app.cfg.web.token {
        if util::ct_eq(master.as_bytes(), t.as_bytes()) {
            return Some(Caller { address: None, admin: true });
        }
    }
    let addr = match app.session(t) {
        Some(a) => a,
        None => app.token_user(t).await?,
    };
    let u = app.store.get_user(&addr).await.ok()??;
    if u.disabled {
        return None;
    }
    Some(Caller { address: Some(u.address), admin: u.admin })
}

fn user_json(u: &UserRecord) -> Value {
    json!({ "address": u.address, "name": u.name, "title": u.title, "admin": u.admin, "system": u.system, "disabled": u.disabled, "created": u.created })
}

async fn route(cx: &Cx<'_>, method: &str, segs: &[&str], bearer: Option<&str>) -> R {
    let app = cx.app;
    match (method, segs) {
        ("GET", ["setup"]) => {
            let s = app.settings();
            return ok(
                json!({ "needs_setup": app.needs_setup().await?, "version": VERSION, "hostname": s.hostname, "domains": s.domains }),
            );
        }
        ("POST", ["setup"]) => return setup(cx).await,
        ("POST", ["login"]) => return login(cx).await,
        _ => {}
    }
    let Some(c) = caller(app, bearer).await else { return Err(E(401, "not logged in".into())) };
    match (method, segs) {
        ("POST", ["logout"]) => {
            if let Some(t) = bearer {
                app.drop_session(t);
            }
            ok(json!({ "ok": true }))
        }
        ("GET", ["me"]) => me(cx, &c).await,
        ("PUT", ["me"]) => {
            #[derive(Deserialize)]
            struct Body {
                name: String,
            }
            let b: Body = parse(cx.body)?;
            let addr = c.address.clone().ok_or_else(|| bad("no account"))?;
            let mut u = app.store.get_user(&addr).await?.ok_or_else(not_found)?;
            u.name = clean_line(&b.name)?.chars().take(80).collect();
            app.store.put_user(&u).await?;
            ok(user_json(&u))
        }
        ("POST", ["me", "password"]) => change_password(cx, &c, bearer.unwrap_or("")).await,
        ("PUT", ["me", "prefs"]) => save_prefs(cx, &c).await,
        ("PUT", ["me", "avatar"]) => {
            #[derive(Deserialize)]
            struct Body {
                content_type: String,
                data: String,
            }
            let addr = c.address.clone().ok_or_else(|| bad("no account"))?;
            let b: Body = parse(cx.body)?;
            if !crate::avatar::allowed_type(&b.content_type) {
                return Err(bad("use a PNG, JPEG, WebP or GIF picture"));
            }
            let bytes = util::b64_decode(&b.data).ok_or_else(|| bad("the picture is not base64"))?;
            if bytes.len() > crate::avatar::MAX_BYTES {
                return Err(E(413, "the picture is larger than 400 KB".into()));
            }
            let pic = crate::avatar::Picture { content_type: b.content_type, data: util::b64_encode(&bytes), fetched: util::now() };
            crate::avatar::set_local(app, &addr, &pic).await?;
            ok(json!({ "ok": true }))
        }
        ("DELETE", ["me", "avatar"]) => {
            let addr = c.address.clone().ok_or_else(|| bad("no account"))?;
            crate::avatar::remove_local(app, &addr).await?;
            ok(json!({ "ok": true }))
        }
        ("GET", ["avatar"]) => {
            let addr = cx.q("address").unwrap_or_default().to_ascii_lowercase();
            match crate::avatar::find(app, &addr).await {
                Some(p) => Ok(picture_response(&p, "private, max-age=3600")),
                None => Err(not_found()),
            }
        }
        ("GET", ["me", "tokens"]) => {
            let addr = c.address.clone().ok_or_else(|| bad("no account"))?;
            ok(json!(app.tokens(&addr).await?))
        }
        ("POST", ["me", "tokens"]) => {
            #[derive(Deserialize)]
            struct Body {
                name: String,
            }
            let b: Body = parse(cx.body)?;
            let addr = c.address.clone().ok_or_else(|| bad("no account"))?;
            let (token, rec) = app.create_token(&addr, clean_line(&b.name)?).await?;
            ok(json!({ "token": token, "record": rec }))
        }
        ("DELETE", ["me", "tokens", id]) => {
            let addr = c.address.clone().ok_or_else(|| bad("no account"))?;
            if app.delete_token(&addr, id).await? { ok(json!({ "ok": true })) } else { Err(not_found()) }
        }
        ("GET", ["mailbox"]) => list_mailbox(cx, &c).await,
        ("GET", ["mailbox", "wait"]) => {
            let mb = c.mailbox(cx).await?;
            let since: Option<u64> = cx.q("since").and_then(|v| v.parse().ok());
            let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
            loop {
                let notified = app.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let version = app.mailbox_version(&mb);
                if since != Some(version) {
                    return ok(json!({ "version": version }));
                }
                if tokio::time::timeout_at(deadline, notified).await.is_err() {
                    return ok(json!({ "version": version }));
                }
            }
        }
        ("GET", ["mailbox", "counts"]) => {
            let mb = c.mailbox(cx).await?;
            ok(counts(app, &mb).await?)
        }
        ("GET", ["messages", id]) => read_message(cx, &c, id).await,
        ("GET", ["messages", id, "raw"]) => {
            let (s, raw) = owned(cx, &c, id).await?;
            let mut r = respond(200, "message/rfc822", raw);
            r.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                header::HeaderValue::from_str(&format!("attachment; filename=\"{}.eml\"", s.id))
                    .unwrap_or(header::HeaderValue::from_static("attachment")),
            );
            Ok(r)
        }
        ("GET", ["messages", id, "attachments", n]) => {
            let (_, raw) = owned(cx, &c, id).await?;
            let p = mime::parse(&raw);
            let n: usize = n.parse().map_err(|_| not_found())?;
            let (a, data) = p.attachment(n).ok_or_else(not_found)?;
            let safe: String = a.filename.chars().filter(|ch| !"\"\\\r\n/".contains(*ch)).collect();
            let mut r = respond(200, "application/octet-stream", data.to_vec());
            r.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                header::HeaderValue::from_str(&format!("attachment; filename=\"{}\"", safe.replace(|ch: char| !ch.is_ascii(), "_")))
                    .unwrap_or(header::HeaderValue::from_static("attachment")),
            );
            Ok(r)
        }
        ("PATCH", ["messages", id]) => patch_message(cx, &c, id).await,
        ("DELETE", ["messages", id]) => {
            let (mut s, _) = owned(cx, &c, id).await?;
            if s.category == "trash" || cx.q("permanent").is_some() {
                app.store.delete(&s.id).await?;
                ok(json!({ "deleted": true }))
            } else {
                s.category = "trash".into();
                app.store.update(&s).await?;
                ok(json!({ "deleted": false, "category": "trash" }))
            }
        }
        ("POST", ["send"]) => send(cx, &c).await,
        ("GET", ["shared"]) => {
            let own = c.address.clone().unwrap_or_default();
            let list: Vec<Value> = accounts::load_shared(app)
                .await?
                .iter()
                .filter(|s| s.allows(&own))
                .map(|s| json!({ "id": s.account.id, "email": s.account.email, "provider": s.account.provider }))
                .collect();
            ok(json!(list))
        }
        ("GET", ["me", "accounts"]) => {
            let own = c.address.clone().ok_or_else(|| bad("no account"))?;
            let list: Vec<_> = accounts::load(app, &own).await?.iter().map(|a| a.public()).collect();
            ok(json!(list))
        }
        ("POST", ["me", "accounts"]) => add_account(cx, &c).await,
        ("DELETE", ["me", "accounts", id]) => {
            let own = c.address.clone().ok_or_else(|| bad("no account"))?;
            let mut list = accounts::load(app, &own).await?;
            let before = list.len();
            list.retain(|a| a.id != *id);
            if list.len() == before {
                return Err(not_found());
            }
            accounts::save(app, &own, &list).await?;
            ok(json!({ "ok": true }))
        }
        ("POST", ["me", "accounts", id, "sync"]) => {
            let own = c.address.clone().ok_or_else(|| bad("no account"))?;
            let n = accounts::sync_owner(app, &own, Some(id)).await.map_err(|e| E(502, e.to_string()))?;
            ok(json!({ "fetched": n }))
        }
        ("GET", ["newsletters"]) => newsletters(cx, &c).await,
        ("POST", ["newsletters", "unsubscribe"]) => unsubscribe(cx, &c).await,
        _ if segs.first() == Some(&"admin") => {
            if !c.admin {
                return Err(E(403, "admins only".into()));
            }
            admin(cx, &c, method, &segs[1..]).await
        }
        _ => Err(not_found()),
    }
}

async fn setup(cx: &Cx<'_>) -> R {
    #[derive(Deserialize)]
    struct Body {
        code: String,
        address: String,
        password: String,
        #[serde(default)]
        name: String,
        hostname: String,
        #[serde(default)]
        domains: Vec<String>,
    }
    let app = cx.app;
    if !app.needs_setup().await? {
        return Err(E(409, "wren is already set up".into()));
    }
    let b: Body = parse(cx.body)?;
    let expected = app.setup_code().unwrap_or_default();
    if expected.is_empty() || !util::ct_eq(b.code.trim().to_uppercase().as_bytes(), expected.as_bytes()) {
        app.note_failure(cx.peer.ip());
        return Err(E(403, "wrong setup code, it is in the server log".into()));
    }
    let address = b.address.trim().to_ascii_lowercase();
    if !util::valid_address(&address) {
        return Err(bad("that is not an email address"));
    }
    if b.password.chars().count() < 8 {
        return Err(bad("use at least 8 characters for the password"));
    }
    let mut s = app.settings();
    s.hostname = clean_line(&b.hostname)?.to_string();
    s.domains = b.domains;
    let own = util::domain_of(&address).to_string();
    if !s.domains.iter().any(|d| d.eq_ignore_ascii_case(&own)) {
        s.domains.insert(0, own);
    }
    app.save_settings(s).await.map_err(|e| bad(e.to_string()))?;
    let user = UserRecord {
        address: address.clone(),
        hash: hash_blocking(b.password).await?,
        name: clean_line(&b.name)?.to_string(),
        admin: true,
        disabled: false,
        created: util::now(),
        ..Default::default()
    };
    app.store.put_user(&user).await?;
    app.finish_setup();
    crate::info!("setup finished, admin is {address}");
    ok(json!({ "token": app.create_session(&address), "user": user_json(&user) }))
}

async fn login(cx: &Cx<'_>) -> R {
    #[derive(Deserialize)]
    struct Body {
        address: String,
        password: String,
    }
    let b: Body = parse(cx.body)?;
    let ip = cx.peer.ip();
    if cx.app.throttled(ip) {
        return Err(E(429, "too many failed logins, wait fifteen minutes".into()));
    }
    match cx.app.login(&b.address, &b.password).await {
        Some(u) => {
            cx.app.clear_failures(ip);
            ok(json!({ "token": cx.app.create_session(&u.address), "user": user_json(&u) }))
        }
        None => {
            cx.app.note_failure(ip);
            tokio::time::sleep(Duration::from_millis(400)).await;
            Err(E(401, "wrong address or password".into()))
        }
    }
}

fn categories(prefs: &Prefs) -> Vec<String> {
    let mut out: Vec<String> = BUILTIN_CATEGORIES.iter().map(|c| c.to_string()).collect();
    for c in &prefs.categories {
        if !out.contains(c) {
            out.push(c.clone());
        }
    }
    out
}

async fn me(cx: &Cx<'_>, c: &Caller) -> R {
    let app = cx.app;
    let s = app.settings();
    let Some(addr) = &c.address else {
        let update = crate::update::available(app).map(|r| r.version);
        return ok(
            json!({ "user": { "address": null, "admin": true, "name": "API token" }, "hostname": s.hostname, "version": VERSION, "update": update }),
        );
    };
    let u = app.store.get_user(addr).await?.ok_or_else(not_found)?;
    let prefs = app.prefs(addr).await;
    let update = if u.admin { crate::update::available(app).map(|r| r.version) } else { None };
    let signature = crate::signature::for_user(app, &u).await.map(|r| r.html);
    ok(json!({
        "user": user_json(&u),
        "domain_signature": signature,
        "has_avatar": crate::avatar::local(app, addr).await.is_some(),
        "prefs": prefs,
        "categories": categories(&prefs),
        "hostname": s.hostname,
        "domains": s.domains,
        "version": VERSION,
        "relay": s.relay.mode,
        "update": update,
    }))
}

async fn change_password(cx: &Cx<'_>, c: &Caller, bearer: &str) -> R {
    #[derive(Deserialize)]
    struct Body {
        current: String,
        new: String,
    }
    let b: Body = parse(cx.body)?;
    let addr = c.address.clone().ok_or_else(|| bad("no account"))?;
    if b.new.chars().count() < 8 {
        return Err(bad("use at least 8 characters"));
    }
    let Some(mut u) = cx.app.login(&addr, &b.current).await else { return Err(E(403, "the current password is wrong".into())) };
    u.hash = hash_blocking(b.new).await?;
    cx.app.store.put_user(&u).await?;
    cx.app.drop_sessions_of(&addr);
    let _ = bearer;
    ok(json!({ "token": cx.app.create_session(&addr) }))
}

async fn save_prefs(cx: &Cx<'_>, c: &Caller) -> R {
    let addr = c.address.clone().ok_or_else(|| bad("no account"))?;
    let mut p: Prefs = parse(cx.body)?;
    p.categories.retain(|x| !BUILTIN_CATEGORIES.contains(&x.as_str()));
    for cat in &p.categories {
        if !settings::valid_category(cat) {
            return Err(bad(format!("'{cat}' is not a valid category name")));
        }
    }
    p.categories.dedup();
    let allowed = categories(&p);
    for r in &p.rules {
        if !allowed.contains(&r.category) {
            return Err(bad(format!("rule points to unknown category '{}'", r.category)));
        }
        if !matches!(r.field.as_str(), "from" | "to" | "subject") {
            return Err(bad("rule field must be from, to or subject"));
        }
    }
    p.blocked = p.blocked.iter().map(|b| b.trim().to_ascii_lowercase()).filter(|b| !b.is_empty()).collect();
    p.signature = p.signature.chars().take(2000).collect();
    p.signature_html = sanitize_signature(&p.signature_html);
    cx.app.save_prefs(&addr, &p).await?;
    ok(json!({ "prefs": p, "categories": categories(&p) }))
}

async fn owned(cx: &Cx<'_>, c: &Caller, id: &str) -> Result<(Summary, Vec<u8>), E> {
    let (s, raw) = cx.app.store.get(id).await?.ok_or_else(not_found)?;
    if !c.allowed(cx.app, &s.mailbox).await {
        return Err(not_found());
    }
    Ok((s, raw))
}

async fn counts(app: &App, mailbox: &str) -> Result<Value, E> {
    let all = app.store.all(mailbox, 20_000).await?;
    let mut map: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for s in &all {
        let e = map.entry(s.category.clone()).or_default();
        e.0 += 1;
        if !s.seen {
            e.1 += 1;
        }
    }
    let starred = all.iter().filter(|s| s.starred).count();
    let mut out = serde_json::Map::new();
    for (k, (total, unread)) in map {
        out.insert(k, json!({ "total": total, "unread": unread }));
    }
    out.insert("starred".into(), json!({ "total": starred, "unread": 0 }));
    Ok(Value::Object(out))
}

async fn list_mailbox(cx: &Cx<'_>, c: &Caller) -> R {
    let mb = c.mailbox(cx).await?;
    let limit: usize = cx.q("limit").and_then(|v| v.parse().ok()).unwrap_or(50).clamp(1, 500);
    let offset: usize = cx.q("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
    let category = cx.q("category");
    let q = cx.q("q").map(|v| v.to_lowercase());
    let messages = if q.is_some() || category.as_deref() == Some("starred") {
        let all = cx.app.store.all(&mb, 20_000).await?;
        all.into_iter()
            .filter(|s| category.as_deref() != Some("starred") || s.starred)
            .filter(|s| match (&category, &q) {
                (Some(cat), Some(_)) if cat != "starred" => &s.category == cat,
                _ => true,
            })
            .filter(|s| {
                q.as_ref().is_none_or(|q| {
                    s.subject.to_lowercase().contains(q)
                        || s.from.contains(q.as_str())
                        || s.from_name.to_lowercase().contains(q)
                        || s.to.to_lowercase().contains(q)
                        || s.preview.to_lowercase().contains(q)
                })
            })
            .skip(offset)
            .take(limit)
            .collect()
    } else {
        cx.app.store.list(&mb, category.as_deref(), limit, offset).await?
    };
    ok(json!({ "mailbox": mb, "messages": messages }))
}

async fn read_message(cx: &Cx<'_>, c: &Caller, id: &str) -> R {
    let (mut s, raw) = owned(cx, c, id).await?;
    if !s.seen && cx.q("peek").is_none() {
        s.seen = true;
        cx.app.store.update(&s).await?;
    }
    let p = mime::parse(&raw);
    let h = mime::headers(&raw);
    let mut inline = serde_json::Map::new();
    let mut budget: usize = 8 << 20;
    for a in &p.attachments {
        if let (Some(cid), true) = (&a.content_id, a.content_type.starts_with("image/")) {
            if a.size <= budget {
                if let Some((_, data)) = p.attachment(a.index) {
                    budget -= a.size;
                    inline.insert(cid.clone(), json!(format!("data:{};base64,{}", a.content_type, util::b64_encode(data))));
                }
            }
        }
    }
    let mut attachments = Vec::new();
    for a in p.attachments.iter().filter(|a| a.content_id.is_none() || !a.content_type.starts_with("image/")) {
        let (mut warning, mut danger) = (None, false);
        if let Some((_, data)) = p.attachment(a.index) {
            match crate::archive::inspect(data) {
                Some(crate::archive::Finding::Bomb(why)) => (warning, danger) = (Some(format!("Looks like a zip bomb: {why}")), true),
                Some(crate::archive::Finding::Note(why)) => warning = Some(format!("This archive {why}")),
                None => {}
            }
            if !danger {
                if let Some(r) = crate::virustotal::cached(cx.app, &crate::virustotal::sha256_hex(data)).await {
                    if let Some(w) = r.warning() {
                        (warning, danger) = (Some(w), r.malicious > 0);
                    }
                }
            }
        }
        attachments.push(json!({
            "index": a.index, "filename": a.filename, "content_type": a.content_type, "size": a.size,
            "content_id": a.content_id, "warning": warning, "danger": danger,
        }));
    }
    let header = |n: &str| mime::get(&h, n).map(mime::decode_words);
    ok(json!({
        "message": s,
        "text": p.text,
        "html": p.html,
        "attachments": attachments,
        "inline": inline,
        "headers": {
            "from": header("from"), "to": header("to"), "cc": header("cc"), "reply_to": header("reply-to"),
            "date": header("date"), "subject": header("subject"), "message_id": header("message-id"),
            "authentication": header("received-spf"),
        },
    }))
}

async fn patch_message(cx: &Cx<'_>, c: &Caller, id: &str) -> R {
    #[derive(Deserialize)]
    struct Body {
        category: Option<String>,
        seen: Option<bool>,
        starred: Option<bool>,
    }
    let b: Body = parse(cx.body)?;
    let app = cx.app;
    let (mut s, raw) = owned(cx, c, id).await?;
    if let Some(seen) = b.seen {
        s.seen = seen;
    }
    if let Some(starred) = b.starred {
        s.starred = starred;
    }
    if let Some(cat) = b.category {
        let prefs = app.prefs(&s.mailbox).await;
        if !categories(&prefs).contains(&cat) {
            return Err(bad(format!("unknown category '{cat}'")));
        }
        let was_spam = s.category == "spam";
        let is_spam = cat == "spam";
        if was_spam != is_spam && app.settings().spam.bayes && cat != "trash" {
            app.bayes.learn(&app.store, &raw, is_spam).await?;
        }
        s.category = cat;
    }
    app.store.update(&s).await?;
    ok(json!(s))
}

#[derive(Deserialize)]
struct Attachment {
    filename: String,
    #[serde(default)]
    content_type: String,
    data: String,
}

#[derive(Deserialize)]
struct SendBody {
    from: Option<String>,
    from_name: Option<String>,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    #[serde(default)]
    bcc: Vec<String>,
    #[serde(default)]
    subject: String,
    text: Option<String>,
    html: Option<String>,
    reply_to: Option<String>,
    in_reply_to: Option<String>,
    #[serde(default)]
    attachments: Vec<Attachment>,
    raw: Option<String>,
    account: Option<String>,
}

fn addresses(list: &[String]) -> Result<Vec<String>, E> {
    list.iter()
        .flat_map(|a| a.split([',', ';']))
        .map(|a| mime::address_in(a.trim()))
        .filter(|a| !a.is_empty())
        .map(|a| if util::valid_address(&a) { Ok(a) } else { Err(bad(format!("'{a}' is not an email address"))) })
        .collect()
}

async fn targets_for(app: &App, rcpts: &[String]) -> Result<Vec<Target>, E> {
    let relay_on = app.settings().relay.mode != RelayMode::Off;
    let mut out = Vec::new();
    for r in rcpts {
        match app.resolve(r).await {
            Resolve::Targets(t) => out.extend(t),
            Resolve::Foreign if relay_on => out.push(Target::Remote(r.clone())),
            Resolve::Foreign => return Err(bad("sending to other servers is turned off (relay mode off)")),
            Resolve::Unknown => return Err(bad(format!("there is no mailbox {r}"))),
            Resolve::TempFail(e) => return Err(E(503, e)),
        }
    }
    Ok(out)
}

async fn send(cx: &Cx<'_>, c: &Caller) -> R {
    let app = cx.app;
    let b: SendBody = parse(cx.body)?;
    let s = app.settings();
    // (account, mailbox that keeps the Sent copy)
    let external: Option<(accounts::Account, String)> = match (&b.account, &c.address) {
        (Some(id), Some(own)) => match accounts::load(app, own).await?.into_iter().find(|a| &a.id == id) {
            Some(a) => Some((a, own.clone())),
            None => {
                let shared = accounts::load_shared(app).await?;
                let s = shared.into_iter().find(|s| &s.account.id == id && s.allows(own)).ok_or_else(|| bad("unknown account"))?;
                let mailbox = s.account.email.clone();
                Some((s.account, mailbox))
            }
        },
        (Some(_), None) => return Err(bad("this token has no accounts")),
        _ => None,
    };
    // Admins may write in the name of another account; enforced here, the panel only offers it.
    let mut send_as: Option<UserRecord> = None;
    let from = match (&external, &b.from, &c.address) {
        (Some((acc, _)), _, _) => acc.email.clone(),
        (None, Some(f), Some(own)) if f.trim().to_ascii_lowercase() != *own => {
            if !c.admin {
                return Err(E(403, "you can only send as your own address".into()));
            }
            let target = f.trim().to_ascii_lowercase();
            match app.store.get_user(&target).await? {
                Some(u) if !u.disabled => send_as = Some(u),
                _ => return Err(bad(format!("there is no active account {target}"))),
            }
            if b.raw.is_some() {
                return Err(bad("sending as another account needs a composed message, not raw"));
            }
            target
        }
        (None, Some(f), _) => f.trim().to_ascii_lowercase(),
        (None, None, Some(own)) => own.clone(),
        (None, None, None) => return Err(bad("from is required with this token")),
    };
    if external.is_none() && (!util::valid_address(&from) || !s.is_local_domain(util::domain_of(&from))) {
        return Err(bad("from must be an address on one of your domains"));
    }
    let to = addresses(&b.to)?;
    let cc = addresses(&b.cc)?;
    let bcc = addresses(&b.bcc)?;
    let mut rcpts: Vec<String> = to.iter().chain(&cc).chain(&bcc).cloned().collect();
    rcpts.dedup();
    if rcpts.is_empty() {
        return Err(bad("add at least one recipient"));
    }
    let raw = match &b.raw {
        Some(r) => mime::normalize_crlf(r.as_bytes()),
        None => {
            let mut files = Vec::new();
            for a in &b.attachments {
                let data = util::b64_decode(&a.data).ok_or_else(|| bad(format!("attachment {} is not base64", a.filename)))?;
                let ctype = if a.content_type.is_empty() { "application/octet-stream" } else { clean_line(&a.content_type)? };
                files.push((clean_line(&a.filename)?.to_string(), ctype.to_string(), data));
            }
            let reply_to = b.reply_to.as_deref().map(clean_line).transpose()?;
            let in_reply_to = b.in_reply_to.as_deref().map(clean_line).transpose()?;
            mime::compose(&mime::Compose {
                hostname: &s.hostname,
                from: &from,
                from_name: b
                    .from_name
                    .as_deref()
                    .map(clean_line)
                    .transpose()?
                    .or(send_as.as_ref().map(|u| u.name.as_str()).filter(|n| !n.is_empty())),
                to: &to,
                cc: &cc,
                reply_to,
                in_reply_to,
                subject: clean_line(&b.subject)?,
                text: b.text.as_deref(),
                html: b.html.as_deref(),
                attachments: &files,
            })
        }
    };
    if raw.len() > s.max_message_bytes() {
        return Err(E(413, "message too big".into()));
    }
    if let Some((acc, sent_box)) = &external {
        accounts::send(acc, &s.hostname, &rcpts, &raw).await.map_err(|e| E(502, e.to_string()))?;
        let mut copy = format!("X-Wren-Account: {}\r\n", acc.email).into_bytes();
        copy.extend_from_slice(&raw);
        let stored = delivery::store_local(app, sent_box, &copy, &crate::spam::Verdict::default(), Some("sent")).await?;
        crate::info!("api: <{from}> sent through {} to {} recipient(s)", acc.smtp_host, rcpts.len());
        return ok(json!({ "id": stored.id, "recipients": rcpts.len() }));
    }
    let targets = targets_for(app, &rcpts).await?;
    let env = Envelope { from: from.clone(), targets, peer: None, helo: s.hostname.clone(), user: Some(from.clone()) };
    match delivery::deliver(app, &env, &raw).await {
        Ok(id) => {
            crate::info!("api: <{from}> sent to {} recipient(s), id {id}", rcpts.len());
            if let (Some(target), Some(admin)) = (&send_as, &c.address) {
                let h = mime::headers(&raw);
                let entry = crate::audit::SendAs {
                    time: util::now(),
                    admin: admin.clone(),
                    account: target.address.clone(),
                    subject: mime::decode_words(mime::get(&h, "subject").unwrap_or("")),
                    message_id: mime::get(&h, "message-id").unwrap_or("").to_string(),
                    recipients: rcpts.len(),
                };
                crate::info!("api: admin {admin} sent as {}, {}", target.address, entry.message_id);
                if let Err(e) = crate::audit::record(app, entry).await {
                    crate::error!("could not write the send-as audit entry for {}: {e}", target.address);
                }
            }
            ok(json!({ "id": id, "recipients": rcpts.len() }))
        }
        Err(Refused::Reject(m)) => Err(bad(m)),
        Err(Refused::Temp(m)) => Err(E(503, m)),
    }
}

#[derive(Deserialize)]
struct AccountBody {
    provider: String,
    email: String,
    #[serde(default)]
    username: String,
    password: String,
    imap_host: Option<String>,
    imap_port: Option<u16>,
    imap_security: Option<String>,
    smtp_host: Option<String>,
    smtp_port: Option<u16>,
    smtp_security: Option<String>,
    #[serde(default)]
    members: Vec<String>,
    #[serde(default)]
    everyone: bool,
}

/// Builds the account from the form and checks that the login works.
async fn build_account(b: &AccountBody) -> Result<accounts::Account, E> {
    let email = b.email.trim().to_ascii_lowercase();
    if !util::valid_address(&email) {
        return Err(bad("that is not an email address"));
    }
    if b.password.is_empty() {
        return Err(bad("the password is missing"));
    }
    let mut acc = accounts::Account {
        id: util::new_id(),
        provider: b.provider.clone(),
        email,
        username: clean_line(&b.username)?.to_string(),
        password: b.password.clone(),
        enabled: true,
        ..Default::default()
    };
    match accounts::preset(&b.provider) {
        Some(p) => {
            (acc.imap_host, acc.imap_port, acc.imap_security) = (p.imap.0.into(), p.imap.1, p.imap.2.into());
            (acc.smtp_host, acc.smtp_port, acc.smtp_security) = (p.smtp.0.into(), p.smtp.1, p.smtp.2.into());
            acc.verify = p.verify;
        }
        None => {
            acc.imap_host = clean_line(b.imap_host.as_deref().unwrap_or(""))?.to_string();
            acc.smtp_host = clean_line(b.smtp_host.as_deref().unwrap_or(""))?.to_string();
            if acc.imap_host.is_empty() || acc.smtp_host.is_empty() {
                return Err(bad("enter the IMAP and SMTP server"));
            }
            acc.imap_port = b.imap_port.unwrap_or(993);
            acc.smtp_port = b.smtp_port.unwrap_or(465);
            acc.imap_security = b.imap_security.clone().unwrap_or_else(|| "tls".into());
            acc.smtp_security = b.smtp_security.clone().unwrap_or_else(|| "tls".into());
            acc.verify = true;
        }
    }
    let imap = acc.connect().await.map_err(|e| bad(format!("could not log in to {}: {e}", acc.imap_host)))?;
    imap.logout().await;
    Ok(acc)
}

fn members(list: &[String]) -> Result<Vec<String>, E> {
    let mut out: Vec<String> = list.iter().map(|m| m.trim().to_ascii_lowercase()).filter(|m| !m.is_empty()).collect();
    if let Some(m) = out.iter().find(|m| !util::valid_address(m)) {
        return Err(bad(format!("'{m}' is not an address")));
    }
    out.sort();
    out.dedup();
    Ok(out)
}

async fn add_shared(cx: &Cx<'_>) -> R {
    let app = cx.app;
    let b: AccountBody = parse(cx.body)?;
    let mut list = accounts::load_shared(app).await?;
    if list.iter().any(|s| s.account.email == b.email.trim().to_ascii_lowercase()) {
        return Err(E(409, "that account is shared already".into()));
    }
    let shared = accounts::Shared { account: build_account(&b).await?, members: members(&b.members)?, everyone: b.everyone };
    list.push(shared.clone());
    accounts::save_shared(app, &list).await?;
    let (app2, id) = (app.clone(), shared.account.id.clone());
    tokio::spawn(async move {
        let _ = accounts::sync_shared(&app2, Some(&id)).await;
    });
    ok(json!(shared.public()))
}

async fn add_account(cx: &Cx<'_>, c: &Caller) -> R {
    let app = cx.app;
    let own = c.address.clone().ok_or_else(|| bad("no account"))?;
    let b: AccountBody = parse(cx.body)?;
    let mut list = accounts::load(app, &own).await?;
    if list.iter().any(|a| a.email == b.email.trim().to_ascii_lowercase()) {
        return Err(E(409, "that account is connected already".into()));
    }
    let acc = build_account(&b).await?;
    list.push(acc.clone());
    accounts::save(app, &own, &list).await?;
    let app2 = app.clone();
    let id = acc.id.clone();
    tokio::spawn(async move {
        let _ = accounts::sync_owner(&app2, &own, Some(&id)).await;
    });
    ok(json!(acc.public()))
}

struct Unsub {
    https: Option<String>,
    http: Option<String>,
    mailto: Option<String>,
}

fn unsub_targets(header: &str) -> Unsub {
    let mut u = Unsub { https: None, http: None, mailto: None };
    for part in header.split(',') {
        let p = part.trim().trim_start_matches('<').trim_end_matches('>').trim();
        if p.starts_with("https://") {
            u.https.get_or_insert(p.to_string());
        } else if p.starts_with("http://") {
            u.http.get_or_insert(p.to_string());
        } else if p.to_ascii_lowercase().starts_with("mailto:") {
            u.mailto.get_or_insert(p[7..].to_string());
        }
    }
    u
}

async fn newsletters(cx: &Cx<'_>, c: &Caller) -> R {
    let mb = c.mailbox(cx).await?;
    let prefs = cx.app.prefs(&mb).await;
    let all = cx.app.store.all(&mb, 20_000).await?;
    let mut groups: BTreeMap<String, Value> = BTreeMap::new();
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for s in all.iter().filter(|s| s.list_unsubscribe.is_some() || s.category == "newsletters") {
        *counts.entry(s.from.clone()).or_default() += 1;
        if groups.contains_key(&s.from) {
            continue;
        }
        let u = s.list_unsubscribe.as_deref().map(unsub_targets);
        groups.insert(
            s.from.clone(),
            json!({
                "sender": s.from,
                "name": s.from_name,
                "last_subject": s.subject,
                "last_received": s.received,
                "message_id": s.id,
                "can_unsubscribe": u.as_ref().is_some_and(|u| u.https.is_some() || u.http.is_some() || u.mailto.is_some()),
                "one_click": s.one_click && u.as_ref().is_some_and(|u| u.https.is_some()),
                "blocked": settings::blocked(&prefs.blocked, &s.from),
                "unsubscribed": prefs.unsubscribed.contains(&s.from),
            }),
        );
    }
    let mut list: Vec<Value> = groups
        .into_iter()
        .map(|(k, mut v)| {
            v["count"] = json!(counts.get(&k).copied().unwrap_or(0));
            v
        })
        .collect();
    list.sort_by(|a, b| b["count"].as_u64().cmp(&a["count"].as_u64()));
    ok(json!({ "senders": list }))
}

async fn unsubscribe(cx: &Cx<'_>, c: &Caller) -> R {
    #[derive(Deserialize)]
    struct Body {
        message_id: String,
        #[serde(default)]
        block: bool,
    }
    let b: Body = parse(cx.body)?;
    let app = cx.app;
    let (s, _) = owned(cx, c, &b.message_id).await?;
    let header = s.list_unsubscribe.clone().ok_or_else(|| bad("this message has no unsubscribe information"))?;
    let u = unsub_targets(&header);
    let method;
    let mut url = None;
    if let (true, Some(link)) = (s.one_click, &u.https) {
        let code =
            httpc::post(link, &[("Content-Type", "application/x-www-form-urlencoded".to_string())], b"List-Unsubscribe=One-Click", true)
                .await
                .map_err(|e| E(502, format!("the sender's server did not answer: {e}")))?;
        if !(200..300).contains(&code) {
            return Err(E(502, format!("the sender's server answered {code}")));
        }
        method = "one-click";
    } else if let Some(m) = &u.mailto {
        let (addr, params) = m.split_once('?').unwrap_or((m.as_str(), ""));
        let to = util::percent_decode(addr).to_ascii_lowercase();
        if !util::valid_address(&to) {
            return Err(bad("the unsubscribe address is not valid"));
        }
        let subject = util::query_param(params, "subject").unwrap_or_else(|| "unsubscribe".into());
        let text = util::query_param(params, "body").unwrap_or_else(|| "unsubscribe".into());
        let settings = app.settings();
        if settings.relay.mode == RelayMode::Off {
            return Err(bad("sending to other servers is off, so the unsubscribe mail cannot go out"));
        }
        let raw = mime::compose(&mime::Compose {
            hostname: &settings.hostname,
            from: &s.mailbox,
            from_name: None,
            to: std::slice::from_ref(&to),
            cc: &[],
            reply_to: None,
            in_reply_to: None,
            subject: subject.replace(['\r', '\n'], " ").trim(),
            text: Some(&text),
            html: None,
            attachments: &[],
        });
        let id = app.queue.enqueue(&s.mailbox, std::slice::from_ref(&to), &raw).await?;
        crate::info!("unsubscribe mail for {} queued as {id}", s.from);
        method = "mail";
    } else if let Some(link) = u.https.or(u.http) {
        url = Some(link);
        method = "link";
    } else {
        return Err(bad("no usable unsubscribe method"));
    }
    let mut prefs = app.prefs(&s.mailbox).await;
    if !prefs.unsubscribed.contains(&s.from) {
        prefs.unsubscribed.push(s.from.clone());
    }
    if b.block && !settings::blocked(&prefs.blocked, &s.from) {
        prefs.blocked.push(s.from.clone());
    }
    app.save_prefs(&s.mailbox, &prefs).await?;
    ok(json!({ "ok": true, "method": method, "url": url }))
}

async fn admin(cx: &Cx<'_>, c: &Caller, method: &str, segs: &[&str]) -> R {
    let app = cx.app;
    match (method, segs) {
        ("GET", ["overview"]) => {
            let s = app.settings();
            let queue = app.queue.list().await?;
            let (spam, ham) = app.bayes.counts().await;
            ok(json!({
                "version": VERSION,
                "uptime": util::now() - app.started,
                "storage": app.store.kind(),
                "hostname": s.hostname,
                "domains": s.domains,
                "relay": s.relay.mode,
                "tls": app.tls.is_some(),
                "listen": {
                    "smtp": app.cfg.smtp.listen, "submission": app.cfg.smtp.submission,
                    "implicit_tls": app.cfg.smtp.implicit_tls, "web": app.cfg.web.listen,
                },
                "stats": app.stats.snapshot(),
                "queue": {
                    "pending": queue.iter().filter(|i| i.state == crate::queue::State::Pending).count(),
                    "failed": queue.iter().filter(|i| i.state == crate::queue::State::Failed).count(),
                },
                "users": app.store.users().await?.len(),
                "mailboxes": app.store.mailboxes().await?,
                "bayes": { "spam": spam, "ham": ham },
            }))
        }
        ("GET", ["update"]) => ok(crate::update::status(app)),
        ("POST", ["update", "check"]) => {
            crate::update::check(app).await;
            ok(crate::update::status(app))
        }
        ("POST", ["update", "apply"]) => {
            let st = crate::update::status(app);
            if st["can_apply"] != json!(true) {
                return Err(match st["install"].as_str() {
                    Some("docker") => bad("wren runs in Docker: pull the new image and restart the container"),
                    Some("readonly") => bad("wren cannot write to the folder of its own binary"),
                    _ => bad("no update ready to install; check for updates first"),
                });
            }
            let a = app.clone();
            tokio::spawn(async move {
                if let Err(e) = crate::update::apply(&a).await {
                    crate::warn!("update failed: {e}");
                    a.update.lock().expect("update state").error = Some(e.to_string());
                }
            });
            ok(json!({ "started": true }))
        }
        ("GET", ["settings"]) => ok(json!(app.settings().public())),
        ("PUT", ["settings"]) => {
            let mut new: Settings = parse(cx.body)?;
            let old = app.settings();
            if new.relay.password == "********" {
                new.relay.password = old.relay.password;
            }
            if new.security.virustotal_key == "********" {
                new.security.virustotal_key = old.security.virustotal_key;
            }
            app.save_settings(new).await.map_err(|e| bad(e.to_string()))?;
            ok(json!(app.settings().public()))
        }
        ("GET", ["users"]) => {
            let users: Vec<Value> = app.store.users().await?.iter().map(user_json).collect();
            ok(json!(users))
        }
        ("POST", ["users"]) => {
            #[derive(Deserialize)]
            struct Body {
                address: String,
                password: String,
                #[serde(default)]
                name: String,
                #[serde(default)]
                admin: bool,
                #[serde(default)]
                title: String,
                #[serde(default)]
                system: bool,
            }
            let b: Body = parse(cx.body)?;
            let address = b.address.trim().to_ascii_lowercase();
            if !util::valid_address(&address) || !app.settings().is_local_domain(util::domain_of(&address)) {
                return Err(bad("the address must be on one of your domains"));
            }
            if b.password.chars().count() < 8 {
                return Err(bad("use at least 8 characters for the password"));
            }
            if app.store.get_user(&address).await?.is_some() {
                return Err(E(409, "that account exists already".into()));
            }
            let u = UserRecord {
                address,
                hash: hash_blocking(b.password).await?,
                name: clean_line(&b.name)?.to_string(),
                admin: b.admin,
                disabled: false,
                created: util::now(),
                title: clean_line(&b.title)?.chars().take(80).collect(),
                system: b.system,
            };
            app.store.put_user(&u).await?;
            ok(user_json(&u))
        }
        ("PATCH", ["users", addr]) => {
            #[derive(Deserialize)]
            struct Body {
                name: Option<String>,
                admin: Option<bool>,
                disabled: Option<bool>,
                password: Option<String>,
                title: Option<String>,
                system: Option<bool>,
            }
            let b: Body = parse(cx.body)?;
            let mut u = app.store.get_user(addr).await?.ok_or_else(not_found)?;
            let is_self = c.address.as_deref() == Some(*addr);
            if is_self && (b.admin == Some(false) || b.disabled == Some(true)) {
                return Err(bad("you cannot remove your own admin rights or disable yourself"));
            }
            if let Some(n) = b.name {
                u.name = clean_line(&n)?.to_string();
            }
            if let Some(a) = b.admin {
                u.admin = a;
            }
            if let Some(t) = b.title {
                u.title = clean_line(&t)?.chars().take(80).collect();
            }
            if let Some(s) = b.system {
                u.system = s;
            }
            if let Some(d) = b.disabled {
                u.disabled = d;
                if d {
                    app.drop_sessions_of(addr);
                }
            }
            if let Some(p) = b.password {
                if p.chars().count() < 8 {
                    return Err(bad("use at least 8 characters for the password"));
                }
                u.hash = hash_blocking(p).await?;
                app.drop_sessions_of(addr);
            }
            app.store.put_user(&u).await?;
            ok(user_json(&u))
        }
        ("DELETE", ["users", addr]) => {
            if c.address.as_deref() == Some(*addr) {
                return Err(bad("you cannot delete your own account"));
            }
            app.drop_sessions_of(addr);
            if app.store.delete_user(addr).await? { ok(json!({ "ok": true })) } else { Err(not_found()) }
        }
        ("GET", ["shared"]) => {
            let list: Vec<_> = accounts::load_shared(app).await?.iter().map(|s| s.public()).collect();
            ok(json!(list))
        }
        ("POST", ["shared"]) => add_shared(cx).await,
        ("PATCH", ["shared", id]) => {
            #[derive(Deserialize)]
            struct Body {
                members: Option<Vec<String>>,
                everyone: Option<bool>,
            }
            let b: Body = parse(cx.body)?;
            let mut list = accounts::load_shared(app).await?;
            let s = list.iter_mut().find(|s| s.account.id == *id).ok_or_else(not_found)?;
            if let Some(m) = b.members {
                s.members = members(&m)?;
            }
            if let Some(e) = b.everyone {
                s.everyone = e;
            }
            let out = s.public();
            accounts::save_shared(app, &list).await?;
            ok(json!(out))
        }
        ("DELETE", ["shared", id]) => {
            let mut list = accounts::load_shared(app).await?;
            let before = list.len();
            list.retain(|s| s.account.id != *id);
            if list.len() == before {
                return Err(not_found());
            }
            accounts::save_shared(app, &list).await?;
            ok(json!({ "ok": true }))
        }
        ("POST", ["shared", id, "sync"]) => {
            let n = accounts::sync_shared(app, Some(id)).await.map_err(|e| E(502, e.to_string()))?;
            ok(json!({ "fetched": n }))
        }
        ("GET", ["dkim"]) => {
            let mut out = Vec::new();
            for d in app.settings().domains {
                let k = crate::dkim::load(app, &d).await;
                out.push(json!({ "domain": d, "enabled": k.as_ref().is_some_and(|k| k.enabled), "exists": k.is_some(),
                    "record_name": k.as_ref().map(|k| crate::dkim::record_name(&d, k)), "record_value": k.as_ref().map(crate::dkim::record_value) }));
            }
            ok(json!(out))
        }
        ("POST", ["dkim", domain]) => {
            let domain = domain.to_ascii_lowercase();
            if !app.settings().is_local_domain(&domain) {
                return Err(not_found());
            }
            let key = tokio::task::spawn_blocking(|| crate::dkim::generate("wren")).await.map_err(|e| E(500, e.to_string()))??;
            crate::dkim::save(app, &domain, &key).await?;
            ok(json!({ "record_name": crate::dkim::record_name(&domain, &key), "record_value": crate::dkim::record_value(&key) }))
        }
        ("PATCH", ["dkim", domain]) => {
            #[derive(Deserialize)]
            struct Body {
                enabled: bool,
            }
            let b: Body = parse(cx.body)?;
            let mut k = crate::dkim::load(app, domain).await.ok_or_else(not_found)?;
            k.enabled = b.enabled;
            crate::dkim::save(app, domain, &k).await?;
            ok(json!({ "enabled": k.enabled }))
        }
        ("GET", ["audit", "send-as"]) => {
            let limit: usize = cx.q("limit").and_then(|v| v.parse().ok()).unwrap_or(200).clamp(1, 5000);
            ok(json!(crate::audit::list(app, limit).await?))
        }
        ("GET", ["signatures"]) => {
            let s = app.settings();
            let mut out = Vec::new();
            for d in &s.domains {
                out.push(signature_json(&s, d, &crate::signature::load(app, d).await));
            }
            ok(json!({ "signatures": out, "default_html": crate::signature::DEFAULT_HTML }))
        }
        ("PUT", ["signatures", domain]) => {
            #[derive(Deserialize)]
            struct Body {
                enabled: bool,
                html: String,
                banner_width: Option<u32>,
                exclude: Option<Vec<String>>,
            }
            let domain = local_domain(app, domain)?;
            let b: Body = parse(cx.body)?;
            let mut sig = crate::signature::load(app, &domain).await;
            sig.enabled = b.enabled;
            sig.html = sanitize_signature(&b.html);
            if let Some(w) = b.banner_width {
                sig.banner_width = w.clamp(50, 1200);
            }
            if let Some(x) = b.exclude {
                sig.exclude = crate::signature::clean_exclude(&domain, &x).map_err(bad)?;
            }
            crate::signature::save(app, &domain, &sig).await?;
            ok(signature_json(&app.settings(), &domain, &sig))
        }
        ("PUT", ["signatures", domain, "banner"]) => {
            #[derive(Deserialize)]
            struct Body {
                content_type: String,
                data: String,
            }
            let domain = local_domain(app, domain)?;
            let b: Body = parse(cx.body)?;
            if !crate::signature::allowed_banner(&b.content_type) {
                return Err(bad("use a PNG, JPEG or GIF picture; Outlook shows neither WebP nor SVG"));
            }
            let bytes = util::b64_decode(&b.data).ok_or_else(|| bad("the picture is not base64"))?;
            if bytes.len() > crate::signature::MAX_BANNER {
                return Err(E(413, "the banner is larger than 512 KB".into()));
            }
            let pic = crate::avatar::Picture { content_type: b.content_type, data: util::b64_encode(&bytes), fetched: util::now() };
            crate::signature::set_banner(app, &domain, Some(&pic)).await?;
            let mut sig = crate::signature::load(app, &domain).await;
            sig.banner_version = util::now().max(sig.banner_version + 1);
            crate::signature::save(app, &domain, &sig).await?;
            ok(signature_json(&app.settings(), &domain, &sig))
        }
        ("DELETE", ["signatures", domain, "banner"]) => {
            let domain = local_domain(app, domain)?;
            crate::signature::set_banner(app, &domain, None).await?;
            let mut sig = crate::signature::load(app, &domain).await;
            sig.banner_version = 0;
            crate::signature::save(app, &domain, &sig).await?;
            ok(signature_json(&app.settings(), &domain, &sig))
        }
        ("POST", ["signatures", domain, "preview"]) => {
            #[derive(Deserialize)]
            struct Body {
                html: Option<String>,
                address: Option<String>,
                banner_width: Option<u32>,
                exclude: Option<Vec<String>>,
            }
            let domain = local_domain(app, domain)?;
            let b: Body = parse(cx.body)?;
            let mut sig = crate::signature::load(app, &domain).await;
            if let Some(h) = b.html {
                sig.html = sanitize_signature(&h);
            }
            if let Some(w) = b.banner_width {
                sig.banner_width = w.clamp(50, 1200);
            }
            if let Some(x) = b.exclude {
                sig.exclude = crate::signature::clean_exclude(&domain, &x).map_err(bad)?;
            }
            let address = b.address.map(|a| a.trim().to_ascii_lowercase()).unwrap_or_default();
            let user = match app.store.get_user(&address).await? {
                Some(u) if util::domain_of(&u.address) == domain => u,
                _ => UserRecord {
                    address: format!("max@{domain}"),
                    name: "Max Mustermann".into(),
                    title: "Team".into(),
                    ..Default::default()
                },
            };
            // Same origin as the panel, so the preview shows the banner before DNS and proxy are in place.
            let banner = (sig.banner_version != 0).then(|| format!("/signature/{domain}/banner?v={}", sig.banner_version));
            let r = crate::signature::render(&sig, &domain, &user, banner.as_deref());
            let skip = if !crate::signature::for_people(&user) {
                Some("system")
            } else if crate::signature::excluded(&sig.exclude, &user.address) {
                Some("excluded")
            } else {
                None
            };
            ok(json!({ "html": r.html, "text": r.text, "applies": skip.is_none(), "skip": skip, "address": user.address }))
        }
        ("GET", ["queue"]) => ok(json!(app.queue.list().await?)),
        ("POST", ["queue", id, "retry"]) => {
            if app.queue.retry(id).await? {
                ok(json!({ "ok": true }))
            } else {
                Err(not_found())
            }
        }
        ("DELETE", ["queue", id]) => {
            if app.queue.remove(id).await? {
                ok(json!({ "ok": true }))
            } else {
                Err(not_found())
            }
        }
        ("GET", ["dns"]) => {
            let s = app.settings();
            let domains = match cx.q("domain") {
                Some(d) => vec![d.to_ascii_lowercase()],
                None => s.domains.clone(),
            };
            let mut out = Vec::new();
            for d in domains {
                out.push(dns_check(app, &s, &d).await);
            }
            ok(json!({ "hostname": s.hostname, "domains": out }))
        }
        ("POST", ["webhooks", "test"]) => {
            #[derive(Deserialize)]
            struct Body {
                id: String,
            }
            let b: Body = parse(cx.body)?;
            let hook = app.settings().webhooks.into_iter().find(|h| h.id == b.id).ok_or_else(not_found)?;
            let body = webhook::body("test", json!({ "message": "Hello from wren" }));
            match webhook::post(&hook, "test", &body).await {
                Ok(code) => ok(json!({ "status": code })),
                Err(e) => Err(E(502, e.to_string())),
            }
        }
        _ => Err(not_found()),
    }
}

fn local_domain(app: &App, domain: &str) -> Result<String, E> {
    let d = domain.to_ascii_lowercase();
    if app.settings().is_local_domain(&d) { Ok(d) } else { Err(not_found()) }
}

fn signature_json(s: &Settings, domain: &str, sig: &crate::signature::DomainSignature) -> Value {
    json!({
        "domain": domain, "enabled": sig.enabled, "html": sig.html, "banner_width": sig.banner_width, "exclude": sig.exclude,
        "banner": (sig.banner_version != 0).then(|| format!("/signature/{domain}/banner?v={}", sig.banner_version)),
        "banner_url": crate::signature::banner_url(s, domain, sig),
    })
}

async fn dns_check(app: &App, s: &Settings, domain: &str) -> Value {
    let host = &s.hostname;
    let host_ips: Vec<String> = dns::ips(app.dns, host).await.iter().map(|i| i.to_string()).collect();
    let mx: Vec<String> = match dns::mx(app.dns, domain).await {
        Ok(h) => h,
        Err(dns::MxError::Temp(e)) | Err(dns::MxError::Perm(e)) => vec![format!("({e})")],
    };
    let mx_ok = mx.iter().any(|h| h.eq_ignore_ascii_case(host));
    let txt = dns::txt(app.dns, domain).await.unwrap_or_default();
    let spf = txt.into_iter().find(|t| t.to_ascii_lowercase().starts_with("v=spf1"));
    let spf_ok = spf.as_ref().is_some_and(|r| {
        let r = r.to_ascii_lowercase();
        r.split_whitespace().any(|t| {
            let t = t.trim_start_matches(['+', '~']);
            t == "mx"
                || t == "a"
                || t == format!("a:{host}")
                || host_ips.iter().any(|ip| t.ends_with(ip.as_str()))
                || t.starts_with("include:")
        })
    });
    let dmarc = dns::txt(app.dns, &format!("_dmarc.{domain}"))
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|t| t.to_ascii_uppercase().starts_with("V=DMARC1"));
    let ip_hint = host_ips.first().cloned().unwrap_or_else(|| "your server's public IP".into());
    let smarthost = s.relay.mode == RelayMode::Smarthost;
    let spf_value =
        if smarthost { "v=spf1 mx include:<your provider's SPF domain> ~all".to_string() } else { "v=spf1 mx ~all".to_string() };
    let mut records = vec![
        json!({ "type": "A", "name": host, "value": ip_hint, "ok": !host_ips.is_empty(), "found": host_ips,
          "why": "lets other servers find your mail server by name" }),
        json!({ "type": "MX", "name": domain, "value": format!("10 {host}"), "ok": mx_ok, "found": mx,
          "why": "tells the world that mail for this domain goes to wren" }),
        json!({ "type": "TXT", "name": domain, "value": spf_value, "ok": spf_ok, "found": spf,
          "why": "SPF: which servers may send mail for this domain" }),
        json!({ "type": "TXT", "name": format!("_dmarc.{domain}"), "value": format!("v=DMARC1; p=quarantine; rua=mailto:postmaster@{domain}"),
          "ok": dmarc.is_some(), "found": dmarc, "why": "DMARC: what receivers should do with mail that fails SPF" }),
    ];
    if let Some(k) = crate::dkim::load(app, domain).await.filter(|k| k.enabled) {
        let name = crate::dkim::record_name(domain, &k);
        let found = dns::txt(app.dns, &name)
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|t| t.replace(' ', "").contains(&format!("p={}", k.public)));
        records.push(json!({ "type": "TXT", "name": name, "value": crate::dkim::record_value(&k), "ok": found.is_some(),
          "found": found.map(|_| "the key matches"), "why": "DKIM: lets receivers check that mail from this domain really comes from wren" }));
    }
    if !s.bimi_logo.is_empty() {
        let name = format!("default._bimi.{domain}");
        let value = if s.bimi_certificate.is_empty() {
            format!("v=BIMI1; l={}", s.bimi_logo)
        } else {
            format!("v=BIMI1; l={}; a={}", s.bimi_logo, s.bimi_certificate)
        };
        let found = dns::txt(app.dns, &name).await.unwrap_or_default().into_iter().find(|t| t.to_ascii_uppercase().starts_with("V=BIMI1"));
        records.push(json!({ "type": "TXT", "name": name, "value": value, "ok": found.is_some(), "found": found, "optional": true,
          "why": "optional, BIMI: Gmail and Apple Mail show this logo, with a mark certificate and DMARC set to quarantine or reject" }));
    }
    if !s.public_url.is_empty() {
        let found = dns::txt(app.dns, &format!("_wren.{domain}"))
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|t| crate::avatar::parse_record(t).is_some());
        records.push(json!({ "type": "TXT", "name": format!("_wren.{domain}"), "value": format!("v=wren1; avatar={}/avatar/", s.public_url),
          "ok": found.is_some(), "found": found, "optional": true, "why": "optional: other wren servers show your users' profile pictures" }));
    }
    json!({ "domain": domain, "records": records })
}
