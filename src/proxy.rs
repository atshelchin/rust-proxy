use crate::config::Policy;
use crate::resolver;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tracing::{info, warn};

/// Handle a single client connection.
/// Parses the first HTTP request line to determine CONNECT or plain HTTP.
pub async fn handle_client(client: TcpStream, policy: &Policy) -> Result<(), String> {
    let mut reader = BufReader::new(client);

    // Read the first request line (e.g., "CONNECT host:443 HTTP/1.1" or "GET http://... HTTP/1.1")
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .await
        .map_err(|e| format!("read request line: {e}"))?;

    let request_line = request_line.trim().to_string();
    if request_line.is_empty() {
        return Err("empty request".into());
    }

    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Err(format!("malformed request: {}", request_line));
    }

    let method = parts[0].to_uppercase();

    if method == "CONNECT" {
        // HTTPS/WSS tunnel: CONNECT host:port HTTP/1.1
        handle_connect(reader, parts[1], policy).await
    } else {
        // Plain HTTP: GET http://host/path HTTP/1.1
        handle_http(reader, &request_line, policy).await
    }
}

/// Handle CONNECT method (HTTPS/WSS tunneling).
/// This is the hot path for all TLS connections — must be zero-copy.
async fn handle_connect(
    mut client: BufReader<TcpStream>,
    target: &str,
    policy: &Policy,
) -> Result<(), String> {
    let (host, port) = parse_host_port(target, 443)?;

    // ── Policy check ──
    if !policy.is_allowed(&host) {
        warn!("BLOCKED CONNECT to {}:{}", host, port);
        // Drain remaining headers
        drain_headers(&mut client).await;
        let mut inner = client.into_inner();
        inner
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .ok();
        return Err(format!("blocked: {}:{}", host, port));
    }

    info!("CONNECT {}:{}", host, port);

    // Drain remaining request headers (read until empty line)
    drain_headers(&mut client).await;

    // Resolve and connect to target
    let addrs = tokio::task::spawn_blocking({
        let host = host.clone();
        move || resolver::resolve(&host, port)
    })
    .await
    .map_err(|e| format!("spawn_blocking: {e}"))?
    .map_err(|e| e.to_string())?;

    let remote = TcpStream::connect(addrs.as_slice())
        .await
        .map_err(|e| format!("connect to {}:{}: {e}", host, port))?;

    // Send 200 OK to client
    let mut client_stream = client.into_inner();
    client_stream
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .map_err(|e| format!("write 200: {e}"))?;

    // Bidirectional copy — zero-copy with tokio::io::copy
    let (mut client_read, mut client_write) = client_stream.into_split();
    let (mut remote_read, mut remote_write) = remote.into_split();

    let c2r = tokio::io::copy(&mut client_read, &mut remote_write);
    let r2c = tokio::io::copy(&mut remote_read, &mut client_write);

    // Run both directions concurrently, finish when either side closes
    tokio::select! {
        r = c2r => { r.map_err(|e| format!("c→r: {e}"))?; }
        r = r2c => { r.map_err(|e| format!("r→c: {e}"))?; }
    }

    Ok(())
}

/// Handle plain HTTP request (non-TLS).
async fn handle_http(
    mut client: BufReader<TcpStream>,
    request_line: &str,
    policy: &Policy,
) -> Result<(), String> {
    // Parse URL from request line: "GET http://host:port/path HTTP/1.1"
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 3 {
        return Err("malformed HTTP request".into());
    }

    let url = parts[1];
    let (host, port, path) = parse_url(url)?;

    // ── Policy check ──
    if !policy.is_allowed(&host) {
        warn!("BLOCKED HTTP to {}:{}", host, port);
        drain_headers(&mut client).await;
        let mut inner = client.into_inner();
        inner
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .ok();
        return Err(format!("blocked: {}:{}", host, port));
    }

    info!("HTTP {} {}:{}{}", parts[0], host, port, path);

    // Read remaining headers
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        client.read_line(&mut line).await.map_err(|e| format!("read header: {e}"))?;
        if line.trim().is_empty() {
            break;
        }
        // Skip Proxy-* headers, rewrite Host
        let lower = line.to_lowercase();
        if lower.starts_with("proxy-") {
            continue;
        }
        headers.push_str(&line);
    }

    // Connect to target
    let addrs = tokio::task::spawn_blocking({
        let host = host.clone();
        move || resolver::resolve(&host, port)
    })
    .await
    .map_err(|e| format!("spawn_blocking: {e}"))?
    .map_err(|e| e.to_string())?;

    let mut remote = TcpStream::connect(addrs.as_slice())
        .await
        .map_err(|e| format!("connect to {}:{}: {e}", host, port))?;

    // Forward request with relative path
    let rewritten = format!("{} {} {}\r\n", parts[0], path, parts[2]);
    remote.write_all(rewritten.as_bytes()).await.map_err(|e| format!("write: {e}"))?;
    remote.write_all(headers.as_bytes()).await.map_err(|e| format!("write: {e}"))?;
    remote.write_all(b"\r\n").await.map_err(|e| format!("write: {e}"))?;

    // Bidirectional relay
    let mut client_stream = client.into_inner();
    let (mut client_read, mut client_write) = client_stream.into_split();
    let (mut remote_read, mut remote_write) = remote.into_split();

    let c2r = tokio::io::copy(&mut client_read, &mut remote_write);
    let r2c = tokio::io::copy(&mut remote_read, &mut client_write);

    tokio::select! {
        r = c2r => { r.ok(); }
        r = r2c => { r.ok(); }
    }

    Ok(())
}

// ── Helpers ──

fn parse_host_port(target: &str, default_port: u16) -> Result<(String, u16), String> {
    if let Some(colon_pos) = target.rfind(':') {
        let host = &target[..colon_pos];
        let port: u16 = target[colon_pos + 1..]
            .parse()
            .map_err(|_| format!("invalid port in: {}", target))?;
        Ok((host.to_string(), port))
    } else {
        Ok((target.to_string(), default_port))
    }
}

fn parse_url(url: &str) -> Result<(String, u16, String), String> {
    let without_scheme = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);

    let (host_port, path) = match without_scheme.find('/') {
        Some(pos) => (&without_scheme[..pos], &without_scheme[pos..]),
        None => (without_scheme, "/"),
    };

    let (host, port) = parse_host_port(host_port, 80)?;
    Ok((host, port, path.to_string()))
}

async fn drain_headers(reader: &mut BufReader<TcpStream>) {
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if line.trim().is_empty() {
                    break;
                }
            }
        }
    }
}
