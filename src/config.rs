use serde::Deserialize;
use std::collections::HashSet;
use std::net::IpAddr;

#[derive(Debug, Deserialize)]
pub struct ConfigFile {
    #[serde(default = "default_listen")]
    pub listen: Option<String>,
    pub allow: Option<AllowConfig>,
}

#[derive(Debug, Deserialize)]
pub struct AllowConfig {
    #[serde(default)]
    pub domains: Vec<String>,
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

pub struct Policy {
    pub allowed_domains: HashSet<String>,
    pub allowed_ips: HashSet<IpAddr>,
}

impl Policy {
    /// Check if a host (domain or IP) is allowed.
    pub fn is_allowed(&self, host: &str) -> bool {
        let normalized = host.to_lowercase();

        // Check exact domain match
        if self.allowed_domains.contains(&normalized) {
            return true;
        }

        // Check subdomain match (e.g., "foo.example.com" matches "example.com")
        for domain in &self.allowed_domains {
            if normalized.ends_with(&format!(".{}", domain)) {
                return true;
            }
        }

        // Check IP match
        if let Ok(ip) = host.parse::<IpAddr>() {
            if self.allowed_ips.contains(&ip) {
                return true;
            }
        }

        // Always allow localhost
        if normalized == "localhost" || normalized == "127.0.0.1" || normalized == "::1" {
            return true;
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

        Ok(Config {
            listen: file.listen.unwrap_or_else(|| "127.0.0.1:8888".into()),
            policy: Policy {
                allowed_domains,
                allowed_ips,
            },
        })
    }
}
