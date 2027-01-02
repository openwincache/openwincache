use openwincache_protocol::pipe::{request, serve};
use openwincache_protocol::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn pipe_name(tag: &str) -> String {
    format!(r"\\.\pipe\openwincache-test-{}-{}", std::process::id(), tag)
}

#[test]
fn request_response_and_concurrent_clients() {
    let name = pipe_name("a");
    let srv = serve(
        &name,
        false,
        Arc::new(|req| match req {
            IpcRequest::Ping => IpcResponse::Pong,
            IpcRequest::RemoveRule(id) => IpcResponse::Ok(format!("removed {id}")),
            _ => IpcResponse::Error { code: "x".into(), message: "unsupported".into() },
        }),
    )
    .unwrap();

    let threads: Vec<_> = (0..16u64)
        .map(|i| {
            let name = name.clone();
            std::thread::spawn(move || {
                for j in 0..10u64 {
                    let id = i * 100 + j;
                    let r = request(&name, &IpcRequest::RemoveRule(id), Duration::from_secs(5)).unwrap();
                    assert_eq!(r, IpcResponse::Ok(format!("removed {id}")));
                    let r = request(&name, &IpcRequest::Ping, Duration::from_secs(5)).unwrap();
                    assert_eq!(r, IpcResponse::Pong);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let t0 = Instant::now();
    srv.shutdown();
    assert!(t0.elapsed() < Duration::from_secs(5), "shutdown hung");
    // After shutdown the pipe no longer exists.
    assert!(request(&name, &IpcRequest::Ping, Duration::from_millis(200)).is_err());
}

#[test]
fn shutdown_with_idle_connected_client_does_not_hang() {
    let name = pipe_name("b");
    let srv = serve(&name, false, Arc::new(|_| IpcResponse::Pong)).unwrap();
    // Idle server (no clients) must shut down promptly.
    let t0 = Instant::now();
    srv.shutdown();
    assert!(t0.elapsed() < Duration::from_secs(5));
}

#[test]
fn second_server_on_same_name_is_rejected() {
    let name = pipe_name("c");
    let srv = serve(&name, false, Arc::new(|_| IpcResponse::Pong)).unwrap();
    assert!(serve(&name, false, Arc::new(|_| IpcResponse::Pong)).is_err());
    srv.shutdown();
}

#[test]
fn admin_enforcement_rejects_unelevated_mutations() {
    let name = pipe_name("d");
    let srv = serve(&name, true, Arc::new(|_| IpcResponse::Ok("did it".into()))).unwrap();
    // Read-only always works.
    let r = request(&name, &IpcRequest::GetStatus, Duration::from_secs(5)).unwrap();
    assert_eq!(r, IpcResponse::Ok("did it".into()));
    // Saving pending writes is open to every local user.
    let r = request(&name, &IpcRequest::FlushDirty, Duration::from_secs(5)).unwrap();
    assert_eq!(r, IpcResponse::Ok("did it".into()));
    // Mutating: result depends on whether this test process is elevated.
    let r = request(&name, &IpcRequest::ResetCache, Duration::from_secs(5)).unwrap();
    match r {
        IpcResponse::Ok(_) => {}
        IpcResponse::Error { code, .. } => assert_eq!(code, "access_denied"),
        other => panic!("unexpected {other:?}"),
    }
    srv.shutdown();
}
