//! One-shot elevated helper: lets the unelevated desktop UI apply changes that need administrator
//! rights with a single UAC prompt, without ever running the UI itself elevated.
//!
//! Flow: the UI starts the *installed* `openwincache-cli.exe apply-elevated <nonce> <json>` through
//! UAC (`runas`). The helper validates the request list, sends it to the service, reports the
//! replies over a one-way pipe and exits.
//!
//! Security properties this module is responsible for:
//! - **The approved change is the applied change.** The whole request list travels on the command
//!   line, which is fixed when the user approves the prompt (and shown under its "Show details").
//!   Nothing is read from a file, pipe or environment variable that could change afterwards.
//! - **Small allowlist.** Only settings changes the UI offers are accepted ([`is_allowed`]); never
//!   `Shutdown` or `PrepareForUpgrade`.
//! - **No input channel.** The result pipe is outbound only, so nothing can steer the elevated
//!   process after it started. It serves one client, once, and then the helper exits.

use crate::{IpcRequest, IpcResponse};
use serde::{Deserialize, Serialize};
use std::io;

/// Hidden `openwincache-cli` subcommand that runs the helper.
pub const SUBCOMMAND: &str = "apply-elevated";

/// Every request was applied.
pub const EXIT_APPLIED: u32 = 0;
/// At least one request was refused or failed (see the result pipe for details).
pub const EXIT_FAILED: u32 = 1;
/// The helper refused to run: not elevated, or an invalid/disallowed request list.
pub const EXIT_REJECTED: u32 = 4;

pub const MAX_REQUESTS: usize = 64;
/// Longest JSON request list, in UTF-16 units. Quoting at most doubles it, which keeps the whole
/// command line below the Windows limit of 32767.
pub const MAX_JSON_UNITS: usize = 15_000;

/// Replies in request order. Shorter than the request list when the service became unreachable.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ApplyReport {
    pub replies: Vec<IpcResponse>,
}

