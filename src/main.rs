//! rust-proxy: High-performance forward proxy with domain/IP whitelist.
//!
//! Supports HTTP CONNECT (for HTTPS/WSS) and plain HTTP forwarding.
//! Zero third-party network crates — only tokio TCP for minimal attack surface.
//!
//! Usage:
//!   1. Create config.toml with allowed domains/IPs
//!   2. Run: rust-proxy (listens on 127.0.0.1:8888)
//!   3. Configure bot: HTTP_PROXY=http://127.0.0.1:8888
//!   4. Lock bot with iptables: only allow 127.0.0.0/8

mod config;
mod proxy;
mod resolver;

use std::sync::Arc;
use tracing::{info, error};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("rust_proxy=info".parse().unwrap()),
        )
        .init();

    let config_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "config.toml".into());

    let config = config::Config::load(&config_path).unwrap_or_else(|e| {
        error!("failed to load config: {e}");
        std::process::exit(1);
    });

    info!(
        "loaded policy: {} allowed domains, {} allowed IPs",
        config.policy.allowed_domains.len(),
        config.policy.allowed_ips.len(),
    );
    if let Some(ref upstream) = config.policy.upstream {
        info!(
            "upstream proxy: {:?} {}:{} ({} domains, {} IPs)",
            upstream.proxy_type, upstream.host, upstream.port,
            upstream.domains.len(), upstream.ips.len(),
        );
    } else {
        info!("upstream proxy: none (all direct)");
    }

    let listen_addr = config.listen.clone();
    let policy = Arc::new(config.policy);

    let listener = tokio::net::TcpListener::bind(&listen_addr)
        .await
        .unwrap_or_else(|e| {
            error!("failed to bind {}: {e}", listen_addr);
            std::process::exit(1);
        });

    info!("proxy listening on {}", listen_addr);

    loop {
        match listener.accept().await {
            Ok((stream, addr)) => {
                let policy = policy.clone();
                tokio::spawn(async move {
                    if let Err(e) = proxy::handle_client(stream, &policy).await {
                        tracing::debug!("connection from {} error: {e}", addr);
                    }
                });
            }
            Err(e) => {
                error!("accept error: {e}");
            }
        }
    }
}
