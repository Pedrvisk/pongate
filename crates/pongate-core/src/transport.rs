use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;

use crate::{Credential, Error, Output, Result, Target};

/// Variáveis visíveis para um bloco no momento da execução.
pub type Vars = serde_json::Map<String, serde_json::Value>;

/// Bloco pronto para enviar ao equipamento: corpo já com as variáveis
/// interpoladas e os atributos da tag (`timeout`, `mode`, `op` ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockRequest {
    pub body: String,
    pub attrs: BTreeMap<String, String>,
}

impl BlockRequest {
    /// Atributo `timeout` do bloco (`500ms`, `30s`, `2m` ou segundos), ou
    /// `default` quando o bloco não define.
    pub fn timeout(&self, default: Duration) -> Result<Duration> {
        match self.attrs.get("timeout") {
            Some(v) => {
                parse_duration(v).ok_or_else(|| Error::Other(format!("timeout=\"{v}\" inválido")))
            }
            None => Ok(default),
        }
    }
}

/// Lê `500ms`, `30s`, `2m` ou só o número (segundos).
pub fn parse_duration(value: &str) -> Option<Duration> {
    let value = value.trim();
    let (number, unit) = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or((value, ""), |i| value.split_at(i));
    let number: f64 = number.parse().ok()?;
    let secs = match unit.trim() {
        "" | "s" => number,
        "ms" => number / 1000.0,
        "m" | "min" => number * 60.0,
        _ => return None,
    };
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs))
}

/// Interface que todo protocolo implementa.
///
/// O engine abre uma sessão por (equipamento, protocolo) com [`connect`],
/// reaproveita essa sessão em todos os blocos do script com [`execute`] e
/// fecha no final com [`close`].
///
/// [`connect`]: Transport::connect
/// [`execute`]: Transport::execute
/// [`close`]: Transport::close
#[async_trait]
pub trait Transport: Send {
    /// Nome do protocolo, igual ao nome da tag no script (`ssh`, `netconf` ...).
    fn name(&self) -> &str;

    /// Porta usada quando o equipamento não define outra (22 no SSH, 830
    /// no NETCONF ...).
    fn default_port(&self) -> u16;

    async fn connect(&mut self, target: &Target, credential: &Credential) -> Result<()>;

    async fn execute(&mut self, request: &BlockRequest, vars: &Vars) -> Result<Output>;

    async fn close(&mut self) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30"), Some(Duration::from_secs(30)));
        assert_eq!(parse_duration("30s"), Some(Duration::from_secs(30)));
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("2m"), Some(Duration::from_secs(120)));
        assert_eq!(parse_duration("1.5"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_duration("abc"), None);
        assert_eq!(parse_duration("5h"), None);
    }
}
