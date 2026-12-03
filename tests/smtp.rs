use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use wren::app::App;
use wren::config::Config;
use wren::smtp::{self, Kind};
use wren::{api, util};

struct Server {
    app: Arc<App>,
    smtp: String,
    web: String,
    dir: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn start() -> Server {
    wren::tls::install_default_provider();
    let dir = std::env::temp_dir().join(format!("wren-e2e-{}", util::new_id()));
    let mut cfg = Config::default();
    cfg.storage.url = format!("maildir:{}", dir.join("mail").display());
    cfg.relay.queue_dir = dir.join("queue");
    cfg.smtp.allow_insecure_auth = true;
    cfg.seed.hostname = Some("mx.example.com".into());
    cfg.seed.domains = vec!["example.com".into()];
    cfg.seed.admin_email = Some("admin@example.com".into());
    cfg.seed.admin_password = Some("correct horse".into());
    let app = App::new(cfg).await.unwrap();
    let mut s = app.settings();
    s.spam.check_spf = false;
    app.save_settings(s).await.unwrap();

    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let smtp_addr = l.local_addr().unwrap().to_string();
    tokio::spawn(smtp::serve(app.clone(), l, Kind::Mx, Arc::new(Semaphore::new(16))));
    let w = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web_addr = w.local_addr().unwrap().to_string();
    tokio::spawn(api::serve(app.clone(), w));
    Server { app, smtp: smtp_addr, web: web_addr, dir }
}

struct Conn {
    r: BufReader<OwnedReadHalf>,
    w: OwnedWriteHalf,
}

impl Conn {
    async fn open(addr: &str) -> Conn {
        let (r, w) = TcpStream::connect(addr).await.unwrap().into_split();
        let mut c = Conn { r: BufReader::new(r), w };
        c.expect(220).await;
        c
    }

    async fn expect(&mut self, code: u16) -> String {
        let mut all = String::new();
        loop {
            let mut line = String::new();
            self.r.read_line(&mut line).await.unwrap();
            assert!(line.starts_with(&code.to_string()), "expected {code}, got {line:?}");
            all.push_str(&line);
            if line.as_bytes().get(3) == Some(&b' ') {
                return all;
            }
        }
    }

    async fn cmd(&mut self, line: &str, code: u16) -> String {
        self.w.write_all(format!("{line}\r\n").as_bytes()).await.unwrap();
        self.expect(code).await
    }

    async fn data(&mut self, body: &str) -> String {
        self.data_expect(body, 250).await
    }

