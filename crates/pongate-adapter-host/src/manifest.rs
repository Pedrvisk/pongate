//! `pongate-adapter.toml`: adapter metadata, capabilities, and permissions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::AdapterError;

/// Manifest filename in the adapter package.
pub const MANIFEST_FILE: &str = "pongate-adapter.toml";

/// Built-in tags that adapters cannot claim.
pub const RESERVED_TAGS: &[&str] = &[
    "vars",
    "set",
    "if",
    "else",
    "for",
    "wait",
    "log",
    "rhai",
    "transaction",
    "rollback",
    "verify",
];

/// Complete adapter manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub adapter: AdapterInfo,
    #[serde(default)]
    pub provides: Provides,
    #[serde(default)]
    pub permissions: Permissions,
    /// Accepted settings, with types and required flags.
    #[serde(default)]
    pub config: BTreeMap<String, ConfigField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterInfo {
    /// Lowercase letters, digits, `-` and `_`, starting with a letter.
    pub name: String,
    /// Adapter SemVer.
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Required pongate version range, e.g. `">=0.15"`.
    #[serde(default = "any_version")]
    pub pongate: String,
    /// Native executable filename, relative to the adapter directory.
    pub native: String,
}

fn any_version() -> String {
    "*".to_owned()
}

pub(crate) fn validate_native_filename(name: &str) -> Result<(), AdapterError> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
        );
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with('.')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        || reserved
        || name.eq_ignore_ascii_case(MANIFEST_FILE)
        || name.eq_ignore_ascii_case("state.toml")
        || name.eq_ignore_ascii_case("drivers")
    {
        return Err(AdapterError::Manifest(format!(
            "native = {name:?} must be a portable executable filename, not a path or reserved name"
        )));
    }
    Ok(())
}

/// Capabilities the adapter provides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provides {
    /// Accept structured SSH keys and CLI enable passwords over native IPC.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub device_credentials: bool,
    /// Block tags (`<zabbix>`), also available qualified (`<adapter:zabbix>`).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Vendor drivers in `drivers/<name>.toml` inside the adapter package.
    #[serde(default)]
    pub drivers: Vec<String>,
}

/// Permissions requested from the operator. Native adapters are not sandboxed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// Requested HTTP(S) destinations: `host:port`, with a wildcard host prefix
    /// (`*.example.com:443`) or port (`10.0.0.5:*`).
    #[serde(default)]
    pub net: Vec<String>,
    /// Named vault credentials the adapter can read.
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Database destinations passed to the adapter, in the same format as
    /// `net` (`10.0.0.5:3306`, `*.db.local:3306`).
    #[serde(default)]
    pub db: Vec<String>,
}

impl Permissions {
    pub fn is_empty(&self) -> bool {
        self.net.is_empty() && self.secrets.is_empty() && self.db.is_empty()
    }

    /// Combines permissions without duplicates.
    pub fn union(&self, other: &Permissions) -> Permissions {
        let join = |a: &[String], b: &[String]| {
            let mut out = a.to_vec();
            for item in b {
                if !out.contains(item) {
                    out.push(item.clone());
                }
            }
            out
        };
        Permissions {
            net: join(&self.net, &other.net),
            secrets: join(&self.secrets, &other.secrets),
            db: join(&self.db, &other.db),
        }
    }

    /// Validates `host:port` rules and credential names.
    pub fn validate(&self) -> Result<(), AdapterError> {
        for (kind, rules) in [("rede", &self.net), ("banco", &self.db)] {
            for rule in rules {
                if !valid_net_rule(rule) {
                    return Err(AdapterError::Manifest(format!(
                        "permissão de {kind} `{rule}` inválida (use host:porta, *.dominio:porta ou host:*)"
                    )));
                }
            }
        }
        for name in &self.secrets {
            if name.trim().is_empty() {
                return Err(AdapterError::Manifest("nome de segredo vazio".into()));
            }
        }
        Ok(())
    }
}

