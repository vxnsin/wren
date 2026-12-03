use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use wren::app::{App, hash_blocking};
use wren::config::Config;
use wren::smtp::{self, Kind};
use wren::store::{Store, UserRecord};
use wren::{Res, VERSION, api, auth, log, queue, tls, util};

const HELP: &str = "wren, a small mail server

usage: wren [--config wren.toml] <command>

commands:
  run                      start the server (default)
  health                   exit 0 if the running server answers on its web port
  user list                list accounts
  user add <address>       create an account (--admin for an admin); password from WREN_PASSWORD or stdin
  user passwd <address>    set a new password
  user del <address>       delete an account, its mail stays
  hash                     print an argon2 hash of a password read from stdin
  example-config           print a commented wren.toml
  version                  print the version";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut config: Option<PathBuf> = None;
    if let Some(i) = args.iter().position(|a| a == "-c" || a == "--config") {
        if i + 1 >= args.len() {
            eprintln!("wren: --config needs a path");
            return ExitCode::from(2);
        }
        config = Some(args.remove(i + 1).into());
        args.remove(i);
    }
    let cmd = args.first().cloned().unwrap_or_else(|| "run".into());
    match cmd.as_str() {
        "version" | "--version" | "-V" => {
            println!("wren {VERSION}");
            return ExitCode::SUCCESS;
        }
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        "example-config" => {
            print!("{}", wren::config::EXAMPLE);
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    tls::install_default_provider();
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("wren: {e}");
            return ExitCode::FAILURE;
        }
    };
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();
    let result = rt.block_on(async move {
        match cmd.as_str() {
            "run" => run(config.as_deref()).await,
            "health" => health(config.as_deref()).await,
            "user" => user(config.as_deref(), &rest).await,
            "hash" => {
                let pw = read_password()?;
                println!("{}", auth::hash(&pw)?);
                Ok(())
            }
            other => Err(format!("unknown command '{other}', see `wren help`").into()),
        }
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wren: {e}");
            ExitCode::FAILURE
        }
    }
}

fn read_password() -> Res<String> {
    if let Ok(p) = std::env::var("WREN_PASSWORD") {
        return Ok(p);
    }
    eprint!("password: ");
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let pw = line.trim_end_matches(['\r', '\n']).to_string();
    if pw.chars().count() < 8 {
        return Err("use at least 8 characters".into());
    }
    Ok(pw)
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn panel_url(listen: &str) -> String {
    let local = listen.replace("0.0.0.0", "localhost").replace("[::]", "localhost");
    format!("http://{local}")
}

async fn run(path: Option<&Path>) -> Res<()> {
    if let Some(secs) = std::env::var("WREN_RESTART_DELAY").ok().and_then(|s| s.parse().ok()) {
        // Started by an update on Windows: give the old process time to let go of the ports.
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }
    let cfg = Config::load(path)?;
    log::set_level(&cfg.log_level);
    let app = App::new(cfg).await?;
    let limit = Arc::new(Semaphore::new(app.cfg.smtp.max_connections.max(1)));
    let mut rows: Vec<(String, String)> = Vec::new();
    let listeners =
        [(&app.cfg.smtp.listen, Kind::Mx), (&app.cfg.smtp.submission, Kind::Submission), (&app.cfg.smtp.implicit_tls, Kind::Implicit)];
    for (list, kind) in listeners {
        for addr in list.iter() {
            let l = TcpListener::bind(addr).await.map_err(|e| format!("cannot listen on {addr} for {}: {e}", kind.label()))?;
            let note = match kind {
                Kind::Submission if app.tls.is_none() && !app.cfg.smtp.allow_insecure_auth => "  (no TLS configured, logins are refused)",
                Kind::Submission => "  starttls + login",
                Kind::Implicit => "  tls + login",
                Kind::Mx if app.tls.is_some() => "  starttls",
                Kind::Mx => "",
            };
            rows.push((kind.label().into(), format!("{}{note}", l.local_addr()?)));
            tokio::spawn(smtp::serve(app.clone(), l, kind, limit.clone()));
        }
    }
    if !app.cfg.web.listen.is_empty() {
        let l = TcpListener::bind(&app.cfg.web.listen)
            .await
            .map_err(|e| format!("cannot listen on {} for the web panel: {e}", app.cfg.web.listen))?;
        rows.push(("web panel".into(), panel_url(&l.local_addr()?.to_string())));
        tokio::spawn(api::serve(app.clone(), l));
    }
    tokio::spawn(queue::run(app.clone()));
    tokio::spawn(wren::accounts::run(app.clone()));
    tokio::spawn(wren::update::run(app.clone()));
    if app.store.cached() {
        let a = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if let Err(e) = a.store.flush().await {
                    wren::warn!("cache flush: {e}");
                }
            }
        });
    }

    let s = app.settings();
    rows.push(("storage".into(), format!("{} ({})", app.store.kind(), util::mask_url(&app.cfg.storage.url))));
    if app.store.cached() {
        rows.push(("cache".into(), util::mask_url(&app.cfg.storage.cache)));
    }
    rows.push(("relay".into(), format!("{:?}", s.relay.mode).to_lowercase()));
    rows.push(("hostname".into(), s.hostname.clone()));
    rows.push(("domains".into(), if s.domains.is_empty() { "(none yet)".into() } else { s.domains.join(", ") }));
    let (o, d, r) = if log::color() { ("\x1b[38;5;208m", "\x1b[90m", "\x1b[0m") } else { ("", "", "") };
    println!();
    println!("  {o}wren{r} {d}{VERSION}{r}");
    println!();
    for (k, v) in &rows {
        println!("  {d}{k:<12}{r} {v}");
    }
    if let Some(code) = app.setup_code() {
        println!();
        println!("  {o}setup code   {code}{r}");
        println!("  {d}open the web panel and enter this code to create the admin account{r}");
    }
    println!();
    wren::info!("ready");
    let restart = tokio::select! {
        _ = shutdown_signal() => false,
        _ = app.restart.notified() => true,
    };
    wren::info!("stopping");
    if let Err(e) = app.store.flush().await {
        wren::warn!("cache flush on shutdown: {e}");
    }
    if restart {
        if let Err(e) = app.hand_over_sessions().await {
            wren::warn!("keeping logins across the restart: {e}");
        }
        wren::update::restart()?;
    }
    Ok(())
}

