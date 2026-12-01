use std::io::IsTerminal;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

static LEVEL: AtomicU8 = AtomicU8::new(2);
static COLOR: OnceLock<bool> = OnceLock::new();

pub fn set_level(name: &str) {
    let level = match name.to_ascii_lowercase().as_str() {
        "error" => 0,
        "warn" | "warning" => 1,
        "debug" | "trace" => 3,
        _ => 2,
    };
    LEVEL.store(level, Ordering::Relaxed);
}

pub fn enabled(level: u8) -> bool {
    level <= LEVEL.load(Ordering::Relaxed)
}

pub fn color() -> bool {
    *COLOR.get_or_init(|| std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none())
}

pub fn write(level: u8, msg: std::fmt::Arguments) {
    let (tag, code) = match level {
        0 => ("error", "31"),
        1 => ("warn ", "33"),
        2 => ("info ", "36"),
        _ => ("debug", "90"),
    };
    let time = crate::util::clock(crate::util::now());
    if color() {
        eprintln!("\x1b[90m{time}\x1b[0m \x1b[{code}m{tag}\x1b[0m {msg}");
    } else {
        eprintln!("{time} {tag} {msg}");
    }
}

#[macro_export]
macro_rules! error {
    ($($t:tt)*) => { if $crate::log::enabled(0) { $crate::log::write(0, format_args!($($t)*)) } };
}

#[macro_export]
macro_rules! warn {
    ($($t:tt)*) => { if $crate::log::enabled(1) { $crate::log::write(1, format_args!($($t)*)) } };
}

#[macro_export]
macro_rules! info {
    ($($t:tt)*) => { if $crate::log::enabled(2) { $crate::log::write(2, format_args!($($t)*)) } };
}

#[macro_export]
macro_rules! debug {
    ($($t:tt)*) => { if $crate::log::enabled(3) { $crate::log::write(3, format_args!($($t)*)) } };
}
