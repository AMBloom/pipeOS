//! Per-run capability-scoped egress proxy and secret-injecting gateway (#571).
//!
//! Each job run with a non-empty `EgressPolicy.hosts` gets an ephemeral TCP
//! listener on `127.0.0.1:<port>` (`38000..=38099`) and a fresh 256-bit run
//! token. Two request modes are served:
//!
//! 1. **Allowlisted HTTPS tunneling (`CONNECT host:port`)** via `HTTPS_PROXY`.
//!    Enforces host allowlist, host-side DNS resolution with private-IP SSRF
//!    blocking (unless `allow_lan` is Owner-approved), byte caps, and TLS 1.3
//!    `ServerHello` inspection (unless `allow_tls12` is Owner-approved).
//! 2. **Secret-injecting HTTPS upgrade gateway (`PIPEOS_GATEWAY`)** at
//!    `/https/<host>[:port]/<path>`. Verifies the target host, resolves a
//!    domain-bound vault secret only for its bound host, connects via verified
//!    `crypto::tls::Upstream`, strips job-supplied auth headers, never follows
//!    `3xx` redirects, and redacts accidental secret echoes.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crypto::SecretBytes;
use crypto::tls::{Timed, Upstream};
use door::{DEFAULT_EGRESS_MAX_BYTES, EgressPolicy, EgressSummary, HostTraffic};

use crate::vault;

/// First loopback port reserved for per-run egress proxies (matched by `firewall.nft`).
pub const FIRST_PORT: u16 = 38_000;
/// Last loopback port reserved for per-run egress proxies.
pub const LAST_PORT: u16 = 38_099;

/// Maximum concurrent proxy connections per job run.
const MOST_WORKERS: usize = 8;

/// Maximum HTTP request head size accepted from a job.
const LONGEST_HEAD: usize = 64 * 1024;

/// Maximum HTTP request/response body buffered in `PIPEOS_GATEWAY` mode (16 MB).
const GATEWAY_BODY_LIMIT: usize = 16 * 1024 * 1024;

static USED_PORTS: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());

struct PortGuard(u16);

