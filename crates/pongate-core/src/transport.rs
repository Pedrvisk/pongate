use std::collections::BTreeMap;

use async_trait::async_trait;

use crate::{Credential, Output, Result, Target};

/// Variáveis visíveis para um bloco no momento da execução.
pub type Vars = serde_json::Map<String, serde_json::Value>;

/// Bloco pronto para enviar ao equipamento: corpo já com as variáveis
/// interpoladas e os atributos da tag (`timeout`, `mode`, `op` ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockRequest {
    pub body: String,
    pub attrs: BTreeMap<String, String>,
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
