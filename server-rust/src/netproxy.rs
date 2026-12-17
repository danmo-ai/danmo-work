use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PROXY_ENV_KEYS: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

pub fn normalize_domains(domains: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for domain in domains {
        let value = domain.trim().to_lowercase();
        if value.is_empty() || out.contains(&value) {
            continue;
        }
        out.push(value);
    }
    out
}

fn is_blocked_hostname(host: &str) -> bool {
    matches!(host, "localhost" | "metadata.google.internal")
        || host.ends_with(".localhost")
        || host.ends_with(".local")
}

pub fn match_host(host: &str, rules: &[String]) -> bool {
    let mut host = host.trim().to_lowercase();
    if host.is_empty() {
        return false;
    }
    if host.starts_with('[') && host.ends_with(']') {
        host = host[1..host.len() - 1].to_string();
    }
    if host.parse::<IpAddr>().is_ok() || is_blocked_hostname(&host) {
        return false;
    }
    for rule in rules {
        let rule = rule.trim().to_lowercase();
        if rule.is_empty() {
            continue;
        }
        if let Some(base) = rule.strip_prefix("*.") {
            let suffix = format!(".{base}");
            if host == base || host.ends_with(&suffix) {
                return true;
            }
            continue;
        }
        if host == rule {
            return true;
        }
    }
    false
}

pub fn split_host_port(authority: &str) -> Result<(String, String), String> {
    let authority = authority.trim();
    if authority.is_empty() {
        return Err("empty host".into());
    }
    if authority.starts_with('[') {
        if let Some(end) = authority.find(']') {
            let host = authority[1..end].to_string();
            let rest = &authority[end + 1..];
            if rest.is_empty() {
                if host.parse::<IpAddr>().is_ok() {
                    return Ok((host, String::new()));
                }
                return Err("invalid host".into());
            }
            if let Some(port) = rest.strip_prefix(':') {
                return Ok((host, port.to_string()));
            }
            return Err("invalid host".into());
        }
        return Err("invalid host".into());
    }
    let colons = authority.matches(':').count();
    if colons == 1 {
        let (host, port) = authority.split_once(':').unwrap();
        if host.is_empty() {
            return Err("empty host".into());
        }
        return Ok((host.to_string(), port.to_string()));
    }
    if colons == 0 {
        return Ok((authority.to_string(), String::new()));
    }
    if authority.parse::<IpAddr>().is_ok() {
        return Ok((authority.to_string(), String::new()));
    }
    Err("invalid host".into())
}

type DialFn = Arc<dyn Fn(&str, &str) -> std::io::Result<TcpStream> + Send + Sync>;

pub struct AllowlistProxy {
    addr: SocketAddr,
    domains: Arc<Mutex<Vec<String>>>,
    closed: Arc<AtomicBool>,
    connections: Arc<Mutex<HashMap<u64, TcpStream>>>,
    next_conn: Arc<AtomicU64>,
    dial: DialFn,
}

fn default_dial(host: &str, port: &str) -> std::io::Result<TcpStream> {
    let address = format!("{host}:{port}")
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no address"))?;
    TcpStream::connect_timeout(&address, Duration::from_secs(15))
}

impl AllowlistProxy {
    pub fn start(domains: &[String]) -> Result<Self, String> {
        Self::start_with_dial(domains, Arc::new(default_dial))
    }

