use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Resultado de um bloco executado. Vira variável no script pelo atributo
/// `as`, ex.: `<ssh as="ver">` deixa disponível `{{ ver.raw }}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// Texto exatamente como o equipamento devolveu.
    pub raw: String,
    /// Dados estruturados, quando o protocolo tem: XML do NETCONF e varbinds
    /// do SNMP chegam aqui convertidos para JSON.
    #[serde(default)]
    pub structured: Option<serde_json::Value>,
    pub status: OutputStatus,
    #[serde(with = "duration_millis")]
    pub duration: Duration,
}

impl Output {
    pub fn ok(raw: impl Into<String>, duration: Duration) -> Self {
        Self {
            raw: raw.into(),
            structured: None,
            status: OutputStatus::Ok,
            duration,
        }
    }

    /// Linhas do texto bruto, sem o `\r` que muitos equipamentos mandam.
    pub fn lines(&self) -> Vec<&str> {
        self.raw.lines().map(|l| l.trim_end_matches('\r')).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStatus {
    Ok,
    Failed,
    Skipped,
}

mod duration_millis {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        Ok(Duration::from_millis(u64::deserialize(d)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_strip_carriage_return() {
        let out = Output::ok("a\r\nb\r\n", Duration::ZERO);
        assert_eq!(out.lines(), vec!["a", "b"]);
    }
}