impl Drop for PortGuard {
    fn drop(&mut self) {
        USED_PORTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// Test-only options for running `pipeosd` without root/`nftables` or DNS.
#[derive(Debug, Clone, Default)]
pub struct TestOptions {
    /// Allow `127.0.0.1` upstream destinations and non-443 ports.
    pub allow_loopback: bool,
    /// Static hostname -> IP overrides for offline integration tests.
    pub host_overrides: BTreeMap<String, IpAddr>,
}

/// A live ephemeral egress proxy bound for one job run.
pub struct RunningProxy {
    addr: SocketAddr,
    token: String,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<AuditState>>,
    accept_thread: Option<JoinHandle<()>>,
    _port: PortGuard,
}

#[derive(Default)]
struct AuditState {
    allowed: BTreeMap<String, HostTraffic>,
    blocked: BTreeSet<String>,
    secrets_used: BTreeSet<String>,
}

impl AuditState {
    fn record_blocked(&mut self, item: String) {
        if self.blocked.len() < 50 {
            self.blocked.insert(item);
        }
    }

    fn record_allowed(&mut self, host: &str, sent: u64, received: u64) {
        let entry = self.allowed.entry(host.into()).or_insert(HostTraffic {
            host: host.into(),
            requests: 0,
            bytes_sent: 0,
            bytes_received: 0,
        });
        entry.requests = entry.requests.saturating_add(1);
        entry.bytes_sent = entry.bytes_sent.saturating_add(sent);
        entry.bytes_received = entry.bytes_received.saturating_add(received);
    }

    fn record_secret(&mut self, name: &str) {
        self.secrets_used.insert(name.into());
    }

    fn into_summary(self) -> EgressSummary {
        EgressSummary {
            allowed: self.allowed.into_values().collect(),
            blocked: self.blocked.into_iter().collect(),
            secrets_used: self.secrets_used.into_iter().collect(),
        }
    }
}

struct Shared {
    policy: EgressPolicy,
    data_volume: PathBuf,
    ca_bundle: PathBuf,
    token: String,
    expected_proxy_auth: String,
    deadline: Instant,
    max_bytes: u64,
    used_bytes: AtomicU64,
    test: TestOptions,
    state: Arc<Mutex<AuditState>>,
    upstream: Mutex<Option<Arc<Upstream>>>,
}

impl Shared {
    fn budget_left(&self) -> u64 {
        self.max_bytes.saturating_sub(self.used_bytes.load(Ordering::Relaxed))
    }

    fn take_bytes(&self, amount: u64) -> bool {
        let mut cur = self.used_bytes.load(Ordering::Relaxed);
        loop {
            let Some(next) = cur.checked_add(amount) else {
                return false;
            };
            if next > self.max_bytes {
                return false;
            }
            match self
                .used_bytes
                .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    fn upstream_tls(&self) -> Result<Arc<Upstream>, String> {
        let mut guard = self.upstream.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let built = Arc::new(Upstream::from_ca_file(&self.ca_bundle).map_err(|e| e.to_string())?);
        *guard = Some(Arc::clone(&built));
        Ok(built)
    }

    fn record_blocked(&self, what: impl Into<String>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record_blocked(what.into());
    }
}

impl RunningProxy {
    /// Starts an ephemeral egress proxy on `127.0.0.1` for one job run.
    pub fn start(
        policy: EgressPolicy,
        data_volume: PathBuf,
        ca_bundle: PathBuf,
        deadline: Instant,
        test: TestOptions,
    ) -> Result<Self, String> {
        let (listener, port) = bind_reserved_port()?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("the egress proxy address could not be read: {e}"))?;
        let token = crypto::password::token().map_err(|e| e.to_string())?;
        let expected_proxy_auth = format!("Basic {}", base64_encode(format!("job:{token}").as_bytes()));
        let max_bytes = policy.max_bytes.unwrap_or(DEFAULT_EGRESS_MAX_BYTES);
        let state = Arc::new(Mutex::new(AuditState::default()));
        let shared = Arc::new(Shared {
            policy,
            data_volume,
            ca_bundle,
            token: token.clone(),
            expected_proxy_auth,
            deadline,
            max_bytes,
            used_bytes: AtomicU64::new(0),
            test,
            state: Arc::clone(&state),
            upstream: Mutex::new(None),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stop_loop = Arc::clone(&stop);
        let accept_thread = thread::Builder::new()
            .name(format!("egress-{}", port.0))
            .spawn(move || accept_loop(listener, stop_loop, shared))
            .map_err(|e| format!("the egress proxy could not start: {e}"))?;
        Ok(Self {
            addr,
            token,
            stop,
            state,
            accept_thread: Some(accept_thread),
            _port: port,
        })
    }

    /// Environment variables passed to the job process.
    #[must_use]
    pub fn env_vars(&self) -> Vec<(&'static str, String)> {
        let proxy = format!("http://job:{}@{}", self.token, self.addr);
        let gateway = format!("http://{}", self.addr);
        vec![
            ("HTTP_PROXY", proxy.clone()),
            ("HTTPS_PROXY", proxy.clone()),
            ("http_proxy", proxy.clone()),
            ("https_proxy", proxy),
            ("NO_PROXY", "127.0.0.1".into()),
            ("no_proxy", "127.0.0.1".into()),
            ("PIPEOS_GATEWAY", gateway),
            ("PIPEOS_GATEWAY_TOKEN", self.token.clone()),
        ]
    }

    /// Stops the proxy listener, waits for active connections, and returns the
    /// tamper-proof egress summary.
    pub fn finish(mut self) -> EgressSummary {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *guard).into_summary()
    }
}

fn bind_reserved_port() -> Result<(TcpListener, PortGuard), String> {
    let mut used = USED_PORTS.lock().unwrap_or_else(PoisonError::into_inner);
    for port in FIRST_PORT..=LAST_PORT {
        if used.contains(&port) {
            continue;
        }
        if let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            used.insert(port);
            return Ok((listener, PortGuard(port)));
        }
    }
    Err("every port for the egress proxy is in use".into())
}

fn accept_loop(listener: TcpListener, stop: Arc<AtomicBool>, shared: Arc<Shared>) {
    let workers = Arc::new(Mutex::new(Vec::<JoinHandle<()>>::new()));
    for incoming in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = incoming else {
            continue;
        };
        if Instant::now() >= shared.deadline {
            let _ = write_http_error(&stream, 504, "Gateway Timeout", "the job ran out of time");
            continue;
        }
        let mut list = workers.lock().unwrap_or_else(PoisonError::into_inner);
        list.retain(|h| !h.is_finished());
        if list.len() >= MOST_WORKERS {
            let _ = write_http_error(&stream, 503, "Service Unavailable", "too many concurrent requests");
            continue;
        }
        let shared = Arc::clone(&shared);
        if let Ok(handle) = thread::Builder::new()
            .name("egress-worker".into())
            .spawn(move || handle_connection(stream, &shared))
        {
            list.push(handle);
        }
    }
    let list = std::mem::take(&mut *workers.lock().unwrap_or_else(PoisonError::into_inner));
    for handle in list {
        let _ = handle.join();
    }
}

struct ParsedHead {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    leftover: Vec<u8>,
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn read_head(stream: &mut TcpStream, deadline: Instant) -> Result<ParsedHead, (u16, &'static str, &'static str)> {
    let wait = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_secs(10));
    if wait.is_zero() {
        return Err((504, "Gateway Timeout", "timed out"));
    }
    let _ = stream.set_read_timeout(Some(wait));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= LONGEST_HEAD {
            return Err((431, "Request Header Fields Too Large", "request headers too large"));
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return Err((400, "Bad Request", "incomplete request")),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| (400, "Bad Request", "non-utf8 headers"))?;
    let mut lines = head.split("\r\n");
    let first = lines.next().ok_or((400, "Bad Request", "missing request line"))?;
    let mut parts = first.split(' ');
    let (Some(method), Some(target), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err((400, "Bad Request", "malformed request line"));
    };
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        return Err((505, "HTTP Version Not Supported", "unsupported HTTP version"));
    }
    let mut headers = Vec::new();
    let mut seen_unique = BTreeSet::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err((400, "Bad Request", "malformed header"));
        };
        if name.is_empty() || name.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
            return Err((400, "Bad Request", "invalid header name"));
        }
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host"
                | "content-length"
                | "transfer-encoding"
                | "proxy-authorization"
                | "x-pipeos-token"
                | "x-pipeos-secret"
        ) && !seen_unique.insert(lower)
        {
            return Err((400, "Bad Request", "duplicate critical header"));
        }
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }
    let leftover = buf[end + 4..].to_vec();
    Ok(ParsedHead {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        leftover,
    })
}