    pub fn start_with_dial(domains: &[String], dial: DialFn) -> Result<Self, String> {
        let domains = normalize_domains(domains);
        if domains.is_empty() {
            return Err("netproxy: empty allowlist".into());
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|error| format!("netproxy: listen: {error}"))?;
        let addr = listener
            .local_addr()
            .map_err(|error| format!("netproxy: addr: {error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("netproxy: nonblocking: {error}"))?;
        let proxy = Self {
            addr,
            domains: Arc::new(Mutex::new(domains)),
            closed: Arc::new(AtomicBool::new(false)),
            connections: Arc::new(Mutex::new(HashMap::new())),
            next_conn: Arc::new(AtomicU64::new(1)),
            dial,
        };
        let accept_closed = proxy.closed.clone();
        let accept_connections = proxy.connections.clone();
        let accept_next = proxy.next_conn.clone();
        let accept_domains = proxy.domains.clone();
        let accept_dial = proxy.dial.clone();
        std::thread::spawn(move || loop {
            if accept_closed.load(Ordering::SeqCst) {
                break;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    if accept_closed.load(Ordering::SeqCst) {
                        let _ = stream.shutdown(Shutdown::Both);
                        break;
                    }
                    let id = accept_next.fetch_add(1, Ordering::SeqCst);
                    if let Ok(clone) = stream.try_clone() {
                        accept_connections.lock().unwrap().insert(id, clone);
                    }
                    let domains = accept_domains.clone();
                    let connections = accept_connections.clone();
                    let dial = accept_dial.clone();
                    std::thread::spawn(move || {
                        handle_connection(stream, domains, dial);
                        connections.lock().unwrap().remove(&id);
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    if accept_closed.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });
        Ok(proxy)
    }

    pub fn addr(&self) -> String {
        self.addr.to_string()
    }

    pub fn domains(&self) -> Vec<String> {
        self.domains.lock().unwrap().clone()
    }

    pub fn update_domains(&self, domains: &[String]) {
        let domains = normalize_domains(domains);
        if domains.is_empty() {
            return;
        }
        *self.domains.lock().unwrap() = domains;
    }

    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let connections: Vec<TcpStream> = self
            .connections
            .lock()
            .unwrap()
            .values()
            .filter_map(|stream| stream.try_clone().ok())
            .collect();
        for stream in connections {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for AllowlistProxy {
    fn drop(&mut self) {
        self.close();
    }
}

fn write_proxy_error(stream: &mut TcpStream, code: u16, status: &str, message: &str) {
    let body = format!("{message}\n");
    let response = format!(
        "HTTP/1.1 {code} {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn read_headers(reader: &mut BufReader<TcpStream>) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    let mut total = 0usize;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {
                total += line.len();
                if total > 64 * 1024 {
                    return None;
                }
                if line == "\r\n" || line == "\n" {
                    return Some(lines);
                }
                lines.push(line.trim_end_matches(['\r', '\n']).to_string());
                if lines.len() > 200 {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

fn origin_form(target: &str) -> String {
    if let Some(rest) = target
        .strip_prefix("http://")
        .or_else(|| target.strip_prefix("https://"))
    {
        if let Some(index) = rest.find('/') {
            return rest[index..].to_string();
        }
        return "/".into();
    }
    target.to_string()
}

fn handle_connection(mut client: TcpStream, domains: Arc<Mutex<Vec<String>>>, dial: DialFn) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = client.set_write_timeout(Some(Duration::from_secs(60)));
    let mut reader = match client.try_clone() {
        Ok(stream) => BufReader::new(stream),
        Err(_) => return,
    };
    let Some(lines) = read_headers(&mut reader) else {
        return;
    };
    let Some(request_line) = lines.first() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();
    if method.eq_ignore_ascii_case("CONNECT") {
        handle_connect(client, &target, domains, dial);
        return;
    }
    let mut headers: Vec<String> = lines[1..].to_vec();
    let header_host = headers
        .iter()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("host") {
                Some(value.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();
    let absolute = target
        .strip_prefix("http://")
        .or_else(|| target.strip_prefix("https://"));
    let (host, port, scheme) = if let Some(rest) = absolute {
        let (authority, _path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        let host = if let Ok((host, _)) = split_host_port(authority) {
            host
        } else {
            authority.to_string()
        };
        let port = authority
            .rsplit_once(':')
            .map(|(_, port)| port.to_string())
            .filter(|port| !port.is_empty())
            .unwrap_or_else(|| {
                if target.starts_with("https://") {
                    "443".into()
                } else {
                    "80".into()
                }
            });
        (
            host,
            port,
            if target.starts_with("https://") {
                "https"
            } else {
                "http"
            },
        )
    } else {
        let (host, port) =
            split_host_port(&header_host).unwrap_or_else(|_| (header_host.clone(), String::new()));
        (
            host,
            if port.is_empty() { "80".into() } else { port },
            "http",
        )
    };
    let _ = scheme;
    let allowed = !host.is_empty() && match_host(&host, &domains.lock().unwrap().clone());
    if !allowed {
        write_proxy_error(&mut client, 403, "Forbidden", "host not allowlisted");
        return;
    }
    let mut content_length: usize = 0;
    for line in &headers {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_length.min(16 * 1024 * 1024)];
    if !body.is_empty() && reader.read_exact(&mut body).is_err() {
        return;
    }
    let upstream = match dial(&host, &port) {
        Ok(stream) => stream,
        Err(_) => {
            write_proxy_error(&mut client, 502, "Bad Gateway", "dial failed");
            return;
        }
    };
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = upstream.set_write_timeout(Some(Duration::from_secs(60)));
    headers.retain(|line| {
        let name = line
            .split_once(':')
            .map(|(name, _)| name.trim())
            .unwrap_or("");
        !name.eq_ignore_ascii_case("proxy-connection")
            && !name.eq_ignore_ascii_case("proxy-authenticate")
            && !name.eq_ignore_ascii_case("proxy-authorization")
    });
    let mut request = format!("{method} {} HTTP/1.1\r\n", origin_form(&target));
    for line in &headers {
        request.push_str(line);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    let mut upstream = upstream;
    if upstream.write_all(request.as_bytes()).is_err() {
        return;
    }
    if !body.is_empty() && upstream.write_all(&body).is_err() {
        return;
    }
    let _ = upstream.flush();
    let _ = client.set_read_timeout(None);
    let _ = client.set_write_timeout(None);
    let _ = upstream.set_read_timeout(None);
    let _ = upstream.set_write_timeout(None);
    let mut upstream_reader = upstream;
    let _ = std::io::copy(&mut upstream_reader, &mut client);
}

fn handle_connect(client: TcpStream, target: &str, domains: Arc<Mutex<Vec<String>>>, dial: DialFn) {
    let Ok((host, port)) = split_host_port(target) else {
        let mut client = client;
        write_proxy_error(&mut client, 400, "Bad Request", "bad host");
        return;
    };
    if host.is_empty() {
        let mut client = client;
        write_proxy_error(&mut client, 400, "Bad Request", "bad host");
        return;
    }
    let allowed = match_host(&host, &domains.lock().unwrap().clone());
    if !allowed {
        let mut client = client;
        write_proxy_error(&mut client, 403, "Forbidden", "host not allowlisted");
        return;
    }
    let port = if port.is_empty() {
        "443".to_string()
    } else {
        port
    };
    let upstream = match dial(&host, &port) {
        Ok(stream) => stream,
        Err(_) => {
            let mut client = client;
            write_proxy_error(&mut client, 502, "Bad Gateway", "dial failed");
            return;
        }
    };
    let mut client = client;
    if client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .is_err()
    {
        return;
    }
    let _ = client.flush();
    let _ = client.set_read_timeout(None);
    let _ = client.set_write_timeout(None);
    let _ = upstream.set_read_timeout(None);
    let _ = upstream.set_write_timeout(None);
    bidirectional_copy(client, upstream);
}

fn bidirectional_copy(client: TcpStream, upstream: TcpStream) {
    let (mut client_read, mut upstream_write) = match (client.try_clone(), upstream.try_clone()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => return,
    };
    let (mut upstream_read, mut client_write) = (upstream, client);
    let first = std::thread::spawn(move || {
        let _ = std::io::copy(&mut client_read, &mut upstream_write);
        let _ = upstream_write.shutdown(Shutdown::Write);
    });
    let _ = std::io::copy(&mut upstream_read, &mut client_write);
    let _ = client_write.shutdown(Shutdown::Write);
    let _ = first.join();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_match_rules_follow_go_behavior() {
        assert_eq!(
            normalize_domains(&[
                " Example.COM ".into(),
                "example.com".into(),
                " ".into(),
                "*.api.test".into()
            ]),
            vec!["example.com", "*.api.test"]
        );
        let rules = vec!["example.com".into(), "*.foo.test".into()];
        assert!(match_host("example.com", &rules));
        assert!(match_host("foo.test", &rules));
        assert!(match_host("a.b.foo.test", &rules));
        assert!(!match_host("evil-example.com", &rules));
        assert!(!match_host("127.0.0.1", &rules));
        assert!(!match_host("localhost", &rules));
        assert!(!match_host("metadata.google.internal", &rules));
        assert!(!match_host("svc.local", &rules));
        assert_eq!(
            split_host_port("example.com:8080").unwrap(),
            ("example.com".into(), "8080".into())
        );
        assert_eq!(
            split_host_port("example.com").unwrap(),
            ("example.com".into(), "".into())
        );
        assert_eq!(
            split_host_port("[::1]:80").unwrap(),
            ("::1".into(), "80".into())
        );
        assert!(split_host_port("  ").is_err());
    }

    #[test]
    fn empty_allowlist_is_rejected() {
        assert!(AllowlistProxy::start(&[]).is_err());
        assert!(AllowlistProxy::start(&["  ".into(), "".into()]).is_err());
    }

    fn spawn_upstream() -> (SocketAddr, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for stream in listener.incoming().take(2).flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut path = "/".to_string();
                let mut first = true;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if first {
                        path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                        first = false;
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let body = if path == "/path" {
                    "hello-allow"
                } else if path == "/tunnel" {
                    "via-connect"
                } else {
                    "other"
                };
                let mut stream = stream;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (addr, handle)
    }

    #[test]
    fn http_and_connect_proxy_allow_and_deny_with_go_status_semantics() {
        let (upstream_addr, upstream) = spawn_upstream();
        let dial: DialFn = Arc::new(move |host, _port| {
            if host == "allowed.example" {
                TcpStream::connect_timeout(&upstream_addr, Duration::from_secs(5))
            } else {
                Err(std::io::Error::other(format!("unexpected dial {host}")))
            }
        });
        let proxy =
            AllowlistProxy::start_with_dial(&["allowed.example".to_string()], dial).unwrap();
        let mut stream = TcpStream::connect(proxy.addr()).unwrap();
        stream
            .write_all(
                b"GET http://allowed.example:80/path HTTP/1.1\r\nHost: allowed.example\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let text = String::from_utf8_lossy(&response);
        assert!(text.starts_with("HTTP/1.1 200"), "{text}");
        assert!(text.ends_with("hello-allow"), "{text}");

        let mut stream = TcpStream::connect(proxy.addr()).unwrap();
        stream
            .write_all(b"GET http://denied.example:80/ HTTP/1.1\r\nHost: denied.example\r\n\r\n")
            .unwrap();
        let mut response = [0u8; 512];
        let count = stream.read(&mut response).unwrap();
        let text = String::from_utf8_lossy(&response[..count]);
        assert!(text.starts_with("HTTP/1.1 403"), "{text}");

        let mut stream = TcpStream::connect(proxy.addr()).unwrap();
        stream
            .write_all(b"GET http://127.0.0.1:80/x HTTP/1.1\r\nHost: 127.0.0.1:80\r\n\r\n")
            .unwrap();
        let mut response = [0u8; 512];
        let count = stream.read(&mut response).unwrap();
        let text = String::from_utf8_lossy(&response[..count]);
        assert!(text.starts_with("HTTP/1.1 403"), "{text}");

        let mut stream = TcpStream::connect(proxy.addr()).unwrap();
        stream
            .write_all(b"CONNECT allowed.example:443 HTTP/1.1\r\nHost: allowed.example:443\r\n\r\n")
            .unwrap();
        let mut response = [0u8; 512];
        let count = stream.read(&mut response).unwrap();
        let text = String::from_utf8_lossy(&response[..count]);
        assert!(text.starts_with("HTTP/1.1 200"), "{text}");
        stream
            .write_all(b"GET /tunnel HTTP/1.1\r\nHost: allowed.example\r\n\r\n")
            .unwrap();
        let mut tunneled = Vec::new();
        stream.read_to_end(&mut tunneled).unwrap();
        let text = String::from_utf8_lossy(&tunneled);
        assert!(text.contains("via-connect"), "{text}");

        let mut stream = TcpStream::connect(proxy.addr()).unwrap();
        stream
            .write_all(b"CONNECT denied.example:443 HTTP/1.1\r\nHost: denied.example:443\r\n\r\n")
            .unwrap();
        let mut response = [0u8; 512];
        let count = stream.read(&mut response).unwrap();
        let text = String::from_utf8_lossy(&response[..count]);
        assert!(text.starts_with("HTTP/1.1 403"), "{text}");
        let _ = upstream.join();
    }
}
