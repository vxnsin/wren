use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::util;

pub const BUILTIN_CATEGORIES: [&str; 6] = ["inbox", "newsletters", "notifications", "spam", "sent", "trash"];

/// Everything the web panel can change at runtime. Stored as JSON under the `settings` key.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub hostname: String,
    pub domains: Vec<String>,
    pub aliases: BTreeMap<String, String>,
    pub catch_all: Option<String>,
    pub max_message_mb: u64,
    pub max_recipients: usize,
    pub relay: RelaySettings,
    pub spam: SpamSettings,
    pub webhooks: Vec<Webhook>,
    /// Where other servers reach this panel, e.g. https://mail.example.com; enables shared profile pictures.
    pub public_url: String,
    /// Optional BIMI logo (SVG Tiny PS over HTTPS) and the mark certificate for it.
    pub bimi_logo: String,
    pub bimi_certificate: String,
    pub updates: UpdateSettings,
    pub security: SecuritySettings,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SecuritySettings {
    /// Optional; attachments are then looked up by hash on VirusTotal.
    pub virustotal_key: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
#[serde(default)]
pub struct UpdateSettings {
    /// Ask GitHub for new releases every six hours and tell the admins.
    pub check: bool,
    /// Install them right away where wren can replace its own binary.
    pub auto: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { check: true, auto: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RelayMode {
    Off,
    #[default]
    Direct,
    Smarthost,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct RelaySettings {
    pub mode: RelayMode,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// "auto", "implicit", "starttls" or "none"
    pub tls: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct SpamSettings {
    pub enabled: bool,
    pub threshold: f32,
    /// Reject during SMTP above this score; 0 keeps everything.
    pub reject_above: f32,
    pub check_spf: bool,
    pub dnsbl: Vec<String>,
    pub bayes: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Webhook {
    pub id: String,
    pub url: String,
    pub events: Vec<String>,
    pub secret: String,
    pub enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hostname: "localhost".into(),
            domains: Vec::new(),
            aliases: BTreeMap::new(),
            catch_all: None,
            max_message_mb: 25,
            max_recipients: 100,
            relay: RelaySettings::default(),
            spam: SpamSettings::default(),
            webhooks: Vec::new(),
            public_url: String::new(),
            bimi_logo: String::new(),
            bimi_certificate: String::new(),
            updates: UpdateSettings::default(),
            security: SecuritySettings::default(),
        }
    }
}

impl Default for SpamSettings {
    fn default() -> Self {
        Self { enabled: true, threshold: 5.0, reject_above: 0.0, check_spf: true, dnsbl: Vec::new(), bayes: true }
    }
}

impl Settings {
    pub fn seed(cfg: &Config) -> Settings {
        let mut s = Settings::default();
        if let Some(h) = &cfg.seed.hostname {
            s.hostname = h.clone();
        } else if let Some(h) = std::env::var("HOSTNAME").ok().filter(|h| h.contains('.')) {
            s.hostname = h;
        }
        s.domains = cfg.seed.domains.clone();
        s.normalize();
        s
    }

    pub fn normalize(&mut self) {
        self.hostname = self.hostname.trim().trim_end_matches('.').to_ascii_lowercase();
        if self.hostname.is_empty() {
            self.hostname = "localhost".into();
        }
        let mut domains: Vec<String> =
            self.domains.iter().map(|d| d.trim().trim_end_matches('.').to_ascii_lowercase()).filter(|d| !d.is_empty()).collect();
        domains.dedup();
        self.domains = domains;
        self.aliases = std::mem::take(&mut self.aliases)
            .into_iter()
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase()))
            .filter(|(k, v)| !k.is_empty() && !v.is_empty())
            .collect();
        self.catch_all = self.catch_all.take().map(|c| c.trim().to_ascii_lowercase()).filter(|c| !c.is_empty());
        self.max_message_mb = self.max_message_mb.clamp(1, 1024);
        self.max_recipients = self.max_recipients.clamp(1, 10_000);
        self.relay.host = self.relay.host.trim().to_string();
        self.public_url = self.public_url.trim().trim_end_matches('/').to_string();
        if self.relay.tls.is_empty() {
            self.relay.tls = "auto".into();
        }
        for w in &mut self.webhooks {
            if w.id.is_empty() {
                w.id = util::new_id();
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        for d in &self.domains {
            if !util::valid_address(&format!("x@{d}")) || (!d.contains('.') && d != "localhost") {
                return Err(format!("'{d}' is not a domain"));
            }
        }
        if self.relay.mode == RelayMode::Smarthost && self.relay.host.is_empty() {
            return Err("a smarthost needs a host".into());
        }
        for w in &self.webhooks {
            if !(w.url.starts_with("http://") || w.url.starts_with("https://")) {
                return Err(format!("webhook url '{}' must start with http:// or https://", w.url));
            }
        }
        Ok(())
    }

    pub fn is_local_domain(&self, domain: &str) -> bool {
        self.domains.iter().any(|d| d.eq_ignore_ascii_case(domain))
    }

    /// A logged-in account may send as itself and as every alias that delivers to it.
    pub fn may_send_as(&self, user: &str, addr: &str) -> bool {
        let addr = addr.trim().to_ascii_lowercase();
        addr == user || self.aliases.get(&addr).is_some_and(|targets| targets.split(',').any(|t| t.trim().eq_ignore_ascii_case(user)))
    }

    pub fn max_message_bytes(&self) -> usize {
        (self.max_message_mb as usize).saturating_mul(1024 * 1024)
    }

    /// Without secrets, for the panel.
    pub fn public(&self) -> Settings {
        let mut s = self.clone();
        if !s.relay.password.is_empty() {
            s.relay.password = "********".into();
        }
        if !s.security.virustotal_key.is_empty() {
            s.security.virustotal_key = "********".into();
        }
        s
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Prefs {
    pub categories: Vec<String>,
    pub rules: Vec<Rule>,
    pub blocked: Vec<String>,
    pub unsubscribed: Vec<String>,
    pub load_images: bool,
    pub signature: String,
    pub signature_html: String,
    /// Let other wren servers fetch this account's profile picture.
    pub avatar_public: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Rule {
    /// "from", "to" or "subject"
    pub field: String,
    pub contains: String,
    pub category: String,
}

pub fn valid_category(c: &str) -> bool {
    !c.is_empty() && c.len() <= 40 && c.chars().all(|ch| ch.is_alphanumeric() || " -_.".contains(ch))
}

pub fn blocked(list: &[String], sender: &str) -> bool {
    let domain = util::domain_of(sender);
    list.iter().any(|b| {
        let b = b.trim().to_ascii_lowercase();
        if b.contains('@') && !b.starts_with('@') {
            b == sender
        } else {
            let d = b.trim_start_matches('@');
            !d.is_empty() && (domain == d || domain.ends_with(&format!(".{d}")))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        let mut s =
            Settings { hostname: " Mail.Example.COM. ".into(), domains: vec!["Example.com".into(), "".into()], ..Default::default() };
        s.normalize();
        assert_eq!(s.hostname, "mail.example.com");
        assert_eq!(s.domains, vec!["example.com"]);
        assert!(s.validate().is_ok());
        s.domains.push("not a domain".into());
        assert!(s.validate().is_err());
    }

    #[test]
    fn blocks_senders() {
        let list = vec!["spam@shop.com".to_string(), "@news.example".to_string()];
        assert!(blocked(&list, "spam@shop.com"));
        assert!(!blocked(&list, "other@shop.com"));
        assert!(blocked(&list, "x@news.example"));
        assert!(blocked(&list, "x@mail.news.example"));
    }

    #[test]
    fn sends_as_own_address_and_aliases() {
        let mut s = Settings::default();
        s.aliases.insert("team@example.com".into(), "anna@example.com, ben@example.com".into());
        s.aliases.insert("@example.com".into(), "anna@example.com".into());
        assert!(s.may_send_as("anna@example.com", "Anna@Example.com"));
        assert!(s.may_send_as("ben@example.com", "team@example.com"));
        assert!(!s.may_send_as("carl@example.com", "team@example.com"));
        assert!(!s.may_send_as("anna@example.com", "boss@example.com"), "a catch-all is no alias to send from");
        assert!(!s.may_send_as("anna@example.com", ""));
    }

    #[test]
    fn hides_password() {
        let mut s = Settings::default();
        s.relay.password = "secret".into();
        assert_eq!(s.public().relay.password, "********");
    }
}
