#![allow(dead_code)]

//! Bounded parallel TCP connection racing (Happy Eyeballs helper).
//!
//! Ported from `go/runtime/network.go`. Some networks can reach only part of a
//! DNS answer; racing bounded TCP connects across up to 8 resolved addresses
//! prevents a single unreachable address from stalling a model request.

use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc;
use std::time::Duration;

const MAX_CANDIDATE_ADDRS: usize = 8;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

/// Resolves `host:port` and races bounded TCP connects across up to 8
/// candidate addresses, returning the first successful stream.
pub fn connect_bounded(addr: &str, timeout: Option<Duration>) -> io::Result<TcpStream> {
    let resolved: Vec<SocketAddr> = addr.to_socket_addrs()?.take(MAX_CANDIDATE_ADDRS).collect();
    if resolved.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "host has no addresses",
        ));
    }
    race_tcp_connects(&resolved, timeout.unwrap_or(DEFAULT_CONNECT_TIMEOUT))
}

/// Races TCP `connect_timeout` attempts across `addrs` and returns the first
/// connected `TcpStream`, closing any late losers cleanly.
pub fn race_tcp_connects(addrs: &[SocketAddr], timeout: Duration) -> io::Result<TcpStream> {
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "host has no addresses",
        ));
    }
    if addrs.len() == 1 {
        return TcpStream::connect_timeout(&addrs[0], timeout);
    }

    let (tx, rx) = mpsc::channel::<io::Result<TcpStream>>();
    std::thread::scope(|scope| {
        for &addr in addrs.iter().take(MAX_CANDIDATE_ADDRS) {
            let tx = tx.clone();
            scope.spawn(move || {
                let res = TcpStream::connect_timeout(&addr, timeout);
                // If receiver already dropped (a faster peer won), dropping `res`
                // closes the losing TcpStream immediately.
                let _ = tx.send(res);
            });
        }
        drop(tx);

        let mut last_err = io::Error::new(io::ErrorKind::TimedOut, "connection failed");
        for _ in 0..addrs.len().min(MAX_CANDIDATE_ADDRS) {
            match rx.recv_timeout(timeout) {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(err)) => last_err = err,
                Err(_) => break,
            }
        }
        Err(last_err)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn race_tcp_connects_picks_reachable_listener_over_dead_addr() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let live_addr = listener.local_addr().expect("local addr");

        // Grab an ephemeral unused port by binding and immediately dropping.
        let dead_addr = {
            let tmp = TcpListener::bind("127.0.0.1:0").expect("bind tmp");
            tmp.local_addr().expect("tmp addr")
        };

        let handle = std::thread::spawn(move || {
            let _ = listener.accept();
        });

        let stream = race_tcp_connects(&[dead_addr, live_addr], Duration::from_secs(2))
            .expect("should connect to live listener");
        assert_eq!(stream.peer_addr().expect("peer"), live_addr);
        drop(stream);
        let _ = handle.join();
    }

    #[test]
    fn race_tcp_connects_rejects_empty_list() {
        let err = race_tcp_connects(&[], Duration::from_secs(1)).expect_err("empty should fail");
        assert_eq!(err.kind(), io::ErrorKind::AddrNotAvailable);
    }
}
