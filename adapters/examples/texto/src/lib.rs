//! Adapter de exemplo do pongate.
//!
//! `<texto op="...">corpo</texto>`:
//! - `upper`: corpo em maiúsculas;
//! - `count`: linhas e palavras em `structured`;
//! - `prefix`: põe a config `prefixo` antes de cada linha;
//! - `device`: nome do equipamento (das variáveis);
//! - `secret`: tamanho do segredo `texto_token` (nunca o valor);
//! - `http`: GET na URL do atributo `url` (só destinos liberados);
//! - `fail`: erro de equipamento com o corpo como mensagem;
//! - `loop`, `panic`, `memory`: para testar os limites do pongate.
//!
//! `<eco>corpo</eco>` devolve o corpo como está.

wit_bindgen::generate!({
    path: "../../../crates/pongate-adapter-host/wit/adapter.wit",
    world: "adapter",
});

use pongate::adapter::host::{self, HttpRequest, Level};

struct Texto;

fn attr<'a>(request: &'a BlockRequest, name: &str) -> Option<&'a str> {
    request
        .attrs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn text(raw: String) -> BlockOutput {
    BlockOutput {
        raw,
        structured: None,
    }
}

impl Guest for Texto {
    fn execute(request: BlockRequest) -> Result<BlockOutput, BlockError> {
        if request.tag == "eco" {
            return Ok(text(request.body));
        }
        let op = attr(&request, "op").unwrap_or("upper");
        host::log(Level::Debug, &format!("texto op={op}"));
        match op {
            "upper" => Ok(text(request.body.to_uppercase())),
            "count" => {
                let lines = request.body.lines().count();
                let words = request.body.split_whitespace().count();
                Ok(BlockOutput {
                    raw: format!("{lines} linha(s), {words} palavra(s)"),
                    structured: Some(format!("{{\"lines\":{lines},\"words\":{words}}}")),
                })
            }
            "prefix" => {
                let prefix = host::config("prefixo").unwrap_or_default();
                let out: Vec<String> = request
                    .body
                    .lines()
                    .map(|l| format!("{prefix}{l}"))
                    .collect();
                Ok(text(out.join("\n")))
            }
            "device" => {
                let marker = "\"name\":\"";
                let name = request
                    .vars
                    .find(marker)
                    .map(|i| &request.vars[i + marker.len()..])
                    .and_then(|rest| rest.split('"').next())
                    .unwrap_or("?");
                Ok(text(name.to_owned()))
            }
            "secret" => match host::secret("texto_token") {
                Some(value) => Ok(text(format!("segredo com {} caracteres", value.len()))),
                None => Err(BlockError::Other("segredo texto_token indisponível".into())),
            },
            "http" => {
                let url = attr(&request, "url")
                    .ok_or_else(|| BlockError::Other("falta o atributo url".into()))?;
                let response = host::http(&HttpRequest {
                    method: "GET".into(),
                    url: url.into(),
                    headers: vec![("accept".into(), "text/plain".into())],
                    body: String::new(),
                    timeout_ms: 5000,
                })
                .map_err(BlockError::Other)?;
                Ok(BlockOutput {
                    raw: response.body,
                    structured: Some(format!("{{\"status\":{}}}", response.status)),
                })
            }
            "fail" => Err(BlockError::Device(request.body)),
            "loop" => {
                let mut n: u64 = 0;
                loop {
                    n = n.wrapping_add(1);
                    if n == u64::MAX {
                        return Ok(text(String::new()));
                    }
                    core::hint::black_box(&mut n);
                }
            }
            "panic" => panic!("pânico de propósito"),
            "memory" => {
                let mut chunks: Vec<Vec<u8>> = Vec::new();
                loop {
                    chunks.push(vec![1u8; 16 * 1024 * 1024]);
                    core::hint::black_box(&chunks);
                }
            }
            other => Err(BlockError::Other(format!("op `{other}` desconhecida"))),
        }
    }
}

export!(Texto);
