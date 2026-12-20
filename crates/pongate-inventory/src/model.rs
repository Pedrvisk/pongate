use std::collections::BTreeMap;

use pongate_core::{Credential, Device};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{DeviceKind, InventoryError, Result};

/// Equipamento como fica guardado no inventário: o [`Device`] mais a
/// credencial associada diretamente a ele (por nome).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceEntry {
    #[serde(flatten)]
    pub device: Device,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Credencial própria de um protocolo, ex.: `{ snmp = "comunidade-ro" }`.
    /// Vence a credencial geral para aquele protocolo.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub protocol_credentials: BTreeMap<String, String>,
}

impl DeviceEntry {
    pub fn new(device: Device) -> Self {
        Self {
            device,
            credential: None,
            protocol_credentials: BTreeMap::new(),
        }
    }

    /// `true` quando usa a credencial, como geral ou de um protocolo.
    pub fn uses_credential(&self, name: &str) -> bool {
        self.credential.as_deref() == Some(name)
            || self.protocol_credentials.values().any(|c| c == name)
    }
}

/// Grupo de equipamentos. Passa credencial e variáveis para os membros.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Tipo de dispositivo herdado pelos membros que não têm um próprio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Credencial própria de um protocolo, passada para os membros.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub protocol_credentials: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, Value>,
}

impl Group {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// `true` quando usa a credencial, como geral ou de um protocolo.
    pub fn uses_credential(&self, name: &str) -> bool {
        self.credential.as_deref() == Some(name)
            || self.protocol_credentials.values().any(|c| c == name)
    }
}

/// O que dá para saber de uma credencial sem a chave mestra.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CredentialInfo {
    pub name: String,
    /// `password`, `key`, `snmp_community` ou `snmp_v3`.
    pub kind: String,
    /// Quantos equipamentos e grupos usam esta credencial diretamente.
    pub used_by: u32,
}

/// Equipamento pronto para rodar: variáveis já herdadas dos grupos e a
/// credencial efetiva já decifrada.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub device: Device,
    pub credential: Credential,
    /// De onde veio a credencial: `device` ou `group:<nome>`.
    pub credential_source: String,
    /// Credenciais próprias de protocolos (ex.: `snmp`), já decifradas.
    pub protocol_credentials: BTreeMap<String, Credential>,
}

/// Formato de import/export (YAML). Credenciais aparecem só pelo nome: os
/// segredos nunca saem do cofre.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct InventoryFile {
    /// Tipos de dispositivo personalizados (os embutidos e os de adapters
    /// não entram).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<DeviceKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceEntry>,
}

impl InventoryFile {
    pub fn from_yaml(source: &str) -> Result<Self> {
        serde_saphyr::from_str(source).map_err(|e| InventoryError::Yaml(e.to_string()))
    }

    /// YAML enxuto: campos vazios dos equipamentos (`ports: {}`,
    /// `groups: []`...) ficam de fora.
    pub fn to_yaml(&self) -> Result<String> {
        let mut value = serde_json::to_value(self)
            .map_err(|e| InventoryError::Corrupt(format!("export: {e}")))?;
        if let Some(devices) = value.get_mut("devices").and_then(Value::as_array_mut) {
            for device in devices.iter_mut().filter_map(Value::as_object_mut) {
                device.retain(|_, v| match v {
                    Value::Array(a) => !a.is_empty(),
                    Value::Object(o) => !o.is_empty(),
                    Value::Null => false,
                    _ => true,
                });
            }
        }
        serde_saphyr::to_string(&value).map_err(|e| InventoryError::Yaml(e.to_string()))
    }
}

/// Quantos registros um import criou ou atualizou.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct ImportSummary {
    pub kinds_created: usize,
    pub kinds_updated: usize,
    pub groups_created: usize,
    pub groups_updated: usize,
    pub devices_created: usize,
    pub devices_updated: usize,
}

/// Nomes de equipamento, grupo e credencial: sem espaço, para caberem na
/// linha de comando e nos scripts sem aspas.
pub(crate) fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
    if ok {
        Ok(())
    } else {
        Err(InventoryError::InvalidName(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["sw01", "core-sp.1", "olt:a", "ção"] {
            assert!(check_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "sw 01", "a/b", "x\n"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }
}
