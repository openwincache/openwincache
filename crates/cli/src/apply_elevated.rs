//! `openwincache-cli apply-elevated`: the one-shot helper behind the UI's shield buttons.
//!
//! Started through UAC by the unelevated UI. Validates its command line, forwards the approved
//! changes to the service, reports the replies and exits. See `openwincache_protocol::elevated`.

use openwincache_protocol::elevated::{
    decode_requests, is_valid_nonce, ApplyReport, EXIT_APPLIED, EXIT_FAILED, EXIT_REJECTED,
};
use openwincache_protocol::pipe::result::ResultWriter;
use openwincache_protocol::{pipe, IpcRequest, IpcResponse, DEFAULT_PIPE_NAME};
use std::io;
use std::time::Duration;

/// How long the UI gets to pick up the result after the changes were applied.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// Sends `reqs` in order. A refused change does not hold back the others, but once the service
/// cannot be reached the rest is skipped: its state is unknown.
fn apply(reqs: &[IpcRequest], send: impl Fn(&IpcRequest) -> io::Result<IpcResponse>) -> ApplyReport {
    let mut replies = Vec::with_capacity(reqs.len());
    for req in reqs {
        match send(req) {
            Ok(r) => replies.push(r),
            Err(e) => {
                replies.push(IpcResponse::Error { code: "transport".into(), message: e.to_string() });
                break;
            }
        }
    }
    ApplyReport { replies }
}

fn all_applied(reqs: &[IpcRequest], report: &ApplyReport) -> bool {
    report.replies.len() == reqs.len()
        && report.replies.iter().all(|r| matches!(r, IpcResponse::Ok(_)))
}

/// Returns the process exit code. Always talks to the installed service: the pipe name is not
/// configurable here, and `pipe::request` verifies who created it before sending anything.
pub fn run(nonce: &str, json: &str) -> u32 {
    if !is_valid_nonce(nonce) {
        eprintln!("apply-elevated: invalid nonce");
        return EXIT_REJECTED;
    }
    let reqs = match decode_requests(json) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("apply-elevated: {e}");
            return EXIT_REJECTED;
        }
    };
    if !pipe::is_current_process_elevated() {
        eprintln!("apply-elevated: administrator rights are required");
        return EXIT_REJECTED;
    }
    // Created first so the UI can tell that the helper is running. Failing to create it only costs
    // the details: the exit code still says whether everything was applied.
    let writer = ResultWriter::create(nonce)
        .inspect_err(|e| eprintln!("apply-elevated: no result pipe: {e}"))
        .ok();
    let report = apply(&reqs, |r| pipe::request(DEFAULT_PIPE_NAME, r, r.reply_timeout()));
    if let (Some(w), Ok(body)) = (writer, serde_json::to_vec(&report)) {
        if let Err(e) = w.deliver(&body, DELIVERY_TIMEOUT) {
            eprintln!("apply-elevated: result not delivered: {e}");
        }
    }
    if all_applied(&reqs, &report) {
        EXIT_APPLIED
    } else {
        EXIT_FAILED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continues_after_a_refusal_but_stops_when_the_service_is_gone() {
        let reqs = [IpcRequest::RemoveRule(1), IpcRequest::RemoveRule(2), IpcRequest::RemoveRule(3)];
        let refuse_first = apply(&reqs, |r| {
            Ok(match r {
                IpcRequest::RemoveRule(1) => {
                    IpcResponse::Error { code: "not_found".into(), message: String::new() }
                }
                _ => IpcResponse::Ok("removed".into()),
            })
        });
        assert_eq!(refuse_first.replies.len(), 3);
        assert!(!all_applied(&reqs, &refuse_first));

        let gone = apply(&reqs, |r| match r {
            IpcRequest::RemoveRule(1) => Ok(IpcResponse::Ok("removed".into())),
            _ => Err(io::ErrorKind::TimedOut.into()),
        });
        assert_eq!(gone.replies.len(), 2, "nothing is sent after a transport failure");
        assert!(!all_applied(&reqs, &gone));

        let ok = apply(&reqs, |_| Ok(IpcResponse::Ok(String::new())));
        assert!(all_applied(&reqs, &ok));
    }

    #[test]
    fn rejects_bad_input_before_doing_anything() {
        let good = "0".repeat(32);
        assert_eq!(run("../evil", r#"["ResetCache"]"#), EXIT_REJECTED);
        assert_eq!(run(&good, "not json"), EXIT_REJECTED);
        assert_eq!(run(&good, r#"["Shutdown"]"#), EXIT_REJECTED);
        assert_eq!(run(&good, r#"["ResetCache","PrepareForUpgrade"]"#), EXIT_REJECTED);
    }
}