fn handle_connection(mut stream: TcpStream, shared: &Shared) {
    let head = match read_head(&mut stream, shared.deadline) {
        Ok(head) => head,
        Err((status, reason, msg)) => {
            let _ = write_http_error(&stream, status, reason, msg);
            return;
        }
    };
    if head.method.eq_ignore_ascii_case("CONNECT") {
        handle_connect(stream, head, shared);
    } else {
        handle_gateway(stream, head, shared);
    }
}

fn handle_connect(mut job: TcpStream, head: ParsedHead, shared: &Shared) {
    let auth = header_value(&head.headers, "proxy-authorization").unwrap_or("");
    if !crypto::same_bytes(auth.as_bytes(), shared.expected_proxy_auth.as_bytes()) {
        let _ = write_http_response(
            &job,
            407,
            "Proxy Authentication Required",
            &[("Proxy-Authenticate", "Basic realm=\"pipeos\"")],
            b"proxy authentication required\n",
        );
        return;
    }
    let Some((raw_host, raw_port)) = head.target.rsplit_once(':') else {
        let _ = write_http_error(&job, 400, "Bad Request", "CONNECT target needs host:port");
        return;
    };
    let Ok(port) = raw_port.parse::<u16>() else {
        let _ = write_http_error(&job, 400, "Bad Request", "invalid port");
        return;
    };
    let host = raw_host.trim().to_ascii_lowercase();
    if port != 443 && !shared.policy.allow_lan && !shared.test.allow_loopback {
        shared.record_blocked(format!("{host}:{port} (port refused)"));
        let _ = write_http_error(&job, 403, "Forbidden", "only port 443 is permitted");
        return;
    }
    if !host_is_allowlisted(&host, &shared.policy) {
        shared.record_blocked(host);
        let _ = write_http_error(&job, 403, "Forbidden", "site not on allowlist");
        return;
    }
    let addr = match resolve_checked(&host, port, shared) {
        Ok(addr) => addr,
        Err(msg) => {
            let _ = write_http_error(&job, 403, "Forbidden", &msg);
            return;
        }
    };
    let Ok(mut upstream) = TcpStream::connect_timeout(&addr, Duration::from_secs(10)) else {
        let _ = write_http_error(&job, 502, "Bad Gateway", "upstream connection failed");
        return;
    };
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = upstream.set_write_timeout(Some(Duration::from_secs(30)));
    if job.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").is_err() || job.flush().is_err() {
        return;
    }
    if !head.leftover.is_empty()
        && (!shared.take_bytes(head.leftover.len() as u64) || upstream.write_all(&head.leftover).is_err())
    {
        return;
    }

    // Pump job -> upstream on a helper thread so the client's ClientHello arrives
    // cleanly even if fragmented, while we inspect the upstream ServerHello before
    // letting any server handshake bytes reach the job.
    let Ok(mut job_read) = job.try_clone() else {
        return;
    };
    let Ok(mut upstream_write) = upstream.try_clone() else {
        return;
    };
    let sent_counter = Arc::new(AtomicU64::new(head.leftover.len() as u64));
    let sent_clone = Arc::clone(&sent_counter);
    let max_bytes = shared.max_bytes;
    let used_ref = &shared.used_bytes;
    // Use a scoped thread so we can borrow `shared` directly without extra clones!
    let mut bytes_received: u64 = 0;
    let mut blocked_tls: Option<String> = None;

    thread::scope(|scope| {
        let sender = scope.spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = job_read.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if !atomic_take(used_ref, max_bytes, n as u64) {
                    let _ = upstream_write.shutdown(Shutdown::Both);
                    break;
                }
                if upstream_write.write_all(&buf[..n]).is_err() {
                    break;
                }
                sent_clone.fetch_add(n as u64, Ordering::Relaxed);
            }
            let _ = upstream_write.shutdown(Shutdown::Write);
        });

        // Inspect the first TLS record (ServerHello) from upstream.
        let mut tls_head = [0u8; 5];
        if upstream.read_exact(&mut tls_head).is_ok() {
            let len = u16::from_be_bytes([tls_head[3], tls_head[4]]) as usize;
            if tls_head[0] != 0x16 || tls_head[1] != 0x03 || len == 0 || len > 16_384 {
                blocked_tls = Some(format!("{host} (non-TLS refused)"));
                let _ = upstream.shutdown(Shutdown::Both);
                let _ = job.shutdown(Shutdown::Both);
            } else {
                let mut record = vec![0u8; len];
                if upstream.read_exact(&mut record).is_ok() {
                    if !shared.policy.allow_tls12 && !is_tls13_server_hello(&record) {
                        blocked_tls = Some(format!("{host} (TLS 1.2 refused)"));
                        let _ = upstream.shutdown(Shutdown::Both);
                        let _ = job.shutdown(Shutdown::Both);
                    } else if shared.take_bytes((5 + len) as u64)
                        && job.write_all(&tls_head).is_ok()
                        && job.write_all(&record).is_ok()
                    {
                        bytes_received += (5 + len) as u64;
                        let mut buf = [0u8; 8192];
                        while let Ok(n) = upstream.read(&mut buf) {
                            if n == 0 || !shared.take_bytes(n as u64) || job.write_all(&buf[..n]).is_err() {
                                break;
                            }
                            bytes_received += n as u64;
                        }
                    }
                }
            }
        }
        let _ = job.shutdown(Shutdown::Both);
        let _ = upstream.shutdown(Shutdown::Both);
        let _ = sender.join();
    });

    if let Some(reason) = blocked_tls {
        shared.record_blocked(reason);
    } else {
        let bytes_sent = sent_counter.load(Ordering::Relaxed);
        shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record_allowed(&host, bytes_sent, bytes_received);
    }
}