    async fn data_expect(&mut self, body: &str, code: u16) -> String {
        self.cmd("DATA", 354).await;
        self.w.write_all(body.as_bytes()).await.unwrap();
        self.w.write_all(b"\r\n.\r\n").await.unwrap();
        self.expect(code).await
    }
}

async fn http(addr: &str, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    s.read_to_end(&mut resp).await.unwrap();
    let text = String::from_utf8_lossy(&resp);
    let status: u16 = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    let json_body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    (status, serde_json::from_str(json_body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn receives_mail_for_local_users_only() {
    let srv = start().await;
    let mut c = Conn::open(&srv.smtp).await;
    let ehlo = c.cmd("EHLO client.example.org", 250).await;
    assert!(ehlo.contains("SIZE") && ehlo.contains("PIPELINING"));
    c.cmd("MAIL FROM:<anna@example.org>", 250).await;
    c.cmd("RCPT TO:<nobody@example.com>", 550).await;
    c.cmd("RCPT TO:<someone@elsewhere.example>", 550).await;
    c.cmd("RCPT TO:<Admin@Example.com>", 250).await;
    c.data("From: Anna <anna@example.org>\r\nTo: admin@example.com\r\nSubject: Hello\r\nMessage-ID: <1@example.org>\r\nDate: Tue, 01 Dec 2026 10:00:00 +0000\r\n\r\n..starts with a dot\r\nsecond line").await;
    c.cmd("QUIT", 221).await;

    let list = srv.app.store.all("admin@example.com", 10).await.unwrap();
    assert_eq!(list.len(), 1);
    let m = &list[0];
    assert_eq!(m.subject, "Hello");
    assert_eq!(m.from, "anna@example.org");
    assert_eq!(m.category, "inbox");
    let (_, raw) = srv.app.store.get(&m.id).await.unwrap().unwrap();
    let raw = String::from_utf8(raw).unwrap();
    assert!(raw.starts_with("Return-Path: <anna@example.org>\r\n"));
    assert!(raw.contains("Received: from client.example.org"));
    assert!(raw.contains("\r\n.starts with a dot\r\n"));
}

#[tokio::test]
async fn sorts_newsletters_and_postmaster() {
    let srv = start().await;
    let mut c = Conn::open(&srv.smtp).await;
    c.cmd("EHLO list.example.net", 250).await;
    c.cmd("MAIL FROM:<news@list.example.net>", 250).await;
    c.cmd("RCPT TO:<postmaster@example.com>", 250).await;
    c.data("From: Shop <news@list.example.net>\r\nSubject: Our sale\r\nMessage-ID: <2@x>\r\nDate: Tue, 01 Dec 2026 10:00:00 +0000\r\nList-Unsubscribe: <https://list.example.net/u?id=1>, <mailto:unsub@list.example.net>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\nBuy things").await;
    let list = srv.app.store.all("admin@example.com", 10).await.unwrap();
    assert_eq!(list.len(), 1, "postmaster goes to the first admin");
    assert_eq!(list[0].category, "newsletters");
    assert!(list[0].one_click);
}

#[tokio::test]
async fn logged_in_users_can_relay() {
    let srv = start().await;
    let mut c = Conn::open(&srv.smtp).await;
    c.cmd("EHLO laptop", 250).await;
    c.cmd("AUTH PLAIN AGFkbWluQGV4YW1wbGUuY29tAHdyb25n", 535).await;
    let plain = util::b64_encode(b"\0admin@example.com\0correct horse");
    c.cmd(&format!("AUTH PLAIN {plain}"), 235).await;
    c.cmd("MAIL FROM:<someone@not-ours.example>", 553).await;
    c.cmd("MAIL FROM:<admin@example.com>", 250).await;
    c.cmd("RCPT TO:<friend@remote.example>", 250).await;
    c.data("From: admin@example.com\r\nTo: friend@remote.example\r\nSubject: Out\r\n\r\nhi").await;

    let queue = srv.app.queue.list().await.unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].rcpts, vec!["friend@remote.example"]);
    assert_eq!(queue[0].subject, "Out");
    let sent = srv.app.store.list("admin@example.com", Some("sent"), 10, 0).await.unwrap();
    assert_eq!(sent.len(), 1, "a copy lands in Sent");
}

#[tokio::test]
async fn rejects_oversized_and_out_of_order() {
    let srv = start().await;
    let mut c = Conn::open(&srv.smtp).await;
    c.cmd("MAIL FROM:<a@example.org>", 503).await;
    c.cmd("EHLO x.example.org", 250).await;
    c.cmd("RCPT TO:<admin@example.com>", 503).await;
    c.cmd("MAIL FROM:<a@example.org> SIZE=999999999999", 552).await;
    c.cmd("DATA", 503).await;
    c.cmd("NOOP", 250).await;
}

#[tokio::test]
async fn api_login_read_and_send() {
    let srv = start().await;
    let (status, setup) = http(&srv.web, "GET", "/api/setup", None, None).await;
    assert_eq!(status, 200);
    assert_eq!(setup["needs_setup"], false);
    assert_eq!(http(&srv.web, "GET", "/api/me", None, None).await.0, 401);
    let (status, _) = http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "admin@example.com", "password": "nope" }))).await;
    assert_eq!(status, 401);
    let (status, login) =
        http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "admin@example.com", "password": "correct horse" }))).await;
    assert_eq!(status, 200);
    let token = login["token"].as_str().unwrap().to_string();

    let (status, me) = http(&srv.web, "GET", "/api/me", Some(&token), None).await;
    assert_eq!(status, 200);
    assert_eq!(me["user"]["admin"], true);

    let (status, sent) = http(
        &srv.web,
        "POST",
        "/api/send",
        Some(&token),
        Some(json!({ "to": ["admin@example.com"], "subject": "Grüße", "text": "from the API", "attachments": [{ "filename": "a.txt", "content_type": "text/plain", "data": "aGVsbG8=" }] })),
    )
    .await;
    assert_eq!(status, 200, "{sent}");

    let (_, inbox) = http(&srv.web, "GET", "/api/mailbox?category=inbox", Some(&token), None).await;
    let msgs = inbox["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["subject"], "Grüße");
    assert_eq!(msgs[0]["attachments"], 1);
    let id = msgs[0]["id"].as_str().unwrap();

    let (status, msg) = http(&srv.web, "GET", &format!("/api/messages/{id}"), Some(&token), None).await;
    assert_eq!(status, 200);
    assert_eq!(msg["text"], "from the API");
    assert_eq!(msg["attachments"][0]["filename"], "a.txt");

    let (status, moved) = http(&srv.web, "PATCH", &format!("/api/messages/{id}"), Some(&token), Some(json!({ "category": "spam" }))).await;
    assert_eq!(status, 200);
    assert_eq!(moved["category"], "spam");

    let (status, overview) = http(&srv.web, "GET", "/api/admin/overview", Some(&token), None).await;
    assert_eq!(status, 200);
    assert_eq!(overview["storage"], "maildir");

    let (status, created) = http(
        &srv.web,
        "POST",
        "/api/admin/users",
        Some(&token),
        Some(json!({ "address": "anna@example.com", "password": "long enough", "name": "Anna" })),
    )
    .await;
    assert_eq!(status, 200, "{created}");
    let (_, anna) =
        http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "anna@example.com", "password": "long enough" }))).await;
    let anna = anna["token"].as_str().unwrap();
    assert_eq!(http(&srv.web, "GET", "/api/admin/overview", Some(anna), None).await.0, 403);
    assert_eq!(http(&srv.web, "GET", &format!("/api/messages/{id}"), Some(anna), None).await.0, 404, "other mailboxes stay hidden");

    let (status, page) = http(&srv.web, "GET", "/", None, None).await;
    assert_eq!(status, 200);
    assert!(page.is_null(), "the panel is HTML, not JSON");
}

