//! Minimal runtime translation catalog for strings produced by Rust code.
//!
//! The Slint UI is translated with `@tr()` + bundled gettext catalogs (see
//! `crates/ui/locales`). Rust-side copy (status banners, error dialogs and
//! notifications) uses this small JSON catalog instead, keyed by the English
//! source string so every call site stays readable.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;

static CATALOG: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../locales/pt-BR/rust.json"))
        .expect("invalid Rust translation catalog")
});

/// Whether Portuguese is the active language for this process. Set from the persisted
/// preference at startup and updated live when the user picks another language in Settings.
static PT_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_pt_active(active: bool) {
    PT_ACTIVE.store(active, Ordering::Relaxed);
}

/// Resolve a stored preference or language tag into `"pt-BR"` or `"en"`.
///
/// `"auto"` (and anything unknown) follows the Windows display language.
pub fn resolve_language(preferred: &str) -> &'static str {
    let preferred = preferred.trim().to_ascii_lowercase();
    match preferred.as_str() {
        "" | "auto" | "system" => {
            if system_is_portuguese() {
                "pt-BR"
            } else {
                "en"
            }
        }
        tag if tag.starts_with("pt") => "pt-BR",
        _ => "en",
    }
}

fn system_is_portuguese() -> bool {
    sys_locale::get_locale()
        .map(|locale| locale.to_ascii_lowercase().starts_with("pt"))
        .unwrap_or(false)
}

fn pt_active() -> bool {
    !cfg!(test) && PT_ACTIVE.load(Ordering::Relaxed)
}

/// Translate a static English string, falling back to the source string.
pub fn t(english: &'static str) -> &'static str {
    if !pt_active() {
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