fn handle_gateway(mut job: TcpStream, head: ParsedHead, shared: &Shared) {
    let token = header_value(&head.headers, "x-pipeos-token").unwrap_or("");
    if !crypto::same_bytes(token.as_bytes(), shared.token.as_bytes()) {
        let _ = write_http_error(&job, 401, "Unauthorized", "missing or invalid gateway token");
        return;
    }
    if header_value(&head.headers, "transfer-encoding").is_some() {
        let _ = write_http_error(&job, 501, "Not Implemented", "chunked request bodies are not supported");
        return;
    }
    let content_len = match header_value(&head.headers, "content-length") {
        None => 0usize,
        Some(raw) if raw.bytes().all(|b| b.is_ascii_digit()) => match raw.parse::<usize>() {
            Ok(n) if n <= GATEWAY_BODY_LIMIT => n,
            _ => {
                let _ = write_http_error(&job, 413, "Payload Too Large", "request body too large");
                return;
            }
        },
        Some(_) => {
            let _ = write_http_error(&job, 400, "Bad Request", "invalid content-length");
            return;
        }
    };
    let mut req_body = head.leftover;
    while req_body.len() < content_len {
        let mut buf = [0u8; 4096];
        match job.read(&mut buf) {
            Ok(0) | Err(_) => {
                let _ = write_http_error(&job, 400, "Bad Request", "truncated request body");
                return;
            }
            Ok(n) => req_body.extend_from_slice(&buf[..n]),
        }
    }
    req_body.truncate(content_len);

    if !matches!(
        head.method.as_str(),
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE"
    ) {
        let _ = write_http_error(&job, 405, "Method Not Allowed", "unsupported HTTP method");
        return;
    }

    let Some((host, port, upstream_path)) = parse_gateway_target(&head.target) else {
        let _ = write_http_error(&job, 400, "Bad Request", "target must be /https/<host>/<path>");
        return;
    };
    if port != 443 && !shared.policy.allow_lan && !shared.test.allow_loopback {
        shared.record_blocked(format!("{host}:{port} (port refused)"));
        let _ = write_http_error(&job, 403, "Forbidden", "only port 443 is permitted");
        return;
    }
    if !host_is_allowlisted(&host, &shared.policy) {
        shared.record_blocked(host);
        let _ = write_http_error(&job, 403, "Forbidden", "site not on allowlist");
        return;
    }

    let resolved_secret = if let Some(secret_name) = header_value(&head.headers, "x-pipeos-secret") {
        if !shared.policy.secrets.iter().any(|s| s == secret_name) {
            shared.record_blocked(format!("{host} (secret {secret_name} not allowed)"));
            let _ = write_http_error(&job, 403, "Forbidden", "secret not allowed for this job");
            return;
        }
        match vault::resolve_for_host(&shared.data_volume, secret_name, &host) {
            Ok(resolved) => Some((secret_name.to_string(), resolved)),
            Err(why) => {
                shared.record_blocked(format!("{host} (secret {secret_name} refused)"));
                let _ = write_http_error(&job, 403, "Forbidden", &why);
                return;
            }
        }
    } else {
        None
    };

    let addr = match resolve_checked(&host, port, shared) {
        Ok(addr) => addr,
        Err(msg) => {
            let _ = write_http_error(&job, 403, "Forbidden", &msg);
            return;
        }
    };
    let upstream_verifier = match shared.upstream_tls() {
        Ok(u) => u,
        Err(why) => {
            let _ = write_http_error(&job, 500, "Internal Server Error", &why);
            return;
        }
    };
    let Ok(tcp) = TcpStream::connect_timeout(&addr, Duration::from_secs(10)) else {
        let _ = write_http_error(&job, 502, "Bad Gateway", "upstream connection failed");
        return;
    };
    let mut tls = match upstream_verifier.connect(&host, Timed::new(tcp, shared.deadline), shared.policy.allow_tls12) {
        Ok(tls) => tls,
        Err(_) => {
            shared.record_blocked(format!("{host} (TLS refused)"));
            let _ = write_http_error(&job, 502, "Bad Gateway", "upstream TLS verification failed");
            return;
        }
    };

    let mut out_head = format!(
        "{} {upstream_path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n",
        head.method
    );
    let secret_header_lower = resolved_secret.as_ref().map(|(_, s)| s.header.to_ascii_lowercase());
    for (name, value) in &head.headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "connection" | "proxy-authorization" | "proxy-connection"
        ) || lower.starts_with("x-pipeos-")
        {
            continue;
        }
        if secret_header_lower.as_deref() == Some(lower.as_str()) {
            continue;
        }
        out_head += &format!("{name}: {value}\r\n");
    }

    let mut secret_echo: Option<SecretBytes> = None;
    let mut req_bytes = out_head.into_bytes();
    if let Some((_, resolved)) = resolved_secret.as_ref() {
        req_bytes.extend_from_slice(resolved.header.as_bytes());
        req_bytes.extend_from_slice(b": ");
        if resolved.bearer {
            req_bytes.extend_from_slice(b"Bearer ");
        }
        req_bytes.extend_from_slice(resolved.value.as_bytes());
        req_bytes.extend_from_slice(b"\r\n");
        secret_echo = Some(SecretBytes::new(resolved.value.as_bytes().to_vec()));
    }
    req_bytes.extend_from_slice(b"\r\n");
    req_bytes.extend_from_slice(&req_body);

    let sent_len = req_bytes.len() as u64;
    if !shared.take_bytes(sent_len) {
        req_bytes.fill(0);
        let _ = write_http_error(&job, 413, "Payload Too Large", "egress byte limit reached");
        return;
    }
    let write_res = tls.write_all(&req_bytes).and_then(|()| tls.flush());
    req_bytes.fill(0);
    if write_res.is_err() {
        let _ = write_http_error(&job, 502, "Bad Gateway", "failed writing to upstream");
        return;
    }

    let max_resp = (shared.budget_left() as usize).min(GATEWAY_BODY_LIMIT);
    let mut resp = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match tls.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if resp.len() + n > max_resp {
                    let _ = write_http_error(&job, 502, "Bad Gateway", "upstream response exceeded egress byte limit");
                    return;
                }
                resp.extend_from_slice(&buf[..n]);
            }
            Err(_) if !resp.is_empty() => break,
            Err(_) => {
                let _ = write_http_error(&job, 502, "Bad Gateway", "failed reading upstream response");
                return;
            }
        }
    }
    if !shared.take_bytes(resp.len() as u64) {
        let _ = write_http_error(&job, 502, "Bad Gateway", "egress byte limit reached");
        return;
    }
    if let Some(secret) = secret_echo.as_ref() {
        resp = redact_secret(&resp, secret.as_bytes());
    }
    let recv_len = resp.len() as u64;
    if job.write_all(&resp).is_ok() {
        let _ = job.flush();
    }
    let mut guard = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
    guard.record_allowed(&host, sent_len, recv_len);
    if let Some((secret_name, _)) = resolved_secret {
        guard.record_secret(&secret_name);
    }
}

