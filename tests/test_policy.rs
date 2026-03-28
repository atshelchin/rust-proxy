use rust_proxy::config::Config;

fn load_test_config() -> Config {
    Config::load("config.toml").expect("failed to load config.toml")
}

#[test]
fn test_allowed_domain() {
    let config = load_test_config();
    assert!(config.policy.is_allowed("gamma-api.polymarket.com"));
    assert!(config.policy.is_allowed("stream.binance.com"));
    assert!(config.policy.is_allowed("data-api.polymarket.com"));
    assert!(config.policy.is_allowed("ws-subscriptions-clob.polymarket.com"));
}

#[test]
fn test_blocked_domain() {
    let config = load_test_config();
    assert!(!config.policy.is_allowed("evil.com"));
    assert!(!config.policy.is_allowed("attacker.io"));
    assert!(!config.policy.is_allowed("polymarket.com")); // parent not in list
}

#[test]
fn test_case_insensitive() {
    let config = load_test_config();
    assert!(config.policy.is_allowed("Stream.Binance.COM"));
    assert!(config.policy.is_allowed("GAMMA-API.POLYMARKET.COM"));
}

#[test]
fn test_localhost_always_allowed() {
    let config = load_test_config();
    assert!(config.policy.is_allowed("localhost"));
    assert!(config.policy.is_allowed("127.0.0.1"));
    assert!(config.policy.is_allowed("::1"));
}

#[test]
fn test_subdomain_match() {
    let config = load_test_config();
    // subdomain of allowed domain
    assert!(config.policy.is_allowed("foo.stream.binance.com"));
}

#[test]
fn test_needs_upstream() {
    let config = load_test_config();
    // In config.toml, polymarket domains go through upstream
    assert!(config.policy.needs_upstream("gamma-api.polymarket.com"));
    assert!(config.policy.needs_upstream("ws-subscriptions-clob.polymarket.com"));
    assert!(config.policy.needs_upstream("data-api.polymarket.com"));
    // Binance is direct
    assert!(!config.policy.needs_upstream("stream.binance.com"));
    // Unknown domain
    assert!(!config.policy.needs_upstream("evil.com"));
}

#[test]
fn test_upstream_config_parsed() {
    let config = load_test_config();
    let upstream = config.policy.upstream.as_ref().expect("upstream should be configured");
    assert_eq!(upstream.host, "127.0.0.1");
    assert_eq!(upstream.port, 1080);
    assert_eq!(upstream.proxy_type, rust_proxy::config::UpstreamProxyType::Socks5);
}

#[test]
fn test_listen_address() {
    let config = load_test_config();
    assert_eq!(config.listen, "127.0.0.1:8888");
}
