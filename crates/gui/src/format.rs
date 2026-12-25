//! Numbers and messages as people read them.

use gpui_kit::SharedString;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn bytes(count: u64) -> String {
    const UNITS: [&str; 6] = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if count < 1024 {
        return format!("{count} B");
    }
    let mut value = count as f64;
    let mut unit = "";
    for next in UNITS {
        value /= 1024.;
        unit = next;
        // 1023.5 would be printed as 1024.
        if value < 1023.5 {
            break;
        }
    }
    // No more than four digits, so that the numbers stay about as wide while they change.
    let decimals = match value {
        ..9.995 => 2,
        ..999.95 => 1,
        _ => 0,
    };
    format!("{value:.decimals$} {unit}")
}

pub fn rate(bytes_per_second: f64) -> String {
    format!("{}/s", bytes(bytes_per_second.round() as u64))
}

pub fn elapsed(since_unix_seconds: u64) -> Duration {
    let then = UNIX_EPOCH + Duration::from_secs(since_unix_seconds);
    SystemTime::now().duration_since(then).unwrap_or_default()
}

/// Age of a moment given in Unix seconds, where 0 means that it never came.
pub fn age(unix_seconds: u64) -> String {
    if unix_seconds == 0 {
        return "Never".into();
    }
    match elapsed(unix_seconds).as_secs() {
        seconds @ 0..60 => format!("{seconds} s ago"),
        seconds @ 60..3600 => format!("{} min ago", seconds / 60),
        seconds @ 3600..86400 => format!("{} h ago", seconds / 3600),
        seconds => format!("{} d ago", seconds / 86400),
    }
}

/// Names one after the other, but no more than somebody reads.
pub fn names(names: &[SharedString]) -> String {
    let shown = &names[..names.len().min(12)];
    let text = shown.join(", ");
    match names.len() - shown.len() {
        0 => text,
        more => format!("{text} and {more} more"),
    }
}

/// Of a message that is in full somewhere else, so that it does not cover the page.
pub fn beginning(message: &str) -> String {
    match message.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", message[..end].trim_end()),
        None => message.into(),
    }
}

/// Messages of the daemon, the parser and `wg` are fragments, with names in `this` or `that' style, and
/// those of the system end with a number that helps nobody.
pub fn sentence(message: &str) -> String {
    let message = message.split(" (os error ").next().unwrap_or_default().replace('`', "'");
    let mut chars = message.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}
