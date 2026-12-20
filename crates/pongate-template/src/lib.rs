//! Templates dos scripts do pongate.
//!
//! Usa a sintaxe Jinja (`{{ vlan }}`, `{{ device.name | upper }}`,
//! `{{ ver.lines[0] }}`) com variável indefinida tratada como erro, para um
//! erro de digitação não virar um comando vazio no equipamento.
//!
//! ```
//! let mut vars = serde_json::Map::new();
//! vars.insert("vlan".into(), 120.into());
//! let t = pongate_template::Templates::new();
//! assert_eq!(t.render("vlan {{ vlan }}", &vars).unwrap(), "vlan 120");
//! ```

use std::collections::BTreeMap;
use std::sync::Arc;

use minijinja::value::{Enumerator, Object, ObjectRepr, ValueKind};
use minijinja::{Environment, UndefinedBehavior, Value};

/// Erro ao interpretar ou renderizar um template.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct TemplateError(String);

impl From<minijinja::Error> for TemplateError {
    fn from(err: minijinja::Error) -> Self {
        let mut msg = err.kind().to_string();
        if let Some(detail) = err.detail() {
            msg.push_str(": ");
            msg.push_str(detail);
        }
        Self(msg)
    }
}

/// Limite de "combustível" por template: cada instrução gasta um pouco.
/// Laços aninhados enormes param com erro em vez de travar a execução.
pub const FUEL: u64 = 50_000_000;

/// Tamanho máximo do texto gerado por um template (16 MiB). Nenhum comando
/// ou RPC legítimo chega perto disso.
pub const MAX_OUTPUT: usize = 16 * 1024 * 1024;

/// Variáveis já convertidas para o formato do template.
///
/// Converter um `serde_json::Value` tem custo proporcional ao tamanho dele.
/// Com saídas de vários MB e milhares de blocos, converter todas as
/// variáveis a cada bloco fica caro; o `Context` converte cada variável uma
/// vez, quando ela muda, e renderizar só copia ponteiros.
#[derive(Debug, Clone, Default)]
pub struct Context {
    values: Arc<BTreeMap<String, Value>>,
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_vars(vars: &serde_json::Map<String, serde_json::Value>) -> Self {
        let values = vars
            .iter()
            .map(|(k, v)| (k.clone(), Value::from(minijinja::value::Serde(v))))
            .collect();
        Self {
            values: Arc::new(values),
        }
    }

    /// Define (ou troca) uma variável.
    pub fn set(&mut self, name: &str, value: &serde_json::Value) {
        Arc::make_mut(&mut self.values)
            .insert(name.to_owned(), Value::from(minijinja::value::Serde(value)));
    }

    pub fn remove(&mut self, name: &str) {
        Arc::make_mut(&mut self.values).remove(name);
    }
}

/// O contexto visto pelo minijinja: um mapa só de leitura.
#[derive(Debug)]
struct Scope(Arc<BTreeMap<String, Value>>);

impl Object for Scope {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Map
    }

    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        self.0.get(key.as_str()?).cloned()
    }

    fn enumerate(self: &Arc<Self>) -> Enumerator {
        Enumerator::Values(self.0.keys().map(|k| Value::from(k.as_str())).collect())
    }

    fn enumerator_len(self: &Arc<Self>) -> Option<usize> {
        Some(self.0.len())
    }
}

/// Ambiente de templates (filtros, regras de variável indefinida).
pub struct Templates {
    env: Environment<'static>,
}

impl Default for Templates {
    fn default() -> Self {
        Self::new()
    }
}

impl Templates {
    pub fn new() -> Self {
        let mut env = Environment::new();
        env.set_undefined_behavior(UndefinedBehavior::Strict);
        // Comandos de CLI não são HTML: nada de escapar `<` e `&`.
        env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
        env.set_fuel(Some(FUEL));
        // Valores como o resto do mundo de redes escreve: `true`/`false`
        // (não `True`/`False`, que quebra XML do NETCONF) e nulo vazio.
        env.set_formatter(|out, state, value| match value.kind() {
            ValueKind::Bool => {
                out.write_str(if value.is_true() { "true" } else { "false" })?;
                Ok(())
            }
            ValueKind::None => Ok(()),
            _ => minijinja::escape_formatter(out, state, value),
        });
        // Mesmo resultado com ou sem `{{ }}` no texto: a quebra de linha do
        // fim fica.
        if let Ok(syntax) = minijinja::syntax::SyntaxConfig::builder()
            .keep_trailing_newline(true)
            .build()
        {
            env.set_syntax(syntax);
        }
        Self { env }
    }

    /// Renderiza `source` com as variáveis dadas. Texto sem `{{`/`{%` volta
    /// como está.
    pub fn render(
        &self,
        source: &str,
        vars: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<String, TemplateError> {
        if !has_template(source) {
            return Ok(source.to_owned());
        }
        self.render_context(source, &Context::from_vars(vars))
    }

    /// Como [`render`](Self::render), com variáveis já convertidas.
    pub fn render_context(&self, source: &str, ctx: &Context) -> Result<String, TemplateError> {
        if !has_template(source) {
            return Ok(source.to_owned());
        }
        let scope = Value::from_object(Scope(Arc::clone(&ctx.values)));
        let out = self.env.render_str(source, scope)?;
        if out.len() > MAX_OUTPUT {
            return Err(TemplateError(format!(
                "o template gerou {} bytes; o limite é {MAX_OUTPUT}",
                out.len()
            )));
        }
        Ok(out)
    }
}

fn has_template(source: &str) -> bool {
    source.contains("{{") || source.contains("{%") || source.contains("{#")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn vars(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        match value {
            serde_json::Value::Object(map) => map,
            _ => unreachable!(),
        }
    }

    #[test]
    fn renders_nested_values_and_filters() {
        let t = Templates::new();
        let v = vars(json!({
            "device": { "name": "sw01" },
            "ver": { "lines": ["a", "b"] },
        }));
        assert_eq!(
            t.render(
                "name CUSTOMER_{{ device.name | upper }} {{ ver.lines[1] }}",
                &v
            )
            .unwrap(),
            "name CUSTOMER_SW01 b"
        );
    }

    #[test]
    fn plain_text_is_untouched() {
        let t = Templates::new();
        let text = "show run | include <x> & y\n";
        assert_eq!(t.render(text, &vars(json!({}))).unwrap(), text);
    }

    #[test]
    fn no_html_escaping() {
        let t = Templates::new();
        let v = vars(json!({ "x": "<a & b>" }));
        assert_eq!(t.render("{{ x }}", &v).unwrap(), "<a & b>");
    }

    #[test]
    fn undefined_variable_is_an_error() {
        let t = Templates::new();
        let err = t.render("vlan {{ vlna }}", &vars(json!({}))).unwrap_err();
        assert!(err.to_string().contains("undefined"), "{err}");
    }
}
