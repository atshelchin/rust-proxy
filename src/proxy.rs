use crate::config::{Policy, UpstreamProxy, UpstreamProxyType};
use crate::resolver;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tracing::{info, warn};

pub async fn handle_client(client: TcpStream, policy: &Policy) -> Result<(), String> {
    let mut reader = BufReader::new(client);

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
        handle_connect(reader, parts[1], policy).await
    } else {
        handle_http(reader, &request_line, policy).await
    }
}

async fn handle_connect(
    mut client: BufReader<TcpStream>,
    target: &str,
    policy: &Policy,
) -> Result<(), String> {
    let (host, port) = parse_host_port(target, 443)?;

    if !policy.is_allowed(&host) {
        warn!("BLOCKED CONNECT to {}:{}", host, port);
        drain_headers(&mut client).await;
        let mut inner = client.into_inner();
        inner
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .ok();
        return Err(format!("blocked: {}:{}", host, port));
    }

    drain_headers(&mut client).await;

    // Connect to target — either direct or via upstream proxy
    let remote = if policy.needs_upstream(&host) {
        let upstream = policy.upstream.as_ref().unwrap();
        info!("CONNECT {}:{} via upstream {}:{}", host, port, upstream.host, upstream.port);
        connect_via_upstream(upstream, &host, port).await?
    } else {
        info!("CONNECT {}:{} direct", host, port);
        connect_direct(&host, port).await?
    };

    // Send 200 OK to client
    let mut client_stream = client.into_inner();
    client_stream
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .map_err(|e| format!("write 200: {e}"))?;

    // Bidirectional zero-copy relay
    relay(client_stream, remote).await
}

async fn handle_http(
    mut client: BufReader<TcpStream>,
    request_line: &str,
    policy: &Policy,
) -> Result<(), String> {
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 3 {
        return Err("malformed HTTP request".into());
    }

    let url = parts[1];
    let (host, port, path) = parse_url(url)?;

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

    // Read remaining headers
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        client
            .read_line(&mut line)
            .await
            .map_err(|e| format!("read header: {e}"))?;
        if line.trim().is_empty() {
            break;
        }
        let lower = line.to_lowercase();
        if lower.starts_with("proxy-") {
            continue;
        }
        headers.push_str(&line);
    }

    // Connect to target
    let mut remote = if policy.needs_upstream(&host) {
        let upstream = policy.upstream.as_ref().unwrap();
        info!("HTTP {} {}:{}{} via upstream", parts[0], host, port, path);
        connect_via_upstream(upstream, &host, port).await?
    } else {
        info!("HTTP {} {}:{}{} direct", parts[0], host, port, path);
        connect_direct(&host, port).await?
    };

    // Forward request with relative path
    let rewritten = format!("{} {} {}\r\n", parts[0], path, parts[2]);
    remote.write_all(rewritten.as_bytes()).await.map_err(|e| format!("write: {e}"))?;
    remote.write_all(headers.as_bytes()).await.map_err(|e| format!("write: {e}"))?;
    remote.write_all(b"\r\n").await.map_err(|e| format!("write: {e}"))?;

    let client_stream = client.into_inner();
    relay(client_stream, remote).await
}

// ── Connection methods ──

async fn connect_direct(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs = tokio::task::spawn_blocking({
        let host = host.to_string();
        move || resolver::resolve(&host, port)
    })
    .await
    .map_err(|e| format!("spawn_blocking: {e}"))?
    .map_err(|e| e.to_string())?;

    TcpStream::connect(addrs.as_slice())
        .await
        .map_err(|e| format!("connect to {}:{}: {e}", host, port))
}