fn parse_gateway_target(target: &str) -> Option<(String, u16, String)> {
    // Accept both origin-form `/https/host/path` and proxy absolute-form if a client sent it.
    let rest = if let Some(r) = target.strip_prefix("/https/") {
        r
    } else {
        let after_scheme = target.strip_prefix("http://")?;
        let (_, path) = after_scheme.split_once('/')?;
        path.strip_prefix("https/")?
    };
    let (host_port, path) = match rest.split_once('/') {
        Some((hp, p)) => (hp, format!("/{p}")),
        None => (rest, "/".to_string()),
    };
    if host_port.is_empty() || host_port.contains('@') {
        return None;
    }
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h.to_ascii_lowercase(), p.parse::<u16>().ok()?),
        None => (host_port.to_ascii_lowercase(), 443),
    };
    if host.is_empty() {
        return None;
    }
    Some((host, port, path))
}

fn host_is_allowlisted(host: &str, policy: &EgressPolicy) -> bool {
    policy.hosts.iter().any(|pattern| vault::host_matches(pattern, host))
}

fn resolve_checked(host: &str, port: u16, shared: &Shared) -> Result<SocketAddr, String> {
    if let Some(ip) = shared.test.host_overrides.get(host) {
        if !is_allowed_ip(*ip, shared.policy.allow_lan, shared.test.allow_loopback) {
            shared.record_blocked(format!("{host} (private address refused)"));
            return Err("private or local network address refused".into());
        }
        return Ok(SocketAddr::new(*ip, port));
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        let ip = IpAddr::V4(ip);
        if !is_allowed_ip(ip, shared.policy.allow_lan, shared.test.allow_loopback) {
            shared.record_blocked(format!("{host} (private address refused)"));
            return Err("private or local network address refused".into());
        }
        return Ok(SocketAddr::new(ip, port));
    }
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|_| {
            shared.record_blocked(format!("{host} (lookup failed)"));
            "site name could not be resolved".to_string()
        })?
        .collect();
    if addrs.is_empty() {
        shared.record_blocked(format!("{host} (no address)"));
        return Err("site name returned no addresses".into());
    }
    // Check EVERY returned IPv4 address (ignoring IPv6 only when an IPv4 exists? No:
    // PipeOS is IPv4-only, and rejecting any private IPv4 blocks DNS-rebinding tricks).
    let ipv4: Vec<SocketAddr> = addrs.into_iter().filter(|a| a.is_ipv4()).collect();
    if ipv4.is_empty() {
        shared.record_blocked(format!("{host} (no IPv4 address)"));
        return Err("site has no IPv4 address".into());
    }
    for addr in &ipv4 {
        if !is_allowed_ip(addr.ip(), shared.policy.allow_lan, shared.test.allow_loopback) {
            shared.record_blocked(format!("{host} (private address refused)"));
            return Err("private or local network address refused".into());
        }
    }
    Ok(ipv4[0])
}

