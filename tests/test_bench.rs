use rust_proxy::config::Config;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn start_proxy() -> String {
    let config = Config::load("config.toml").expect("load config");
    let policy = Arc::new(config.policy);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();

    tokio::spawn(async move {
        loop {
            if let Ok((stream, _)) = listener.accept().await {
                let policy = policy.clone();
                tokio::spawn(async move {
                    let _ = rust_proxy::proxy::handle_client(stream, &policy).await;
                });
            }
        }
    });

    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    addr
}

/// Benchmark: measure how fast the proxy can reject blocked connections.
#[tokio::test]
async fn bench_blocked_reject_latency() {
    let proxy_addr = start_proxy().await;
    let iterations = 100;

    // Warmup
    for _ in 0..5 {
        let mut s = TcpStream::connect(&proxy_addr).await.unwrap();
        s.write_all(b"CONNECT evil.com:443 HTTP/1.1\r\n\r\n").await.unwrap();
        let mut buf = [0u8; 256];
        s.read(&mut buf).await.ok();
    }

    let start = Instant::now();
    for _ in 0..iterations {
        let mut s = TcpStream::connect(&proxy_addr).await.unwrap();
        s.write_all(b"CONNECT evil.com:443 HTTP/1.1\r\n\r\n").await.unwrap();
        let mut buf = [0u8; 256];
        s.read(&mut buf).await.ok();
    }
    let elapsed = start.elapsed();

    let avg_us = elapsed.as_micros() as f64 / iterations as f64;
    println!("\n=== Reject Latency Benchmark ===");
    println!("  {} iterations in {:.1}ms", iterations, elapsed.as_millis());
    println!("  avg: {:.0}μs per rejection", avg_us);
    println!("  throughput: {:.0} rejections/sec", 1_000_000.0 / avg_us);
    assert!(avg_us < 5000.0, "reject should take < 5ms, got {:.0}μs", avg_us);
}

/// Benchmark: measure policy check overhead (pure CPU, no network).
#[test]
fn bench_policy_check() {
    let config = Config::load("config.toml").expect("load config");
    let iterations = 1_000_000;

    let start = Instant::now();
    for _ in 0..iterations {
        let _ = config.policy.is_allowed("gamma-api.polymarket.com");
        let _ = config.policy.is_allowed("evil.com");
        let _ = config.policy.needs_upstream("stream.binance.com");
    }
    let elapsed = start.elapsed();

    let ops = iterations * 3;
    let ns_per_op = elapsed.as_nanos() as f64 / ops as f64;
    println!("\n=== Policy Check Benchmark ===");
    println!("  {} ops in {:.1}ms", ops, elapsed.as_millis());
    println!("  avg: {:.0}ns per check", ns_per_op);
    println!("  throughput: {:.0}M checks/sec", 1_000.0 / ns_per_op);
    assert!(ns_per_op < 1000.0, "policy check should take < 1μs, got {:.0}ns", ns_per_op);
}

/// Benchmark: measure concurrent connection handling.
#[tokio::test]
async fn bench_concurrent_reject() {
    let proxy_addr = start_proxy().await;
    let concurrency = 50;
    let per_task = 20;

    let start = Instant::now();
    let mut handles = Vec::new();

    for _ in 0..concurrency {
        let addr = proxy_addr.clone();
        handles.push(tokio::spawn(async move {
            for _ in 0..per_task {
                let mut s = TcpStream::connect(&addr).await.unwrap();
                s.write_all(b"CONNECT evil.com:443 HTTP/1.1\r\n\r\n").await.unwrap();
                let mut buf = [0u8; 256];
                s.read(&mut buf).await.ok();
            }
        }));
    }

    for h in handles {
        h.await.unwrap();
    }
    let elapsed = start.elapsed();

    let total = concurrency * per_task;
    let avg_us = elapsed.as_micros() as f64 / total as f64;
    println!("\n=== Concurrent Reject Benchmark ===");
    println!("  {} total requests, {} concurrent", total, concurrency);
    println!("  completed in {:.1}ms", elapsed.as_millis());
    println!("  avg: {:.0}μs per request", avg_us);
    println!("  throughput: {:.0} req/sec", 1_000_000.0 / avg_us);
}
