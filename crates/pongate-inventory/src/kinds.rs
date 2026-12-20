//! Tipos de dispositivo: roteador, switch, OLT ...
//!
//! Três origens, todas tratadas igual no cadastro:
//! - **embutidos**: a lista de [`builtin_kinds`];
//! - **de adapters**: registrados em memória quando o adapter carrega
//!   ([`crate::Inventory::register_kind`]);
//! - **personalizados**: criados pelo usuário e gravados no banco.

use serde::{Deserialize, Serialize};

/// De onde veio um tipo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type", content = "name")]
pub enum KindSource {
    Builtin,
    /// Registrado por um adapter (nome do adapter).
    Adapter(String),
    /// Criado com `pongate kind add` ou pelo import.
    Custom,
}

impl std::fmt::Display for KindSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KindSource::Builtin => f.write_str("embutido"),
            KindSource::Adapter(name) => write!(f, "adapter {name}"),
            KindSource::Custom => f.write_str("personalizado"),
        }
    }
}

fn custom() -> KindSource {
    KindSource::Custom
}

fn is_custom(source: &KindSource) -> bool {
    *source == KindSource::Custom
}

/// Um tipo de dispositivo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceKind {
    /// Identificador usado em `--kind` e em `device.kind` no script.
    pub name: String,
    /// Nome para mostrar, ex.: `OLT (GPON/EPON)`.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Gravado só quando não é personalizado (o YAML fica limpo).
    #[serde(default = "custom", skip_serializing_if = "is_custom")]
    pub source: KindSource,
}

impl DeviceKind {
    /// Tipo personalizado.
    pub fn custom(name: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            description: None,
            source: KindSource::Custom,
        }
    }
}

/// Tipos que já vêm com o pongate.
pub fn builtin_kinds() -> Vec<DeviceKind> {
    const KINDS: &[(&str, &str, &str)] = &[
        ("router", "Roteador", "Roteador de borda, core ou acesso"),
        ("switch", "Switch", "Switch de acesso, distribuição ou core"),
        ("firewall", "Firewall", "Firewall e appliances de segurança"),
        (
            "olt",
            "OLT",
            "Terminal de linha óptica (GPON, EPON, XGS-PON)",
        ),
        ("onu", "ONU/ONT", "Equipamento óptico do cliente"),
        ("access_point", "Access point", "Ponto de acesso Wi-Fi"),
        (
            "wireless_controller",
            "Controladora Wi-Fi",
            "Controladora de access points",
        ),
        ("load_balancer", "Balanceador de carga", "Balanceador e ADC"),
        ("bras", "BRAS/BNG", "Concentrador de assinantes PPPoE/IPoE"),
        (
            "radio",
            "Rádio",
            "Enlace de rádio ponto a ponto ou multiponto",
        ),
        ("cpe", "CPE", "Roteador ou modem na casa do cliente"),
        ("server", "Servidor", "Servidor ou máquina virtual"),
        ("ups", "Nobreak", "Nobreak (UPS) e energia"),
        ("other", "Outro", "Qualquer outro equipamento"),
    ];
    KINDS
        .iter()
        .map(|(name, label, description)| DeviceKind {
            name: (*name).to_owned(),
            label: (*label).to_owned(),
            description: Some((*description).to_owned()),
            source: KindSource::Builtin,
        })
        .collect()
}

/// Nome de tipo: minúsculas, dígitos, `_`, `-` e `:` (para tipos de
/// adapter, ex.: `datacom:olt`).
pub(crate) fn valid_kind_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | ':'))
        && name.starts_with(|c: char| c.is_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_names_are_unique_and_valid() {
        let kinds = builtin_kinds();
        let mut names: Vec<&str> = kinds.iter().map(|k| k.name.as_str()).collect();
        assert!(names.iter().all(|n| valid_kind_name(n)));
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), kinds.len());
        assert!(names.contains(&"olt"));
    }

    #[test]
    fn kind_names() {
        for ok in ["olt", "olt_gpon", "datacom:olt", "l3-switch", "r2"] {
            assert!(valid_kind_name(ok), "{ok}");
        }
        for bad in ["", "OLT", "1olt", "olt gpon", "olt/x", "ção"] {
            assert!(!valid_kind_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn custom_source_is_omitted_in_yaml() {
        let kind = DeviceKind::custom("olt_xgs", "OLT XGS-PON");
        let value = serde_json::to_value(&kind).unwrap();
        assert!(value.get("source").is_none());
        let back: DeviceKind = serde_json::from_value(value).unwrap();
        assert_eq!(back, kind);
    }
}
