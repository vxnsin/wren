pub mod api;
pub mod app;
pub mod auth;
pub mod client;
pub mod config;
pub mod delivery;
pub mod dns;
pub mod log;
pub mod mime;
pub mod queue;
pub mod smtp;
pub mod store;
pub mod tls;
pub mod util;
pub mod wire;

pub type BoxErr = Box<dyn std::error::Error + Send + Sync>;
pub type Res<T> = Result<T, BoxErr>;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