#[tokio::test]
async fn shared_mailboxes_follow_membership() {
    let srv = start().await;
    let (_, admin) =
        http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "admin@example.com", "password": "correct horse" }))).await;
    let admin = admin["token"].as_str().unwrap().to_string();
    for (who, pw) in [("anna@example.com", "long enough"), ("ben@example.com", "long enough")] {
        let (status, _) = http(&srv.web, "POST", "/api/admin/users", Some(&admin), Some(json!({ "address": who, "password": pw }))).await;
        assert_eq!(status, 200);
    }
    let shared = wren::accounts::Shared {
        account: wren::accounts::Account { id: util::new_id(), email: "team@gmail.example".into(), enabled: true, ..Default::default() },
        members: vec!["anna@example.com".into()],
        everyone: false,
    };
    wren::accounts::save_shared(&srv.app, &[shared]).await.unwrap();
    let raw = b"From: client@example.org\r\nSubject: Order 7\r\n\r\nhello team\r\n";
    wren::delivery::store_local(&srv.app, "team@gmail.example", raw, &wren::spam::Verdict::default(), None).await.unwrap();

    let login = |who: &'static str| {
        let web = srv.web.clone();
        async move {
            let (_, r) = http(&web, "POST", "/api/login", None, Some(json!({ "address": who, "password": "long enough" }))).await;
            r["token"].as_str().unwrap().to_string()
        }
    };
    let anna = login("anna@example.com").await;
    let ben = login("ben@example.com").await;

    let (_, list) = http(&srv.web, "GET", "/api/shared", Some(&anna), None).await;
    assert_eq!(list[0]["email"], "team@gmail.example");
    let (_, list) = http(&srv.web, "GET", "/api/shared", Some(&ben), None).await;
    assert_eq!(list.as_array().unwrap().len(), 0);

    let (status, inbox) = http(&srv.web, "GET", "/api/mailbox?mailbox=team%40gmail.example&category=inbox", Some(&anna), None).await;
    assert_eq!(status, 200);
    let id = inbox["messages"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(http(&srv.web, "GET", &format!("/api/messages/{id}"), Some(&anna), None).await.0, 200);
    assert_eq!(http(&srv.web, "GET", "/api/mailbox?mailbox=team%40gmail.example", Some(&ben), None).await.0, 403);
    assert_eq!(http(&srv.web, "GET", &format!("/api/messages/{id}"), Some(&ben), None).await.0, 404);
    assert_eq!(
        http(&srv.web, "GET", &format!("/api/messages/{id}"), Some(&admin), None).await.0,
        404,
        "admins do not read shared mail they are not part of"
    );
    assert_eq!(
        http(&srv.web, "GET", "/api/mailbox?mailbox=anna%40example.com", Some(&admin), None).await.0,
        403,
        "admins do not read personal mailboxes"
    );
}

