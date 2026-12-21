use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Secret;

/// Equipamento cadastrado no inventário.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub host: String,
    /// Driver de fabricante, ex.: `cisco_ios`, `huawei_vrp`, `generic`.
    #[serde(default = "default_platform")]
    pub platform: String,
    /// Tipo de dispositivo, ex.: `router`, `switch`, `olt` (veja
    /// `pongate kind list`). Sempre presente no JSON (nulo quando não há),
    /// para `{{ device.kind }}` funcionar em qualquer script.
    #[serde(default)]
    pub kind: Option<String>,
    /// Porta por protocolo quando não é a padrão, ex.: `{ ssh = 2222 }`.
    #[serde(default)]
    pub ports: BTreeMap<String, u16>,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Variáveis livres do equipamento, acessíveis no script como `device.*`.
    #[serde(default)]
    pub vars: BTreeMap<String, serde_json::Value>,
}

fn default_platform() -> String {
    "generic".to_owned()
}

/// Endereço resolvido para uma conexão específica (host + porta do protocolo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub platform: String,
}

impl Device {
    /// Equipamento só com nome, host e plataforma.
    pub fn new(
        name: impl Into<String>,
        host: impl Into<String>,
        platform: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            platform: platform.into(),
            kind: None,
            ports: BTreeMap::new(),
            groups: Vec::new(),
            tags: Vec::new(),
            vars: BTreeMap::new(),
        }
    }

    /// Porta configurada para o protocolo, ou `default`.
    pub fn port(&self, protocol: &str, default: u16) -> u16 {
        self.ports.get(protocol).copied().unwrap_or(default)
    }
}

impl Target {
    pub fn from_device(device: &Device, port: u16) -> Self {
        Self {
            host: device.host.clone(),
            port,
            platform: device.platform.clone(),
        }
    }
}

/// Credencial usada para autenticar em um equipamento.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Credential {
    pub name: String,
    pub kind: CredentialKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CredentialKind {
    /// Usuário e senha (SSH, Telnet, NETCONF). `enable` é a senha de modo
    /// privilegiado, quando o equipamento pede.
    Password {
        username: String,
        password: Secret,
        #[serde(default)]
        enable: Option<Secret>,
    },
    /// Chave privada SSH em formato OpenSSH.
    Key {
        username: String,
        private_key: Secret,
        #[serde(default)]
        passphrase: Option<Secret>,
    },
    /// SNMP v1/v2c.
    SnmpCommunity { community: Secret },
    /// SNMP v3 (USM).
    SnmpV3 {
        username: String,
        #[serde(default)]
        auth: Option<SnmpV3Auth>,
        #[serde(default)]
        privacy: Option<SnmpV3Auth>,
    },
}

impl CredentialKind {
    /// Os segredos curtos (senhas, enable, community, passphrase), para
    /// quem precisa escondê-los de um texto (ex.: o histórico mascara a
    /// community que aparece num `show running-config`). A chave privada
    /// fica de fora: ela não aparece em saída de equipamento.
    pub fn secret_values(&self) -> Vec<&str> {
        let mut out = Vec::new();
        match self {
            CredentialKind::Password {
                password, enable, ..
            } => {
                out.push(password.expose());
                out.extend(enable.as_ref().map(Secret::expose));
            }
            CredentialKind::Key { passphrase, .. } => {
                out.extend(passphrase.as_ref().map(Secret::expose));
            }
            CredentialKind::SnmpCommunity { community } => out.push(community.expose()),
            CredentialKind::SnmpV3 { auth, privacy, .. } => {
                for a in [auth, privacy].into_iter().flatten() {
                    out.push(a.password.expose());
                }
            }
        }
        out.retain(|s| !s.is_empty());
        out
    }
}

/// Algoritmo e senha de autenticação ou privacidade do SNMP v3.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnmpV3Auth {
    /// Ex.: `sha256`, `aes128`.
    pub protocol: String,
    pub password: Secret,
}
