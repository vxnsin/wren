use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::Res;

/// Startup configuration from `wren.toml` and `WREN_*` variables. Everything a running
/// server can change lives in [`crate::settings::Settings`] and is edited in the web panel.
#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub log_level: String,
    pub smtp: Smtp,
    pub tls: Option<Tls>,
    pub storage: Storage,
    pub relay: Relay,
    pub web: Web,
    pub seed: Seed,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Smtp {
    pub listen: Vec<String>,
    pub submission: Vec<String>,
    pub implicit_tls: Vec<String>,
    pub max_connections: usize,
    pub allow_insecure_auth: bool,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Tls {
    pub cert: PathBuf,
    pub key: PathBuf,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Storage {
    pub url: String,
    pub prefix: String,
    /// Optional Redis-compatible cache in front of `url`.
    pub cache: String,
    /// Seconds a cached message, user or setting stays.
    pub cache_ttl: u64,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Relay {
    pub queue_dir: PathBuf,
    pub give_up_hours: u64,
    pub dns: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Web {
    pub listen: String,
    pub token: Option<String>,
}

/// Values used once, on the very first start, before the setup wizard has run.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Seed {
    pub hostname: Option<String>,
    pub domains: Vec<String>,
    pub admin_email: Option<String>,
    pub admin_password: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            log_level: "info".into(),
            smtp: Smtp::default(),
            tls: None,
            storage: Storage::default(),
            relay: Relay::default(),
            web: Web::default(),
            seed: Seed::default(),
        }
    }
}

impl Default for Smtp {
    fn default() -> Self {
        Self {
            listen: vec!["0.0.0.0:2525".into()],
            submission: Vec::new(),
            implicit_tls: Vec::new(),
            max_connections: 512,
            allow_insecure_auth: false,
        }
    }
}

impl Default for Storage {
    fn default() -> Self {
        Self { url: "maildir:./data".into(), prefix: "wren:".into(), cache: String::new(), cache_ttl: 3600 }
    }
}

impl Default for Relay {
    fn default() -> Self {
        Self { queue_dir: PathBuf::from("./queue"), give_up_hours: 48, dns: None }
    }
}

impl Default for Web {
    fn default() -> Self {
        Self { listen: "127.0.0.1:8025".into(), token: None }
    }
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn list(v: &str) -> Vec<String> {
    v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn flag(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

impl Config {
    pub fn load(path: Option<&Path>) -> Res<Config> {
        let explicit = path.map(PathBuf::from).or_else(|| env("WREN_CONFIG").map(PathBuf::from));
        let mut cfg = match explicit {
            Some(p) => Self::parse(&std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?)?,
            None if Path::new("wren.toml").exists() => Self::parse(&std::fs::read_to_string("wren.toml")?)?,
            None => Config::default(),
        };
        cfg.apply_env()?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn parse(text: &str) -> Res<Config> {
        toml::from_str(text).map_err(|e| format!("config: {e}").into())
    }

    pub fn apply_env(&mut self) -> Res<()> {
        if let Some(v) = env("WREN_LOG") {
            self.log_level = v;
        }
        if let Some(v) = env("WREN_SMTP_LISTEN") {
            self.smtp.listen = list(&v);
        }
        if let Some(v) = env("WREN_SUBMISSION_LISTEN") {
            self.smtp.submission = list(&v);
        }
        if let Some(v) = env("WREN_TLS_LISTEN") {
            self.smtp.implicit_tls = list(&v);
        }
        if let Some(v) = env("WREN_ALLOW_INSECURE_AUTH") {
            self.smtp.allow_insecure_auth = flag(&v);
        }
        if let (Some(cert), Some(key)) = (env("WREN_TLS_CERT"), env("WREN_TLS_KEY")) {
            self.tls = Some(Tls { cert: cert.into(), key: key.into() });
        }
        if let Some(v) = env("WREN_STORAGE") {
            self.storage.url = v;
        }
        if let Some(v) = env("WREN_STORAGE_PREFIX") {
            self.storage.prefix = v;
        }
        if let Some(v) = env("WREN_CACHE") {
            self.storage.cache = v;
        }
        if let Some(v) = env("WREN_CACHE_TTL") {
            self.storage.cache_ttl = v.parse().map_err(|_| format!("WREN_CACHE_TTL must be a number of seconds, not '{v}'"))?;
        }
        if let Some(v) = env("WREN_QUEUE_DIR") {
            self.relay.queue_dir = v.into();
        }
        if let Some(v) = env("WREN_DNS") {
            self.relay.dns = Some(v);
        }
        if let Ok(v) = std::env::var("WREN_WEB_LISTEN") {
            self.web.listen = v;
        }
        if let Some(v) = env("WREN_API_TOKEN") {
            self.web.token = Some(v);
        }
        if let Some(v) = env("WREN_HOSTNAME") {
            self.seed.hostname = Some(v);
        }
        if let Some(v) = env("WREN_DOMAINS") {
            self.seed.domains = list(&v);
        }
        if let Some(v) = env("WREN_ADMIN_EMAIL") {
            self.seed.admin_email = Some(v);
        }
        if let Some(v) = env("WREN_ADMIN_PASSWORD") {
            self.seed.admin_password = Some(v);
        }
        Ok(())
    }

    pub fn validate(&mut self) -> Res<()> {
        if self.web.token.as_deref().is_some_and(|t| t.trim().is_empty()) {
            self.web.token = None;
        }
        if self.tls.is_none() && !self.smtp.implicit_tls.is_empty() {
            return Err("smtp.implicit_tls needs a [tls] section with cert and key".into());
        }
        Ok(())
    }
}

pub const EXAMPLE: &str = include_str!("../wren.example.toml");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_parses() {
        let mut cfg = Config::parse(EXAMPLE).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.web.listen, "0.0.0.0:8025");
    }

    #[test]
    fn defaults_without_file() {
        let cfg = Config::default();
        assert_eq!(cfg.smtp.listen, vec!["0.0.0.0:2525"]);
        assert_eq!(cfg.storage.url, "maildir:./data");
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(Config::parse("log_levle = \"x\"").is_err());
    }

    #[test]
    fn implicit_tls_needs_cert() {
        let mut cfg = Config::parse("[smtp]\nimplicit_tls = [\"0.0.0.0:465\"]").unwrap();
        assert!(cfg.validate().is_err());
    }
}
