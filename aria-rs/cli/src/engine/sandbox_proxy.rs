//! Minimal loopback HTTP/CONNECT proxy enforcing `ARIA_SANDBOX_ALLOW_DOMAINS`.
//!
//! Binds strictly to `127.0.0.1:0`, checks every outbound target against
//! `super::sandbox::is_domain_allowed`, rejects disallowed hosts with `403 Forbidden`,
//! and relays allowed connections using pure `std::net` (no external crates).

#![allow(dead_code)]

use std::{
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const MAX_HEADER_BYTES: usize = 16 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub enum ProxyRequestTarget {
    Connect { host: String, port: u16 },
    Http { host: String, port: u16 },
}

impl ProxyRequestTarget {
    pub fn host(&self) -> &str {
        match self {
            Self::Connect { host, .. } | Self::Http { host, .. } => host,
        }
    }

    pub fn port(&self) -> u16 {
        match self {
            Self::Connect { port, .. } | Self::Http { port, .. } => *port,
        }
    }
}

fn has_unsafe_host_chars(s: &str) -> bool {
    s.bytes()
        .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'@' | b'/' | b'\\' | b'?' | b'#'))
}

/// Returns true for known cloud instance metadata hosts/literals that must not be reached via proxy.
pub fn is_metadata_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    matches!(
        h.as_str(),
        "metadata.google.internal"
            | "metadata.goog"
            | "169.254.169.254"
            | "169.254.170.2"
            | "fd00:ec2::254"
    )
}

fn is_metadata_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4 == Ipv4Addr::new(169, 254, 169, 254) || v4 == Ipv4Addr::new(169, 254, 170, 2)
        }
        IpAddr::V6(v6) => {
            v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| is_metadata_ip(IpAddr::V4(v4)))
        }
    }
}

fn split_host_port(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = authority.trim();
    if trimmed.is_empty() || has_unsafe_host_chars(trimmed) {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (ip, after) = rest.split_once(']')?;
        if ip.is_empty() || has_unsafe_host_chars(ip) {
            return None;
        }
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().ok()?
        } else if after.is_empty() {
            default_port
        } else {
            return None;
        };
        return (port > 0).then(|| (ip.to_owned(), port));
    }
    if let Some((h, p)) = trimmed.rsplit_once(':') {
        if !h.is_empty() && !h.contains(':') {
            if let Ok(port) = p.parse::<u16>() {
                return (port > 0).then(|| (h.to_owned(), port));
            }
        }
        return None;
    }
    (default_port > 0).then(|| (trimmed.to_owned(), default_port))
}

/// Extract target `(host, port)` from raw HTTP request headers.
pub fn parse_proxy_target(headers: &str) -> Option<ProxyRequestTarget> {
    let mut lines = headers.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?;
    let uri = parts.next()?;

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(uri, 443)?;
        return Some(ProxyRequestTarget::Connect { host, port });
    }

    if let Some(rest) = uri.strip_prefix("http://") {
        let authority = rest.split('/').next().unwrap_or(rest);
        let (host, port) = split_host_port(authority, 80)?;
        return Some(ProxyRequestTarget::Http { host, port });
    }

    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("host") {
                let (host, port) = split_host_port(v, 80)?;
                return Some(ProxyRequestTarget::Http { host, port });
            }
        }
    }
    None
}

fn read_http_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    loop {
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP header exceeds 16 KiB",
            ));
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    Ok(buf)
}

fn relay_bidirectional(mut client: TcpStream, mut upstream: TcpStream) {
    let Ok(mut client_clone) = client.try_clone() else {
        return;
    };
    let Ok(mut upstream_clone) = upstream.try_clone() else {
        return;
    };
    let t1 = thread::spawn(move || {
        let _ = io::copy(&mut client_clone, &mut upstream_clone);
        let _ = upstream_clone.shutdown(std::net::Shutdown::Write);
    });
    let _ = io::copy(&mut upstream, &mut client);
    let _ = client.shutdown(std::net::Shutdown::Write);
    let _ = t1.join();
}

fn send_and_close(client: &mut TcpStream, resp: &[u8]) {
    let _ = client.write_all(resp);
    let _ = client.flush();
    let _ = client.shutdown(std::net::Shutdown::Write);
}