async fn health(path: Option<&Path>) -> Res<()> {
    let cfg = Config::load(path)?;
    let addr = cfg.web.listen.replace("0.0.0.0", "127.0.0.1").replace("[::]", "[::1]");
    let mut s = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&addr)).await.map_err(|_| "timed out")??;
    s.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await?;
    let mut buf = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf)).await.map_err(|_| "timed out")??;
    let head = String::from_utf8_lossy(&buf[..n]);
    if head.lines().next().is_some_and(|l| l.contains(" 200")) {
        println!("ok");
        Ok(())
    } else {
        Err(format!("unhealthy: {}", head.lines().next().unwrap_or("no answer")).into())
    }
}

async fn user(path: Option<&Path>, args: &[String]) -> Res<()> {
    let cfg = Config::load(path)?;
    let store = Store::from_config(&cfg.storage).await?;
    let sub = args.first().map(String::as_str).unwrap_or("list");
    let address = args.get(1).map(|a| a.trim().to_ascii_lowercase());
    match (sub, address) {
        ("list", _) => {
            for u in store.users().await? {
                println!("{}{}{}", u.address, if u.admin { "  admin" } else { "" }, if u.disabled { "  disabled" } else { "" });
            }
            Ok(())
        }
        ("add", Some(a)) => {
            if !util::valid_address(&a) {
                return Err(format!("'{a}' is not an email address").into());
            }
            if store.get_user(&a).await?.is_some() {
                return Err(format!("{a} exists already").into());
            }
            let hash = hash_blocking(read_password()?).await?;
            let admin = args.iter().any(|x| x == "--admin");
            store
                .put_user(&UserRecord {
                    address: a.clone(),
                    hash,
                    name: String::new(),
                    admin,
                    disabled: false,
                    created: util::now(),
                    ..Default::default()
                })
                .await?;
            println!("created {a}{}", if admin { " (admin)" } else { "" });
            Ok(())
        }
        ("passwd", Some(a)) => {
            let mut u = store.get_user(&a).await?.ok_or_else(|| format!("no account {a}"))?;
            u.hash = hash_blocking(read_password()?).await?;
            store.put_user(&u).await?;
            println!("password for {a} changed, restart wren to end its open sessions");
            Ok(())
        }
        ("del", Some(a)) => {
            if store.delete_user(&a).await? {
                println!("deleted {a}");
                Ok(())
            } else {
                Err(format!("no account {a}").into())
            }
        }
        _ => Err("usage: wren user list | add <address> [--admin] | passwd <address> | del <address>".into()),
    }
}
