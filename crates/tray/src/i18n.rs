//! Minimal runtime translation catalog for the tray strings.
//!
//! The tray has no GUI toolkit, so its copy is translated with this small JSON
//! catalog keyed by the English source string (see `crates/tray/locales`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::LazyLock;

static CATALOG: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../locales/pt-BR/rust.json"))
        .expect("invalid tray translation catalog")
});

/// The language chosen in the UI's Settings, if any. The UI is the only writer; the tray just
/// follows it so both processes agree. Changes take effect the next time the tray starts.
fn saved_language() -> Option<String> {
    let base = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))?;
    let path = PathBuf::from(base).join("OpenWinCache").join("prefs.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value.get("language").and_then(|v| v.as_str()).map(str::to_string)
}

fn pt_active() -> bool {
    static ACTIVE: LazyLock<bool> = LazyLock::new(|| {
        // Explicit override (dev/tests) wins, then the UI preference, then the system locale.
        let preferred = std::env::var("OPENWINCACHE_LANG").ok().or_else(saved_language);
        match preferred {
            Some(value) => match value.trim().to_ascii_lowercase().as_str() {
                "" | "auto" | "system" => system_is_portuguese(),
                tag => tag.starts_with("pt"),
            },
            None => system_is_portuguese(),
        }
    });
    *ACTIVE
}

fn system_is_portuguese() -> bool {
    sys_locale::get_locale()
        .map(|locale| locale.to_ascii_lowercase().starts_with("pt"))
        .unwrap_or(false)
}

/// Translate a static English string, falling back to the source string.
pub fn t(english: &'static str) -> &'static str {
    if cfg!(test) || !pt_active() {
        return english;
    }
    CATALOG.get(english).map(String::as_str).unwrap_or(english)
}

/// Translate a template containing `{name}` placeholders and fill them in.
pub fn tf(english: &'static str, args: &[(&str, &str)]) -> String {
    let mut out = t(english).to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}