fn handle_client(mut client: TcpStream, allowlist: Arc<Vec<String>>) {
    let _ = client.set_read_timeout(Some(IO_TIMEOUT));
    let _ = client.set_write_timeout(Some(IO_TIMEOUT));

    let Ok(raw_head) = read_http_head(&mut client) else {
        return;
    };
    if raw_head.is_empty() {
        return;
    }
    if raw_head.contains(&0) {
        send_and_close(
            &mut client,
            b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n",
        );
        return;
    }
    let head_str = String::from_utf8_lossy(&raw_head);
    let Some(target) = parse_proxy_target(&head_str) else {
        send_and_close(
            &mut client,
            b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n",
        );
        return;
    };

    if is_metadata_host(target.host())
        || !super::sandbox::is_domain_allowed(target.host(), &allowlist)
    {
        let body = format!("blocked by ARIA_SANDBOX_ALLOW_DOMAINS: {}\n", target.host());
        let resp = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        send_and_close(&mut client, resp.as_bytes());
        return;
    }

    let addr_str = format!("{}:{}", target.host(), target.port());
    let Ok(mut addrs) = addr_str.to_socket_addrs() else {
        send_and_close(
            &mut client,
            b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n",
        );
        return;
    };
    let Some(sock_addr) = addrs.next() else {
        send_and_close(
            &mut client,
            b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n",
        );
        return;
    };
    if is_metadata_ip(sock_addr.ip()) {
        let body = "blocked metadata endpoint\n";
        let resp = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        send_and_close(&mut client, resp.as_bytes());
        return;
    }
    let Ok(mut upstream) = TcpStream::connect_timeout(&sock_addr, IO_TIMEOUT) else {
        send_and_close(
            &mut client,
            b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n",
        );
        return;
    };
    let _ = upstream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = upstream.set_write_timeout(Some(IO_TIMEOUT));

    match target {
        ProxyRequestTarget::Connect { .. } => {
            if client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .is_err()
            {
                return;
            }
        }
        ProxyRequestTarget::Http { .. } => {
            if upstream.write_all(&raw_head).is_err() {
                return;
            }
        }
    }
    relay_bidirectional(client, upstream);
}

pub struct AllowlistProxy {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl AllowlistProxy {
    pub fn start(allowlist: Vec<String>) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let rules = Arc::new(allowlist);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let rules_cl = Arc::clone(&rules);
                        thread::spawn(move || handle_client(stream, rules_cl));
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            addr,
            stop,
            handle: Some(handle),
        })
    }

    pub fn proxy_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for AllowlistProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_connect_absolute_http_and_host_targets() {
        assert_eq!(
            parse_proxy_target(
                "CONNECT api.github.com:443 HTTP/1.1\r\nHost: api.github.com\r\n\r\n"
            ),
            Some(ProxyRequestTarget::Connect {
                host: "api.github.com".into(),
                port: 443,
            })
        );
        assert_eq!(
            parse_proxy_target("GET http://pypi.org/simple/ HTTP/1.1\r\nHost: pypi.org\r\n\r\n"),
            Some(ProxyRequestTarget::Http {
                host: "pypi.org".into(),
                port: 80,
            })
        );
        assert_eq!(
            parse_proxy_target("GET /health HTTP/1.1\r\nHost: localhost:8080\r\n\r\n"),
            Some(ProxyRequestTarget::Http {
                host: "localhost".into(),
                port: 8080,
            })
        );
    }

    #[test]
    fn blocks_disallowed_domain_with_403() {
        let proxy = AllowlistProxy::start(vec!["pypi.org".into()]).unwrap();
        let mut client = TcpStream::connect(proxy.addr()).unwrap();
        client
            .write_all(b"CONNECT evil.example:443 HTTP/1.1\r\nHost: evil.example:443\r\n\r\n")
            .unwrap();
        let _ = client.shutdown(std::net::Shutdown::Write);
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(resp.contains("blocked by ARIA_SANDBOX_ALLOW_DOMAINS: evil.example"));
    }

    #[test]
    fn relays_allowed_loopback_http_request() {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_addr = upstream.local_addr().unwrap();
        let up_handle = thread::spawn(move || {
            let (mut s, _) = upstream.accept().unwrap();
            let _ = read_http_head(&mut s).unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });

        let proxy = AllowlistProxy::start(vec!["127.0.0.1".into()]).unwrap();
        let mut client = TcpStream::connect(proxy.addr()).unwrap();
        let req = format!(
            "GET http://{up_addr}/ping HTTP/1.1\r\nHost: {up_addr}\r\nConnection: close\r\n\r\n"
        );
        client.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.ends_with("ok"));
        up_handle.join().unwrap();
    }

    #[test]
    fn rejects_null_byte_userinfo_smuggling_and_metadata_hosts() {
        assert!(parse_proxy_target("CONNECT evil.com\0.pypi.org:443 HTTP/1.1\r\n\r\n").is_none());
        assert!(parse_proxy_target("GET http://pypi.org@evil.com/ HTTP/1.1\r\n\r\n").is_none());
        assert!(parse_proxy_target("CONNECT evil.com:0 HTTP/1.1\r\n\r\n").is_none());
        assert!(is_metadata_host("169.254.169.254"));
        assert!(is_metadata_host("metadata.google.internal."));
        assert!(is_metadata_ip(IpAddr::V4(Ipv4Addr::new(
            169, 254, 169, 254
        ))));

        let proxy = AllowlistProxy::start(vec!["169.254.169.254".into()]).unwrap();
        let mut client = TcpStream::connect(proxy.addr()).unwrap();
        client
            .write_all(b"CONNECT 169.254.169.254:80 HTTP/1.1\r\nHost: 169.254.169.254\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden"));

        let mut client2 = TcpStream::connect(proxy.addr()).unwrap();
        client2
            .write_all(b"CONNECT evil.com\0.pypi.org:443 HTTP/1.1\r\nHost: pypi.org\r\n\r\n")
            .unwrap();
        let mut resp2 = String::new();
        client2.read_to_string(&mut resp2).unwrap();
        assert!(resp2.starts_with("HTTP/1.1 400 Bad Request"));
    }
}