#[test]
fn signature_sanitizer_strips_scripts_and_handlers() {
    let dirty = r#"<b onclick="alert(1)">Luis</b><script>alert(2)</script><a href="javascript:alert(3)">x</a><img src="https://x/logo.png" onerror='y()'>"#;
    let clean = wren::api::sanitize_signature(dirty);
    assert!(
        !clean.contains("onclick") && !clean.contains("onerror") && !clean.contains("<script") && !clean.contains("javascript:"),
        "{clean}"
    );
    assert!(clean.contains("<b") && clean.contains("Luis") && clean.contains("https://x/logo.png"));
}

#[tokio::test]
async fn domain_signature_goes_on_mail_from_people() {
    let srv = start().await;
    let (_, login) =
        http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "admin@example.com", "password": "correct horse" }))).await;
    let admin = login["token"].as_str().unwrap().to_string();
    let (status, _) =
        http(&srv.web, "PATCH", "/api/admin/users/admin@example.com", Some(&admin), Some(json!({ "name": "Ada", "title": "Boss" }))).await;
    assert_eq!(status, 200);
    let (status, _) = http(
        &srv.web,
        "POST",
        "/api/admin/users",
        Some(&admin),
        Some(json!({ "address": "no-reply@example.com", "password": "long enough" })),
    )
    .await;
    assert_eq!(status, 200);
    let (status, list) = http(&srv.web, "GET", "/api/admin/signatures", Some(&admin), None).await;
    assert_eq!(status, 200);
    assert_eq!(list["signatures"][0]["enabled"], false);
    let html = "<b>{name}</b> {role} <a href=\"mailto:{email}\">{email}</a> {banner}<script>x()</script>";
    let (status, saved) =
        http(&srv.web, "PUT", "/api/admin/signatures/example.com", Some(&admin), Some(json!({ "enabled": true, "html": html }))).await;
    assert_eq!(status, 200, "{saved}");
    assert!(!saved["html"].as_str().unwrap().contains("<script"));
    let png = util::b64_encode(b"\x89PNG\r\n\x1a\nfake");
    let (status, saved) = http(
        &srv.web,
        "PUT",
        "/api/admin/signatures/example.com/banner",
        Some(&admin),
        Some(json!({ "content_type": "image/png", "data": png })),
    )
    .await;
    assert_eq!(status, 200);
    let banner = saved["banner_url"].as_str().unwrap().to_string();
    assert!(banner.starts_with("https://mx.example.com/signature/example.com/banner?v="), "{banner}");
    assert_eq!(http(&srv.web, "GET", "/signature/example.com/banner", None, None).await.0, 200);
    let (status, preview) =
        http(&srv.web, "POST", "/api/admin/signatures/example.com/preview", Some(&admin), Some(json!({ "address": "admin@example.com" })))
            .await;
    assert_eq!(status, 200);
    assert!(preview["html"].as_str().unwrap().contains("<b>Ada</b> Boss"));

    // Submission: a plain text mail becomes text plus HTML, both with the signature.
    let mut c = Conn::open(&srv.smtp).await;
    c.cmd("EHLO laptop", 250).await;
    c.cmd(&format!("AUTH PLAIN {}", util::b64_encode(b"\0admin@example.com\0correct horse")), 235).await;
    c.cmd("MAIL FROM:<admin@example.com>", 250).await;
    c.cmd("RCPT TO:<friend@remote.example>", 250).await;
    c.data("From: Ada <admin@example.com>\r\nTo: friend@remote.example\r\nSubject: Out\r\n\r\nhello").await;
    let item = &srv.app.queue.list().await.unwrap()[0];
    let raw = srv.app.queue.raw(&item.id).await.unwrap();
    let p = wren::mime::parse(&raw);
    assert!(p.text.as_deref().unwrap().contains("hello\r\n\r\n-- \r\nAda Boss admin@example.com"), "{:?}", p.text);
    let body = p.html.unwrap();
    assert!(body.contains("wren-signature") && body.contains(&banner), "{body}");
    let sent = srv.app.store.list("admin@example.com", Some("sent"), 10, 0).await.unwrap();
    let (_, copy) = srv.app.store.get(&sent[0].id).await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&copy).contains("multipart/alternative"), "the Sent copy has it too");

    // Replies that quote it, system senders and automatic mail stay as they are.
    c.cmd("MAIL FROM:<admin@example.com>", 250).await;
    c.cmd("RCPT TO:<admin@example.com>", 250).await;
    c.data("From: admin@example.com\r\nTo: admin@example.com\r\nSubject: Re: Out\r\n\r\nok\r\n> -- \r\n> Ada Boss admin@example.com").await;
    c.cmd("MAIL FROM:<admin@example.com>", 250).await;
    c.cmd("RCPT TO:<admin@example.com>", 250).await;
    c.data("From: admin@example.com\r\nTo: admin@example.com\r\nSubject: Away\r\nAuto-Submitted: auto-replied\r\n\r\nback monday").await;
    c.cmd("QUIT", 221).await;
    let mut c = Conn::open(&srv.smtp).await;
    c.cmd("EHLO api", 250).await;
    c.cmd(&format!("AUTH PLAIN {}", util::b64_encode(b"\0no-reply@example.com\0long enough")), 235).await;
    c.cmd("MAIL FROM:<no-reply@example.com>", 250).await;
    c.cmd("RCPT TO:<admin@example.com>", 250).await;
    c.data("From: no-reply@example.com\r\nTo: admin@example.com\r\nSubject: Verify\r\n\r\ncode 123").await;
    let received = srv.app.store.all("admin@example.com", 20).await.unwrap();
    assert_eq!(received.iter().filter(|m| m.category != "sent").count(), 3);
    for m in received.iter().filter(|m| m.category != "sent") {
        let (_, raw) = srv.app.store.get(&m.id).await.unwrap().unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("multipart/alternative"), "{} got a signature", m.subject);
    }

    let (_, anna) =
        http(&srv.web, "POST", "/api/admin/users", Some(&admin), Some(json!({ "address": "anna@example.com", "password": "long enough" })))
            .await;
    assert_eq!(anna["system"], false);
    let (_, login) =
        http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "anna@example.com", "password": "long enough" }))).await;
    let anna = login["token"].as_str().unwrap();
    let (_, me) = http(&srv.web, "GET", "/api/me", Some(anna), None).await;
    assert!(me["domain_signature"].as_str().unwrap().contains("anna@example.com"));
    assert_eq!(
        http(&srv.web, "PUT", "/api/admin/signatures/example.com", Some(anna), Some(json!({ "enabled": false, "html": "" }))).await.0,
        403
    );
}