async fn connect_via_upstream(
    upstream: &UpstreamProxy,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, String> {
    // Connect to the upstream proxy first
    let proxy_addrs = tokio::task::spawn_blocking({
        let host = upstream.host.clone();
        let port = upstream.port;
        move || resolver::resolve(&host, port)
    })
    .await
    .map_err(|e| format!("spawn_blocking: {e}"))?
    .map_err(|e| e.to_string())?;

    let mut stream = TcpStream::connect(proxy_addrs.as_slice())
        .await
        .map_err(|e| format!("connect to upstream {}:{}: {e}", upstream.host, upstream.port))?;

    match upstream.proxy_type {
        UpstreamProxyType::Http => {
            // Send HTTP CONNECT to upstream proxy
            let connect_req = format!(
                "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\n\r\n",
                target_host, target_port, target_host, target_port
            );
            stream
                .write_all(connect_req.as_bytes())
                .await
                .map_err(|e| format!("write CONNECT to upstream: {e}"))?;

            // Read response (expect "HTTP/1.1 200 ...")
            let mut buf = vec![0u8; 4096];
            let n = stream
                .read(&mut buf)
                .await
                .map_err(|e| format!("read upstream response: {e}"))?;
            let response = String::from_utf8_lossy(&buf[..n]);
            if !response.contains("200") {
                return Err(format!(
                    "upstream proxy rejected CONNECT to {}:{}: {}",
                    target_host,
                    target_port,
                    response.lines().next().unwrap_or("unknown")
                ));
            }
        }
        UpstreamProxyType::Socks5 => {
            // SOCKS5 handshake (RFC 1928)

            // 1. Greeting: version=5, 1 method, no auth (0x00)
            stream
                .write_all(&[0x05, 0x01, 0x00])
                .await
                .map_err(|e| format!("socks5 greeting: {e}"))?;

            // 2. Server response: version=5, chosen method
            let mut resp = [0u8; 2];
            stream
                .read_exact(&mut resp)
                .await
                .map_err(|e| format!("socks5 greeting response: {e}"))?;
            if resp[0] != 0x05 || resp[1] != 0x00 {
                return Err(format!(
                    "socks5 auth failed: {:02x}{:02x}",
                    resp[0], resp[1]
                ));
            }

            // 3. Connection request: CMD=CONNECT(0x01), ATYP=DOMAIN(0x03)
            let host_bytes = target_host.as_bytes();
            let mut req = Vec::with_capacity(7 + host_bytes.len());
            req.push(0x05); // version
            req.push(0x01); // CMD: connect
            req.push(0x00); // reserved
            req.push(0x03); // ATYP: domain name
            req.push(host_bytes.len() as u8);
            req.extend_from_slice(host_bytes);
            req.push((target_port >> 8) as u8);
            req.push((target_port & 0xff) as u8);

            stream
                .write_all(&req)
                .await
                .map_err(|e| format!("socks5 connect request: {e}"))?;

            // 4. Server response: at least 4 bytes header
            let mut resp_header = [0u8; 4];
            stream
                .read_exact(&mut resp_header)
                .await
                .map_err(|e| format!("socks5 connect response: {e}"))?;

            if resp_header[1] != 0x00 {
                return Err(format!(
                    "socks5 connect to {}:{} failed: status=0x{:02x}",
                    target_host, target_port, resp_header[1]
                ));
            }

            // Drain remaining response bytes (bound address)
            match resp_header[3] {
                0x01 => {
                    // IPv4: 4 bytes addr + 2 bytes port
                    let mut drain = [0u8; 6];
                    stream.read_exact(&mut drain).await.ok();
                }
                0x03 => {
                    // Domain: 1 byte len + N bytes + 2 bytes port
                    let mut len_buf = [0u8; 1];
                    stream.read_exact(&mut len_buf).await.ok();
                    let mut drain = vec![0u8; len_buf[0] as usize + 2];
                    stream.read_exact(&mut drain).await.ok();
                }
                0x04 => {
                    // IPv6: 16 bytes addr + 2 bytes port
                    let mut drain = [0u8; 18];
                    stream.read_exact(&mut drain).await.ok();
                }
                _ => {}
            }
        }
    }

    Ok(stream)
}

// ── Helpers ──

async fn relay(client: TcpStream, remote: TcpStream) -> Result<(), String> {
    let (mut cr, mut cw) = client.into_split();
    let (mut rr, mut rw) = remote.into_split();

    let c2r = tokio::io::copy(&mut cr, &mut rw);
    let r2c = tokio::io::copy(&mut rr, &mut cw);

    tokio::select! {
        r = c2r => { r.map_err(|e| format!("c→r: {e}"))?; }
        r = r2c => { r.map_err(|e| format!("r→c: {e}"))?; }
    }

    Ok(())
}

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