/// An adapter setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigField {
    #[serde(rename = "type", default)]
    pub kind: ConfigType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigType {
    #[default]
    String,
    Integer,
    Boolean,
}

impl ConfigType {
    pub fn check(self, value: &str) -> bool {
        match self {
            ConfigType::String => true,
            ConfigType::Integer => value.trim().parse::<i64>().is_ok(),
            ConfigType::Boolean => matches!(value.trim(), "true" | "false"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ConfigType::String => "string",
            ConfigType::Integer => "integer",
            ConfigType::Boolean => "boolean",
        }
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// `host:port` with `*` allowed as a host prefix or an entire port.
pub fn valid_net_rule(rule: &str) -> bool {
    let Some((host, port)) = rule.rsplit_once(':') else {
        return false;
    };
    let host_ok = {
        let rest = host.strip_prefix("*.").unwrap_or(host);
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    };
    let port_ok = port == "*" || port.parse::<u16>().is_ok_and(|p| p > 0);
    host_ok && port_ok
}

/// Checks whether the `host:port` destination matches the rule.
pub fn net_allows(rule: &str, host: &str, port: u16) -> bool {
    let Some((rule_host, rule_port)) = rule.rsplit_once(':') else {
        return false;
    };
    let port_ok = rule_port == "*" || rule_port.parse::<u16>().ok() == Some(port);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let rule_host = rule_host.to_ascii_lowercase();
    let host_ok = match rule_host.strip_prefix("*.") {
        Some(suffix) => host.ends_with(&format!(".{suffix}")),
        None => host == rule_host,
    };
    port_ok && host_ok
}

impl Manifest {
    /// Parses and validates the manifest.
    pub fn parse(text: &str) -> Result<Self, AdapterError> {
        let manifest: Manifest =
            toml::from_str(text).map_err(|e| AdapterError::Manifest(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<(), AdapterError> {
        let bad = |message: String| Err(AdapterError::Manifest(message));
        let info = &self.adapter;
        if !valid_name(&info.name) {
            return bad(format!(
                "nome `{}` inválido (minúsculas, dígitos, - e _; começa com letra)",
                info.name
            ));
        }
        if semver::Version::parse(&info.version).is_err() {
            return bad(format!(
                "version `{}` não é SemVer (ex.: 0.1.0)",
                info.version
            ));
        }
        if semver::VersionReq::parse(&info.pongate).is_err() {
            return bad(format!(
                "pongate = `{}` inválido (ex.: \">=0.15\")",
                info.pongate
            ));
        }
        validate_native_filename(&info.native)?;
        if self.provides.tags.is_empty() && self.provides.drivers.is_empty() {
            return bad("o adapter não traz nada (provides.tags e provides.drivers vazios)".into());
        }
        for tag in &self.provides.tags {
            if !valid_name(tag) {
                return bad(format!("tag `{tag}` inválida"));
            }
            if RESERVED_TAGS.contains(&tag.as_str()) {
                return bad(format!("a tag `{tag}` é do pongate"));
            }
        }
        for driver in &self.provides.drivers {
            if !valid_name(driver) {
                return bad(format!("driver `{driver}` inválido"));
            }
        }
        self.permissions.validate()?;
        for (key, field) in &self.config {
            if let Some(default) = &field.default
                && !field.kind.check(default)
            {
                return bad(format!(
                    "config.{key}: padrão `{default}` não é {}",
                    field.kind.as_str()
                ));
            }
        }
        Ok(())
    }

    /// Checks whether the adapter supports this pongate version.
    pub fn supports(&self, pongate_version: &str) -> bool {
        match (
            semver::VersionReq::parse(&self.adapter.pongate),
            semver::Version::parse(pongate_version),
        ) {
            (Ok(req), Ok(version)) => req.matches(&version),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_manifest_requires_portable_leaf() {
        let parse = |fields: &str| {
            Manifest::parse(&format!(
                "[adapter]\nname = 'native'\nversion = '1.0.0'\n{fields}\n[provides]\ntags = ['native']"
            ))
        };
        assert!(parse("").unwrap_err().to_string().contains("native"));
        let native = parse("native = 'pongate-sql.EXE'").unwrap();
        assert_eq!(native.adapter.native, "pongate-sql.EXE");
        let err = parse("native = 'pongate-sql.exe'\nwasm = 'adapter.wasm'").unwrap_err();
        assert!(err.to_string().contains("unknown field"));
        for invalid in [
            "",
            ".",
            "..",
            "../run.exe",
            "a/run.exe",
            r"a\run.exe",
            r"\run.exe",
            r"\\host\share\run.exe",
            r"C:\run.exe",
            "C:run.exe",
            "run.exe:stream",
            "run.exe ",
            "run.exe.",
            "CON.exe",
            "lPt1.exe",
            "COM¹.exe",
            "STATE.TOML",
            "pongate-adapter.toml",
            "DRIVERS",
            "RUN~1.EXE",
        ] {
            assert!(
                parse(&format!("native = '{invalid}'")).is_err(),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn net_rules() {
        assert!(valid_net_rule("api.telegram.org:443"));
        assert!(valid_net_rule("*.exemplo.com:443"));
        assert!(valid_net_rule("10.0.0.5:*"));
        assert!(!valid_net_rule("api.telegram.org"));
        assert!(!valid_net_rule("a*b.com:443"));
        assert!(!valid_net_rule("host:0"));
        assert!(!valid_net_rule("host:http"));

        assert!(net_allows("api.telegram.org:443", "API.telegram.org", 443));
        assert!(!net_allows("api.telegram.org:443", "api.telegram.org", 80));
        assert!(net_allows("*.exemplo.com:443", "zbx.exemplo.com", 443));
        assert!(!net_allows("*.exemplo.com:443", "exemplo.com", 443));
        assert!(!net_allows("*.exemplo.com:443", "malexemplo.com", 443));
        assert!(net_allows("127.0.0.1:*", "127.0.0.1", 8080));
    }

    #[test]
    fn manifest_rules() {
        let ok = r#"
[adapter]
name = "zabbix"
version = "0.1.0"
pongate = ">=0.15"
native = "zabbix.exe"

[provides]
tags = ["zabbix"]

[permissions]
net = ["zabbix.local:443"]
secrets = ["zabbix_token"]

[config]
url = { type = "string", required = true }
retries = { type = "integer", default = "3" }
"#;
        let m = Manifest::parse(ok).unwrap();
        assert_eq!(m.adapter.native, "zabbix.exe");
        assert!(m.supports("0.15.0"));
        assert!(!m.supports("0.14.9"));
        for tag in ["ssh", "telnet", "netconf", "snmp"] {
            Manifest::parse(&ok.replace("[\"zabbix\"]", &format!("[\"{tag}\"]"))).unwrap();
        }

        for (bad, expected) in [
            (ok.replace("zabbix\"\nversion", "Zabbix\"\nversion"), "nome"),
            (ok.replace("0.1.0", "um"), "SemVer"),
            (
                ok.replace("tags = [\"zabbix\"]", "tags = [\"if\"]"),
                "é do pongate",
            ),
            (
                ok.replace("zabbix.local:443", "zabbix.local"),
                "permissão de rede",
            ),
            (
                ok.replace("default = \"3\"", "default = \"três\""),
                "não é integer",
            ),
            (
                ok.replace("tags = [\"zabbix\"]", "tags = []"),
                "não traz nada",
            ),
            (format!("{ok}\n[extra]\na = 1\n"), "unknown field"),
        ] {
            let err = Manifest::parse(&bad).unwrap_err().to_string();
            assert!(err.contains(expected), "{expected}: {err}");
        }
    }
}