/// Whether `ip` may be dialed by the proxy under `allow_lan` and `allow_loopback`.
#[must_use]
pub fn is_allowed_ip(ip: IpAddr, allow_lan: bool, allow_loopback: bool) -> bool {
    let IpAddr::V4(v4) = ip else {
        return false;
    };
    if allow_loopback && v4.is_loopback() {
        return true;
    }
    let o = v4.octets();
    if v4.is_loopback()
        || v4.is_unspecified()
        || v4.is_link_local()
        || v4.is_multicast()
        || v4.is_broadcast()
        // CGNAT 100.64.0.0/10
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        // Reserved 240.0.0.0/4
        || o[0] >= 240
    {
        return false;
    }
    if vault::is_rfc1918(v4) {
        return allow_lan;
    }
    true
}

/// Checks whether a TLS Handshake record payload begins with a TLS 1.3 `ServerHello`.
#[must_use]
pub fn is_tls13_server_hello(record: &[u8]) -> bool {
    if record.len() < 42 || record[0] != 0x02 {
        return false;
    }
    let sid_len = usize::from(record[38]);
    let cipher_at = 39 + sid_len;
    if record.len() < cipher_at + 2 {
        return false;
    }
    // TLS 1.3 cipher suites are all in 0x13xx (RFC 8446 Appendix B.4).
    record[cipher_at] == 0x13
}