#[tokio::test]
async fn admins_send_as_other_accounts_and_it_is_logged() {
    let srv = start().await;
    let (_, login) =
        http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "admin@example.com", "password": "correct horse" }))).await;
    let admin = login["token"].as_str().unwrap().to_string();
    let (status, _) = http(
        &srv.web,
        "POST",
        "/api/admin/users",
        Some(&admin),
        Some(json!({ "address": "anna@example.com", "password": "long enough", "name": "Anna" })),
    )
    .await;
    assert_eq!(status, 200);
    let (_, login) =
        http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "anna@example.com", "password": "long enough" }))).await;
    let anna = login["token"].as_str().unwrap().to_string();

    let mail = |from: &str| json!({ "from": from, "to": ["friend@remote.example"], "subject": "Team news", "text": "hello" });
    let (status, _) = http(&srv.web, "POST", "/api/send", Some(&anna), Some(mail("admin@example.com"))).await;
    assert_eq!(status, 403, "only admins send as someone else");
    let (status, _) = http(&srv.web, "POST", "/api/send", Some(&admin), Some(mail("ghost@example.com"))).await;
    assert_eq!(status, 400, "the account has to exist");
    let (status, sent) = http(&srv.web, "POST", "/api/send", Some(&admin), Some(mail("anna@example.com"))).await;
    assert_eq!(status, 200, "{sent}");

    let raw = srv.app.queue.raw(&srv.app.queue.list().await.unwrap()[0].id).await.unwrap();
    let h = wren::mime::headers(&raw);
    assert_eq!(wren::mime::get(&h, "from"), Some("Anna <anna@example.com>"));
    assert_eq!(srv.app.store.list("anna@example.com", Some("sent"), 10, 0).await.unwrap().len(), 1, "Sent copy goes to Anna");
    assert!(srv.app.store.list("admin@example.com", Some("sent"), 10, 0).await.unwrap().is_empty());

    let (status, log) = http(&srv.web, "GET", "/api/admin/audit/send-as", Some(&admin), None).await;
    assert_eq!(status, 200);
    let log = log.as_array().unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["admin"], "admin@example.com");
    assert_eq!(log[0]["account"], "anna@example.com");
    assert_eq!(log[0]["subject"], "Team news");
    assert_eq!(log[0]["message_id"].as_str().unwrap(), wren::mime::get(&h, "message-id").unwrap());
    assert_eq!(http(&srv.web, "GET", "/api/admin/audit/send-as", Some(&anna), None).await.0, 403);
}