/// Whether the elevated helper may forward `req`. Deliberately without a wildcard arm: a new
/// request has to be classified here before it compiles.
pub fn is_allowed(req: &IpcRequest) -> bool {
    match req {
        IpcRequest::ApplySetup(_)
        | IpcRequest::DeactivateWithCleanup { .. }
        | IpcRequest::SetProfile(_)
        | IpcRequest::SetPolicy(_)
        | IpcRequest::SetCacheMode(_)
        | IpcRequest::AddRule(_)
        | IpcRequest::RemoveRule(_)
        | IpcRequest::TriggerPrewarm { .. }
        | IpcRequest::ResetCache
        | IpcRequest::ResizeCache { .. } => true,
        IpcRequest::Ping
        | IpcRequest::GetTelemetry
        | IpcRequest::GetPolicy
        | IpcRequest::ListRules
        | IpcRequest::ListDisks
        | IpcRequest::ListVolumes
        | IpcRequest::ListPartitions
        | IpcRequest::GetSetupState
        | IpcRequest::GetStatus
        | IpcRequest::DeactivateSetup
        | IpcRequest::CancelPrewarm
        | IpcRequest::FlushDirty
        | IpcRequest::PrepareForUpgrade
        | IpcRequest::Shutdown => false,
    }
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

/// Checks a request list. Used on both sides: by the UI before it prompts, and by the helper,
/// which must not trust its command line.
fn check_requests(reqs: &[IpcRequest]) -> io::Result<()> {
    if reqs.is_empty() {
        return Err(invalid("no changes to apply"));
    }
    if reqs.len() > MAX_REQUESTS {
        return Err(invalid(format!("too many changes ({}, at most {MAX_REQUESTS})", reqs.len())));
    }
    if !reqs.iter().all(is_allowed) {
        return Err(invalid("request is not allowed in the elevated helper"));
    }
    Ok(())
}

pub fn encode_requests(reqs: &[IpcRequest]) -> io::Result<String> {
    check_requests(reqs)?;
    let json = serde_json::to_string(reqs).map_err(io::Error::other)?;
    if json.encode_utf16().count() > MAX_JSON_UNITS {
        return Err(invalid("too many changes for one approval"));
    }
    Ok(json)
}

pub fn decode_requests(json: &str) -> io::Result<Vec<IpcRequest>> {
    if json.encode_utf16().count() > MAX_JSON_UNITS {
        return Err(invalid("request list too long"));
    }
    let reqs: Vec<IpcRequest> = serde_json::from_str(json).map_err(|e| invalid(e.to_string()))?;
    check_requests(&reqs)?;
    Ok(reqs)
}

/// The nonce becomes part of a pipe name, so exactly 32 lowercase hex digits are accepted.
pub fn is_valid_nonce(nonce: &str) -> bool {
    nonce.len() == 32 && nonce.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 128 random bits from the system generator, as hex.
pub fn new_nonce() -> io::Result<String> {
    use windows::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let mut raw = [0u8; 16];
    let st = unsafe {
        BCryptGenRandom(BCRYPT_ALG_HANDLE::default(), &mut raw, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    if st.is_err() {
        return Err(io::Error::other(format!("BCryptGenRandom failed: {st:?}")));
    }
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

/// Quotes a single argument according to Windows `CommandLineToArgvW` rules.
pub fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"')) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        // Backslashes are only special in front of a quote.
        let n = if ch == '"' { backslashes * 2 + 1 } else { backslashes };
        out.extend(std::iter::repeat_n('\\', n));
        backslashes = 0;
        out.push(ch);
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// Parameters (without the executable) that make the CLI apply `json`.
pub fn helper_params(nonce: &str, json: &str) -> String {
    format!("{SUBCOMMAND} {nonce} {}", quote_windows_arg(json))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CacheMode, CacheRuleKind, EnginePolicy, SetupConfig, WorkloadProfile};

    fn sample() -> Vec<IpcRequest> {
        vec![
            IpcRequest::SetPolicy(EnginePolicy::for_profile(WorkloadProfile::GamingAndApps)),
            IpcRequest::RemoveRule(7),
            IpcRequest::AddRule(CacheRuleKind::PinFolder(r#"D:\Jogos é "x"\"#.into())),
            IpcRequest::SetCacheMode(CacheMode::WriteBack),
        ]
    }

    /// Splits a command line exactly like the helper's C runtime / Rust std does.
    fn split(cmdline: &str) -> Vec<String> {
        use windows::core::PCWSTR;
        #[link(name = "shell32")]
        extern "system" {
            fn CommandLineToArgvW(cmd: PCWSTR, argc: *mut i32) -> *mut windows::core::PWSTR;
        }
        let w: Vec<u16> = cmdline.encode_utf16().chain(Some(0)).collect();
        let mut n = 0;
        unsafe {
            let p = CommandLineToArgvW(PCWSTR(w.as_ptr()), &mut n);
            assert!(!p.is_null());
            (0..n as usize).map(|i| (*p.add(i)).to_string().unwrap()).collect()
        }
    }

    #[test]
    fn requests_survive_the_command_line_unchanged() {
        let reqs = sample();
        let nonce = new_nonce().unwrap();
        let json = encode_requests(&reqs).unwrap();
        let args = split(&format!("helper.exe {}", helper_params(&nonce, &json)));
        assert_eq!(args.len(), 4, "{args:?}");
        assert_eq!(args[1], SUBCOMMAND);
        assert_eq!(args[2], nonce);
        assert_eq!(decode_requests(&args[3]).unwrap(), reqs);
    }

    #[test]
    fn a_rule_cannot_inject_extra_arguments() {
        for evil in [r#"x" --pipe \\.\pipe\evil ""#, r#"\" shutdown"#, r"D:\a\\", "a\tb\nc", r#"\\\"""#] {
            let json = encode_requests(&[IpcRequest::AddRule(CacheRuleKind::PinFolder(evil.into()))]).unwrap();
            let args = split(&format!("helper.exe {}", helper_params(&"0".repeat(32), &json)));
            assert_eq!(args.len(), 4, "{evil:?} -> {args:?}");
            assert_eq!(args[3], json);
        }
    }

    #[test]
    fn helper_only_accepts_settings_changes() {
        for req in [
            IpcRequest::Shutdown,
            IpcRequest::PrepareForUpgrade,
            IpcRequest::GetTelemetry,
            IpcRequest::FlushDirty,
        ] {
            assert!(encode_requests(std::slice::from_ref(&req)).is_err());
            // One bad entry rejects the whole list, also when the JSON was crafted by hand.
            let json = serde_json::to_string(&vec![IpcRequest::ResetCache, req]).unwrap();
            assert!(decode_requests(&json).is_err());
        }
        // Everything the helper accepts does need administrator rights.
        let mut all = sample();
        all.push(IpcRequest::ApplySetup(SetupConfig::default()));
        all.push(IpcRequest::ResizeCache { new_size_bytes: 1 });
        assert!(all.iter().all(|r| is_allowed(r) && r.requires_admin()));
    }

    #[test]
    fn malformed_or_oversized_lists_are_rejected() {
        assert!(decode_requests("").is_err());
        assert!(decode_requests("[]").is_err());
        assert!(decode_requests(r#"{"ResetCache":null}"#).is_err());
        assert!(encode_requests(&vec![IpcRequest::ResetCache; MAX_REQUESTS]).is_ok());
        assert!(encode_requests(&vec![IpcRequest::ResetCache; MAX_REQUESTS + 1]).is_err());
        let huge = IpcRequest::AddRule(CacheRuleKind::PinFolder("x".repeat(MAX_JSON_UNITS)));
        assert!(encode_requests(std::slice::from_ref(&huge)).is_err());
        assert!(decode_requests(&serde_json::to_string(&vec![huge]).unwrap()).is_err());
    }

    #[test]
    fn nonces_are_random_and_strictly_checked() {
        let (a, b) = (new_nonce().unwrap(), new_nonce().unwrap());
        assert!(is_valid_nonce(&a) && is_valid_nonce(&b));
        assert_ne!(a, b);
        for bad in ["", "abc", &"g".repeat(32), &"A".repeat(32), &"0".repeat(33), r"..\..\pipe\openwincache-00000000"] {
            assert!(!is_valid_nonce(bad), "{bad}");
        }
    }

    #[test]
    fn quoting_handles_plain_spaces_quotes_and_backslashes() {
        assert_eq!(quote_windows_arg("--pipe"), "--pipe");
        assert_eq!(quote_windows_arg(""), r#""""#);
        assert_eq!(quote_windows_arg(r"C:\Program Files\OWC"), r#""C:\Program Files\OWC""#);
        assert_eq!(quote_windows_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_windows_arg(r"C:\Dir With Space\"), r#""C:\Dir With Space\\""#);
    }
}