/// Replaces any exact occurrence of `secret` (>= 4 bytes) in `data` with `[REDACTED]`.
#[must_use]
pub fn redact_secret(data: &[u8], secret: &[u8]) -> Vec<u8> {
    if secret.len() < 4 || data.len() < secret.len() {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(secret) {
            out.extend_from_slice(b"[REDACTED]");
            i += secret.len();
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

fn atomic_take(used: &AtomicU64, limit: u64, amount: u64) -> bool {
    let mut cur = used.load(Ordering::Relaxed);
    loop {
        let Some(next) = cur.checked_add(amount) else {
            return false;
        };
        if next > limit {
            return false;
        }
        match used.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

fn write_http_error(stream: &TcpStream, status: u16, reason: &str, message: &str) -> io::Result<()> {
    let body = format!("{message}\n");
    write_http_response(stream, status, reason, &[], body.as_bytes())
}

fn write_http_response(
    mut stream: &TcpStream,
    status: u16,
    reason: &str,
    extra: &[(&str, &str)],
    body: &[u8],
) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\n");
    for (k, v) in extra {
        head += &format!("{k}: {v}\r\n");
    }
    head += &format!("Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let bits = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((bits >> 18) & 63) as usize]));
        out.push(char::from(TABLE[((bits >> 12) & 63) as usize]));
        out.push(if chunk.len() > 1 {
            char::from(TABLE[((bits >> 6) & 63) as usize])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(TABLE[(bits & 63) as usize])
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_filter_blocks_ssrf_and_unlocks_only_rfc1918_when_allow_lan() {
        let pub_ip: IpAddr = "198.51.100.2".parse().unwrap();
        let lan_10: IpAddr = "10.0.1.5".parse().unwrap();
        let lan_172: IpAddr = "172.16.4.8".parse().unwrap();
        let lan_192: IpAddr = "192.168.1.20".parse().unwrap();
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let meta: IpAddr = "169.254.169.254".parse().unwrap();
        let cgnat: IpAddr = "100.64.0.1".parse().unwrap();
        let v6: IpAddr = "::1".parse().unwrap();

        assert!(is_allowed_ip(pub_ip, false, false));
        assert!(!is_allowed_ip(lan_10, false, false));
        assert!(!is_allowed_ip(lan_172, false, false));
        assert!(!is_allowed_ip(lan_192, false, false));
        assert!(!is_allowed_ip(lo, true, false));
        assert!(!is_allowed_ip(meta, true, false));
        assert!(!is_allowed_ip(cgnat, true, false));
        assert!(!is_allowed_ip(v6, true, true));

        assert!(is_allowed_ip(lan_10, true, false));
        assert!(is_allowed_ip(lan_172, true, false));
        assert!(is_allowed_ip(lan_192, true, false));
        assert!(is_allowed_ip(lo, false, true));
    }

    #[test]
    fn tls_server_hello_distinguishes_tls13_from_tls12() {
        let hello_with_cipher = |hi: u8, lo: u8| {
            let mut rec = vec![0u8; 44];
            rec[0] = 0x02; // ServerHello
            rec[38] = 0; // session_id_len = 0
            rec[39] = hi;
            rec[40] = lo;
            rec
        };
        assert!(is_tls13_server_hello(&hello_with_cipher(0x13, 0x01)));
        assert!(is_tls13_server_hello(&hello_with_cipher(0x13, 0x02)));
        assert!(!is_tls13_server_hello(&hello_with_cipher(0xc0, 0x2f)));
        assert!(!is_tls13_server_hello(&[0x01, 0x00]));
    }

    #[test]
    fn secret_echo_redaction_strips_secret_bytes() {
        let raw = b"HTTP/1.1 400 Bad Request\r\n\r\ninvalid key sk-secret-999 given";
        let clean = redact_secret(raw, b"sk-secret-999");
        assert_eq!(clean, b"HTTP/1.1 400 Bad Request\r\n\r\ninvalid key [REDACTED] given");
    }

    #[test]
    fn gateway_target_parses_origin_and_absolute_forms() {
        assert_eq!(
            parse_gateway_target("/https/api.anthropic.com/v1/messages"),
            Some(("api.anthropic.com".into(), 443, "/v1/messages".into()))
        );
        assert_eq!(
            parse_gateway_target("/https/nas.local:8443/upload"),
            Some(("nas.local".into(), 8443, "/upload".into()))
        );
        assert_eq!(
            parse_gateway_target("http://127.0.0.1:38000/https/api.stripe.com/v1/charges"),
            Some(("api.stripe.com".into(), 443, "/v1/charges".into()))
        );
        assert!(parse_gateway_target("/http/api.example/x").is_none());
    }

    #[test]
    fn live_proxy_enforces_allowlist_tls13_ssrf_and_secret_injection() {
        use crypto::certificate::{authority, signed_by};
        use crypto::tls::Browsers;

        let dir = std::env::temp_dir().join(format!("pipeosd-egress-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let ca = authority("api.example", now).unwrap();
        let leaf = signed_by(&ca, "api.example", now).unwrap();
        let ca_path = dir.join("ca.pem");
        std::fs::write(&ca_path, &ca.certificate).unwrap();

        vault::set(&dir, "api-key", "api.example", "x-api-key", false, "sk-live-secret-999").unwrap();

        // Mock TLS 1.3 HTTPS server using crypto::tls::Browsers
        let browsers = Arc::new(Browsers::new().unwrap());
        browsers
            .show("api.example", leaf.certificate.as_bytes(), leaf.key.as_bytes())
            .unwrap();
        let https_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let https_port = https_listener.local_addr().unwrap().port();
        let b_srv = Arc::clone(&browsers);
        let https_handle = thread::spawn(move || {
            for stream in https_listener.incoming().take(2) {
                let Ok(stream) = stream else { break };
                let Ok(mut tls) = b_srv.accept(Timed::new(stream, Instant::now() + Duration::from_secs(5))) else {
                    continue;
                };
                let mut req = [0u8; 2048];
                let n = tls.read(&mut req).unwrap_or(0);
                let text = String::from_utf8_lossy(&req[..n]);
                let has_key = text.contains("x-api-key: sk-live-secret-999");
                // Echo the secret intentionally to verify gateway echo redaction
                let body = if has_key {
                    "ok leaked=sk-live-secret-999"
                } else {
                    "no-key"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.write_all(resp.as_bytes());
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });

        // Mock TLS 1.2 ServerHello responder
        let tls12_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let tls12_port = tls12_listener.local_addr().unwrap().port();
        let tls12_handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = tls12_listener.accept() {
                let mut ch = [0u8; 512];
                let _ = stream.read(&mut ch);
                let mut sh = vec![0u8; 49];
                sh[0] = 0x16;
                sh[1] = 0x03;
                sh[2] = 0x03;
                sh[3] = 0x00;
                sh[4] = 44;
                sh[5] = 0x02; // ServerHello
                sh[43] = 0; // sid_len
                sh[44] = 0xc0;
                sh[45] = 0x2f; // TLS 1.2 ECDHE-RSA-AES128-GCM-SHA256
                let _ = stream.write_all(&sh);
                let _ = stream.flush();
            }
        });

        let mut overrides = BTreeMap::new();
        overrides.insert("api.example".into(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        overrides.insert("tls12.example".into(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        overrides.insert("other.example".into(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        overrides.insert("ssrf.example".into(), IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)));

        let policy = EgressPolicy {
            hosts: vec![
                "api.example".into(),
                "tls12.example".into(),
                "other.example".into(),
                "ssrf.example".into(),
            ],
            secrets: vec!["api-key".into()],
            max_bytes: None,
            allow_lan: false,
            allow_tls12: false,
        };
        let proxy = RunningProxy::start(
            policy,
            dir.clone(),
            ca_path,
            Instant::now() + Duration::from_secs(15),
            TestOptions {
                allow_loopback: true,
                host_overrides: overrides,
            },
        )
        .unwrap();

        let env = proxy.env_vars();
        let proxy_addr = proxy.addr;
        let token = env
            .iter()
            .find(|(k, _)| *k == "PIPEOS_GATEWAY_TOKEN")
            .unwrap()
            .1
            .clone();
        let auth_hdr = format!("Basic {}", base64_encode(format!("job:{token}").as_bytes()));

        // 1. Unallowlisted CONNECT is blocked (403)
        let mut s = TcpStream::connect(proxy_addr).unwrap();
        write!(
            s,
            "CONNECT evil.example:443 HTTP/1.1\r\nHost: evil.example:443\r\nProxy-Authorization: {auth_hdr}\r\n\r\n"
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");

        // 2. SSRF to RFC1918 (10.0.0.5) is blocked when allow_lan = false
        let mut s = TcpStream::connect(proxy_addr).unwrap();
        write!(
            s,
            "CONNECT ssrf.example:443 HTTP/1.1\r\nHost: ssrf.example:443\r\nProxy-Authorization: {auth_hdr}\r\n\r\n"
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");

        // 3. CONNECT to TLS 1.3 mock server succeeds and relays verified TLS
        let mut s = TcpStream::connect(proxy_addr).unwrap();
        write!(
            s,
            "CONNECT api.example:{https_port} HTTP/1.1\r\nHost: api.example:{https_port}\r\nProxy-Authorization: {auth_hdr}\r\n\r\n"
        )
        .unwrap();
        let mut head_buf = [0u8; 64];
        let n = s.read(&mut head_buf).unwrap();
        assert!(
            std::str::from_utf8(&head_buf[..n]).unwrap().contains("200"),
            "connect ok"
        );
        let client_tls = Upstream::from_ca_pem(ca.certificate.as_bytes()).unwrap();
        let mut tls = client_tls
            .connect(
                "api.example",
                Timed::new(s, Instant::now() + Duration::from_secs(5)),
                false,
            )
            .unwrap();
        tls.write_all(b"GET /ping HTTP/1.1\r\nHost: api.example\r\nConnection: close\r\n\r\n")
            .unwrap();
        tls.flush().unwrap();
        let mut resp = String::new();
        tls.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("no-key"), "{resp}");

        // 4. CONNECT to TLS 1.2 server is refused when allow_tls12 = false
        let mut s = TcpStream::connect(proxy_addr).unwrap();
        write!(
            s,
            "CONNECT tls12.example:{tls12_port} HTTP/1.1\r\nHost: tls12.example:{tls12_port}\r\nProxy-Authorization: {auth_hdr}\r\n\r\n"
        )
        .unwrap();
        let mut head_buf = [0u8; 64];
        let n = s.read(&mut head_buf).unwrap();
        assert!(std::str::from_utf8(&head_buf[..n]).unwrap().contains("200"));
        // Send a dummy ClientHello; proxy must drop the tunnel on seeing TLS 1.2 ServerHello
        s.write_all(&[0x16, 0x03, 0x01, 0x00, 0x05, 0x01, 0x00, 0x00, 0x01, 0x00])
            .unwrap();
        let mut after = Vec::new();
        let _ = s.read_to_end(&mut after);
        assert!(after.is_empty(), "TLS 1.2 ServerHello must not be forwarded");

        // 5. PIPEOS_GATEWAY injects bound secret for api.example and redacts echo
        let mut s = TcpStream::connect(proxy_addr).unwrap();
        write!(
            s,
            "GET /https/api.example:{https_port}/v1/test HTTP/1.1\r\nHost: {proxy_addr}\r\nX-PipeOS-Token: {token}\r\nX-PipeOS-Secret: api-key\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("ok leaked=[REDACTED]"), "{resp}");
        assert!(!resp.contains("sk-live-secret-999"), "{resp}");

        // 6. PIPEOS_GATEWAY refuses sending api-key to other.example
        let mut s = TcpStream::connect(proxy_addr).unwrap();
        write!(
            s,
            "GET /https/other.example:{https_port}/v1/test HTTP/1.1\r\nHost: {proxy_addr}\r\nX-PipeOS-Token: {token}\r\nX-PipeOS-Secret: api-key\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 403"), "{resp}");

        let summary = proxy.finish();
        assert!(
            summary
                .allowed
                .iter()
                .any(|h| h.host == "api.example" && h.requests == 2)
        );
        assert!(summary.blocked.contains(&"evil.example".to_string()));
        assert!(summary.blocked.iter().any(|b| b.contains("ssrf.example")));
        assert!(summary.blocked.iter().any(|b| b.contains("tls12.example")));
        assert!(summary.blocked.iter().any(|b| b.contains("other.example")));
        assert_eq!(summary.secrets_used, vec!["api-key".to_string()]);

        let _ = https_handle.join();
        let _ = tls12_handle.join();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
