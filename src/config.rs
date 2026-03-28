use serde::Deserialize;
use std::collections::HashSet;
use std::net::IpAddr;

#[derive(Debug, Deserialize)]
pub struct ConfigFile {
    #[serde(default = "default_listen")]
    pub listen: Option<String>,
    pub allow: Option<AllowConfig>,
    pub upstream: Option<UpstreamConfig>,
}

#[derive(Debug, Deserialize)]
pub struct AllowConfig {
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub ips: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpstreamConfig {
    /// Downstream proxy URL: "socks5://host:port" or "http://host:port"
    pub proxy: String,
    /// Domains that should be routed through the upstream proxy
    #[serde(default)]
    pub domains: Vec<String>,
    /// IPs that should be routed through the upstream proxy
    #[serde(default)]
    pub ips: Vec<String>,
}

fn default_listen() -> Option<String> {
    Some("127.0.0.1:8888".into())
}

pub struct Config {
    pub listen: String,
    pub policy: Policy,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UpstreamProxyType {
    Http,     // HTTP CONNECT proxy
    Socks5,   // SOCKS5 proxy
}

#[derive(Debug, Clone)]
pub struct UpstreamProxy {
    pub proxy_type: UpstreamProxyType,
    pub host: String,
    pub port: u16,
    pub domains: HashSet<String>,
    pub ips: HashSet<IpAddr>,
}

pub struct Policy {
    pub allowed_domains: HashSet<String>,
    pub allowed_ips: HashSet<IpAddr>,
    pub upstream: Option<UpstreamProxy>,
}

impl Policy {
    /// Check if a host (domain or IP) is allowed.
    pub fn is_allowed(&self, host: &str) -> bool {
        let normalized = host.to_lowercase();

        if self.allowed_domains.contains(&normalized) {
            return true;
        }

        for domain in &self.allowed_domains {
            if normalized.ends_with(&format!(".{}", domain)) {
                return true;
            }
        }

        if let Ok(ip) = host.parse::<IpAddr>() {
            if self.allowed_ips.contains(&ip) {
                return true;
            }
        }

        if normalized == "localhost" || normalized == "127.0.0.1" || normalized == "::1" {
            return true;
        }

        false
    }

    /// Check if a host should go through the upstream proxy.
    pub fn needs_upstream(&self, host: &str) -> bool {
        let upstream = match &self.upstream {
            Some(u) => u,
            None => return false,
        };

        let normalized = host.to_lowercase();

        if upstream.domains.contains(&normalized) {
            return true;
        }
        for domain in &upstream.domains {
            if normalized.ends_with(&format!(".{}", domain)) {
                return true;
            }
        }

        if let Ok(ip) = host.parse::<IpAddr>() {
            if upstream.ips.contains(&ip) {
                return true;
            }
        }

        false
    }
}

impl Config {
    pub fn load(path: &str) -> Result<Self, String> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {path}: {e}"))?;

        let file: ConfigFile = toml::from_str(&content)
            .map_err(|e| format!("invalid config: {e}"))?;

        let allow = file.allow.unwrap_or(AllowConfig {
            domains: vec![],
            ips: vec![],
        });

        let allowed_domains: HashSet<String> = allow
            .domains
            .iter()
            .map(|d| d.to_lowercase())
            .collect();

        let mut allowed_ips: HashSet<IpAddr> = HashSet::new();
        for ip_str in &allow.ips {
            match ip_str.parse::<IpAddr>() {
                Ok(ip) => { allowed_ips.insert(ip); }
                Err(e) => {
                    return Err(format!("invalid IP '{}': {}", ip_str, e));
                }
            }
        }

        let upstream = match file.upstream {
            Some(up) => {
                let (proxy_type, proxy_host, proxy_port) = parse_proxy_url(&up.proxy)?;
                let domains: HashSet<String> = up.domains.iter().map(|d| d.to_lowercase()).collect();
                let mut ips: HashSet<IpAddr> = HashSet::new();
                for ip_str in &up.ips {
                    match ip_str.parse::<IpAddr>() {
                        Ok(ip) => { ips.insert(ip); }
                        Err(e) => {
                            return Err(format!("invalid upstream IP '{}': {}", ip_str, e));
                        }
                    }
                }
                Some(UpstreamProxy {
                    proxy_type,
                    host: proxy_host,
                    port: proxy_port,
                    domains,
                    ips,
                })
            }
            None => None,
        };

        Ok(Config {
            listen: file.listen.unwrap_or_else(|| "127.0.0.1:8888".into()),
            policy: Policy {
                allowed_domains,
                allowed_ips,
                upstream,
            },
        })
    }
}

/// Parse "socks5://host:port" or "http://host:port"
fn parse_proxy_url(url: &str) -> Result<(UpstreamProxyType, String, u16), String> {
    if let Some(rest) = url.strip_prefix("socks5://") {
        let (host, port) = parse_host_port_str(rest, 1080)?;
        Ok((UpstreamProxyType::Socks5, host, port))
    } else if let Some(rest) = url.strip_prefix("http://") {
        let (host, port) = parse_host_port_str(rest, 8080)?;
        Ok((UpstreamProxyType::Http, host, port))
    } else {
        Err(format!("unsupported proxy scheme: {} (use socks5:// or http://)", url))
    }
}

fn parse_host_port_str(s: &str, default_port: u16) -> Result<(String, u16), String> {
    if let Some(pos) = s.rfind(':') {
        let host = &s[..pos];
        let port: u16 = s[pos + 1..]
            .parse()
            .map_err(|_| format!("invalid port in: {}", s))?;
        Ok((host.to_string(), port))
    } else {
        Ok((s.to_string(), default_port))
    }
}
