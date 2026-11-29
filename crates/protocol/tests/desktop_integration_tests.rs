//! Tests for the SCM client and the UI/tray named-object helpers.
//! Read-only SCM queries and ephemeral per-test kernel objects only: nothing is installed,
//! started, or stopped, and every object disappears when its handles close.

use openwincache_protocol::instance::{
    acquire_instance, instance_exists, signal, InstanceLock, NamedEvent,
};
use openwincache_protocol::svcctl::{self, ServiceState};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

fn unique(tag: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!(r"Local\OpenWinCache.Test.{tag}.{}.{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst))
}

#[test]
fn query_of_missing_service_reports_not_installed() {
    let st = svcctl::query("OpenWinCache-Test-Does-Not-Exist-7d1c").unwrap();
    assert_eq!(st, ServiceState::NotInstalled);
}

#[test]
fn stop_of_missing_service_is_a_no_op() {
    svcctl::stop("OpenWinCache-Test-Does-Not-Exist-7d1c").unwrap();
    let err = svcctl::start("OpenWinCache-Test-Does-Not-Exist-7d1c").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn single_instance_lock_is_exclusive_and_released_on_drop() {
    let name = unique("mutex");
    assert!(!instance_exists(&name));
    let guard = match acquire_instance(&name, Duration::ZERO).unwrap() {
        InstanceLock::Acquired(g) => g,
        InstanceLock::AlreadyRunning => panic!("first acquire must succeed"),
    };
    assert!(instance_exists(&name));

    // A different thread can't take it while it is held (mutex ownership is per thread).
    let n2 = name.clone();
    let second = std::thread::spawn(move || {
        matches!(acquire_instance(&n2, Duration::from_millis(50)).unwrap(), InstanceLock::AlreadyRunning)
    })
    .join()
    .unwrap();
    assert!(second, "second instance must see AlreadyRunning");

    drop(guard);
    assert!(!instance_exists(&name));
}

#[test]
fn named_event_signal_round_trip() {
    let name = unique("event");
    assert!(!signal(&name), "signal without a listener reports false");
    let (ev, existed) = NamedEvent::create(&name).unwrap();
    assert!(!existed);
    assert!(!ev.wait(Duration::ZERO));
    assert!(signal(&name));
    assert!(ev.wait(Duration::from_millis(500)));
    ev.reset();
    assert!(!ev.wait(Duration::ZERO));
}
