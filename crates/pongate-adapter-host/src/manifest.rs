//! `pongate-adapter.toml`: o que o adapter é, o que traz e o que pede.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::AdapterError;

/// Nome do arquivo de manifesto dentro da pasta do adapter.
pub const MANIFEST_FILE: &str = "pongate-adapter.toml";

/// Tags que pertencem ao pongate e nenhum adapter pode usar.
pub const RESERVED_TAGS: &[&str] = &[
    "ssh",
    "telnet",
    "netconf",
    "snmp",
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

/// Manifesto completo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub adapter: AdapterInfo,
    #[serde(default)]
    pub provides: Provides,
    #[serde(default)]
    pub permissions: Permissions,
    /// Configuração aceita, com tipo e se é obrigatória.
    #[serde(default)]
    pub config: BTreeMap<String, ConfigField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterInfo {
    /// Letras minúsculas, dígitos e `-`; começa com letra.
    pub name: String,
    /// SemVer do adapter.
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Versões do pongate aceitas, ex.: `">=0.15"`.
    #[serde(default = "any_version")]
    pub pongate: String,
    /// Arquivo do componente WebAssembly, relativo à pasta do adapter.
    #[serde(default = "default_wasm")]
    pub wasm: String,
}

fn any_version() -> String {
    "*".to_owned()
}

fn default_wasm() -> String {
    "adapter.wasm".to_owned()
}

/// O que o adapter acrescenta ao pongate.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provides {
    /// Tags de bloco (`<zabbix>`). Também valem qualificadas
    /// (`<adapter:zabbix>`).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Drivers de fabricante, em `drivers/<nome>.toml` dentro do adapter.
    #[serde(default)]
    pub drivers: Vec<String>,
}

/// O que o adapter pede além do isolamento padrão (sem rede, disco nem
/// segredos).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// Destinos HTTP(S) liberados: `host:porta`, com `*` no começo do host
    /// (`*.exemplo.com:443`) ou na porta (`10.0.0.5:*`).
    #[serde(default)]
    pub net: Vec<String>,
    /// Credenciais do cofre que o adapter pode ler pelo nome.
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Bancos de dados liberados para a função `sql` do host, no mesmo
    /// formato de `net` (`10.0.0.5:3306`, `*.db.local:3306`).
    #[serde(default)]
    pub db: Vec<String>,
}

impl Permissions {
    pub fn is_empty(&self) -> bool {
        self.net.is_empty() && self.secrets.is_empty() && self.db.is_empty()
    }

    /// Junta as duas listas sem repetir.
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

    /// Confere as regras (`host:porta`) e os nomes.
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

/// Um campo de configuração.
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

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// `host:porta` com `*` permitido no começo do host ou na porta inteira.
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

/// O destino `host:porta` cabe na regra?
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
    /// Lê e confere o manifesto.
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
        if info.wasm.contains("..") || info.wasm.starts_with(['/', '\\']) || info.wasm.is_empty() {
            return bad(format!(
                "wasm = `{}` tem que ficar dentro da pasta",
                info.wasm
            ));
        }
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

    /// O adapter roda nesta versão do pongate?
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
        assert_eq!(m.adapter.wasm, "adapter.wasm");
        assert!(m.supports("0.15.0"));
        assert!(!m.supports("0.14.9"));

        for (bad, expected) in [
            (ok.replace("zabbix\"\nversion", "Zabbix\"\nversion"), "nome"),
            (ok.replace("0.1.0", "um"), "SemVer"),
            (
                ok.replace("tags = [\"zabbix\"]", "tags = [\"ssh\"]"),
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