#[tokio::test]
async fn submission_only_sends_as_own_address_or_alias() {
    let srv = start().await;
    let (_, login) =
        http(&srv.web, "POST", "/api/login", None, Some(json!({ "address": "admin@example.com", "password": "correct horse" }))).await;
    let admin = login["token"].as_str().unwrap().to_string();
    let (status, _) =
        http(&srv.web, "POST", "/api/admin/users", Some(&admin), Some(json!({ "address": "anna@example.com", "password": "long enough" })))
            .await;
    assert_eq!(status, 200);
    let mut s = srv.app.settings();
    s.aliases.insert("team@example.com".into(), "anna@example.com".into());
    srv.app.save_settings(s).await.unwrap();

    let mut c = Conn::open(&srv.smtp).await;
    c.cmd("EHLO laptop", 250).await;
    c.cmd(&format!("AUTH PLAIN {}", util::b64_encode(b"\0anna@example.com\0long enough")), 235).await;
    c.cmd("MAIL FROM:<admin@example.com>", 553).await;
    c.cmd("MAIL FROM:<anna@example.com>", 250).await;
    c.cmd("RCPT TO:<friend@remote.example>", 250).await;
    let refused = c.data_expect("From: Boss <admin@example.com>\r\nTo: friend@remote.example\r\nSubject: Fake\r\n\r\nhi", 550).await;
    assert!(refused.contains("From header"), "{refused}");
    c.cmd("MAIL FROM:<team@example.com>", 250).await;
    c.cmd("RCPT TO:<friend@remote.example>", 250).await;
    c.data("From: Team <team@example.com>\r\nTo: friend@remote.example\r\nSubject: From the team\r\n\r\nhi").await;
    c.cmd("MAIL FROM:<>", 250).await;
    c.cmd("RCPT TO:<friend@remote.example>", 250).await;
    c.data_expect("To: friend@remote.example\r\nSubject: No From\r\n\r\nhi", 550).await;
    c.cmd("QUIT", 221).await;

    let mut c = Conn::open(&srv.smtp).await;
    c.cmd("EHLO laptop", 250).await;
    c.cmd(&format!("AUTH PLAIN {}", util::b64_encode(b"\0admin@example.com\0correct horse")), 235).await;
    c.cmd("MAIL FROM:<anna@example.com>", 553).await;
    c.cmd("QUIT", 221).await;

    let queue = srv.app.queue.list().await.unwrap();
    assert_eq!(queue.len(), 1, "only the alias mail went out");
    assert_eq!(queue[0].subject, "From the team");
}
