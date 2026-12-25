//! Is YouTube reachable? Checked by opening a connection, without downloading.
use std::{
    net::{TcpStream, ToSocketAddrs},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
    time::Duration,
};

static OFFLINE: AtomicBool = AtomicBool::new(false);

pub fn offline() -> bool {
    OFFLINE.load(Relaxed)
}

fn reachable() -> bool {
    "music.youtube.com:443"
        .to_socket_addrs()
        .is_ok_and(|mut all| all.any(|a| TcpStream::connect_timeout(&a, Duration::from_secs(4)).is_ok()))
}

/// Keep an eye on the connection; sooner again while it is down.
pub fn watch() {
    thread::spawn(|| loop {
        OFFLINE.store(!reachable(), Relaxed);
        thread::sleep(Duration::from_secs(if offline() { 5 } else { 30 }));
    });
}
