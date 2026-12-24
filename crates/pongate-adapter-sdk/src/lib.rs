//! Wire types and stdio framing for Pongate native workers.

pub mod v1;

/// Stateful workers backed by a Pongate transport.
#[cfg(feature = "session")]
pub mod session;

/// Match an adapter network grant against a host and port.
pub fn network_allowed(rules: &[String], host: &str, port: u16) -> bool {
    let normalized_host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    rules.iter().any(|rule| {
        let Some((rule_host, rule_port)) = rule.rsplit_once(':') else {
            return false;
        };
        let rule_host = rule_host
            .trim_matches(['[', ']'])
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let host_ok = match rule_host.strip_prefix("*.") {
            Some(suffix) => normalized_host.ends_with(&format!(".{suffix}")),
            None => normalized_host == rule_host,
        };
        host_ok && (rule_port == "*" || rule_port.parse::<u16>().ok() == Some(port))
    })
}
