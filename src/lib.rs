pub mod accounts;
pub mod api;
pub mod app;
pub mod auth;
pub mod avatar;
pub mod client;
pub mod config;
pub mod delivery;
pub mod dkim;
pub mod dns;
pub mod httpc;
pub mod imap;
pub mod log;
pub mod mime;
pub mod queue;
pub mod settings;
pub mod smtp;
pub mod spam;
pub mod store;
pub mod tls;
pub mod util;
pub mod web;
pub mod webhook;
pub mod wire;

pub type BoxErr = Box<dyn std::error::Error + Send + Sync>;
pub type Res<T> = Result<T, BoxErr>;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
