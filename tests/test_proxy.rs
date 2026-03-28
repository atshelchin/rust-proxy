use rust_proxy::config::Config;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Start the proxy on a random port, return the address.
async fn start_proxy() -> (String, tokio::task::JoinHandle<()>) {
    let config = Config::load("config.toml").expect("load config");
    let policy = Arc::new(config.policy);

    // Bind to random port
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();

    let handle = tokio::spawn(async move {
        loop {
            if let Ok((stream, _)) = listener.accept().await {
                let policy = policy.clone();
                tokio::spawn(async move {
                    let _ = rust_proxy::proxy::handle_client(stream, &policy).await;
                });
            }
        }
    });

    // Give the listener a moment
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    (addr, handle)
}

/// Start a mock target server that echoes back what it receives.
async fn start_echo_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();

    tokio::spawn(async move {
        loop {
            if let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    if let Ok(n) = stream.read(&mut buf).await {
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                            n,
                            String::from_utf8_lossy(&buf[..n])
                        );
                        let _ = stream.write_all(response.as_bytes()).await;
                    }
                });
            }
        }
    });

    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    addr
}

#[tokio::test]
async fn test_connect_blocked_domain() {
    let (proxy_addr, _handle) = start_proxy().await;

    let mut stream = TcpStream::connect(&proxy_addr).await.unwrap();
    stream
        .write_all(b"CONNECT evil.com:443 HTTP/1.1\r\nHost: evil.com\r\n\r\n")
        .await
        .unwrap();

    let mut buf = vec![0u8; 1024];
    let n = stream.read(&mut buf).await.unwrap();
    let response = String::from_utf8_lossy(&buf[..n]);
    assert!(response.contains("403"), "expected 403 for blocked domain, got: {}", response);
}

#[tokio::test]
async fn test_connect_allowed_domain() {
    let (proxy_addr, _handle) = start_proxy().await;

    let mut stream = TcpStream::connect(&proxy_addr).await.unwrap();
    // localhost is always allowed
    stream
        .write_all(b"CONNECT localhost:1 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();

    let mut buf = vec![0u8; 1024];
    let n = stream.read(&mut buf).await.unwrap();
    let response = String::from_utf8_lossy(&buf[..n]);
    // Will either get 200 (connect succeeded) or a connection error — but NOT 403
    assert!(!response.contains("403"), "localhost should not be blocked");
}

#[tokio::test]
async fn test_http_blocked_domain() {
    let (proxy_addr, _handle) = start_proxy().await;

    let mut stream = TcpStream::connect(&proxy_addr).await.unwrap();
    stream
        .write_all(b"GET http://evil.com/steal HTTP/1.1\r\nHost: evil.com\r\n\r\n")
        .await
        .unwrap();

    let mut buf = vec![0u8; 1024];
    let n = stream.read(&mut buf).await.unwrap();
    let response = String::from_utf8_lossy(&buf[..n]);
    assert!(response.contains("403"), "expected 403 for blocked HTTP, got: {}", response);
}

#[tokio::test]
async fn test_empty_request() {
    let (proxy_addr, _handle) = start_proxy().await;

    let mut stream = TcpStream::connect(&proxy_addr).await.unwrap();
    stream.shutdown().await.ok();

    // Should not crash the proxy
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Proxy still works — connect again
    let mut stream2 = TcpStream::connect(&proxy_addr).await.unwrap();
    stream2
        .write_all(b"CONNECT evil.com:443 HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    let mut buf = vec![0u8; 1024];
    let n = stream2.read(&mut buf).await.unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).contains("403"));
}

#[tokio::test]
async fn test_malformed_request() {
    let (proxy_addr, _handle) = start_proxy().await;

    let mut stream = TcpStream::connect(&proxy_addr).await.unwrap();
    stream.write_all(b"GARBAGE\r\n\r\n").await.unwrap();

    // Should not crash the proxy
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Proxy still accepts new connections
    let result = TcpStream::connect(&proxy_addr).await;
    assert!(result.is_ok(), "proxy should still be alive");
}
