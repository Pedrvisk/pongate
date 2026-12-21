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
use std::fmt::Write as _;
use std::sync::Arc;

use minijinja::value::{Enumerator, Object, ObjectRepr, ValueKind};
use minijinja::{AutoEscape, Environment, ErrorKind, UndefinedBehavior, Value};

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

/// Como os valores de `{{ }}` entram no texto gerado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Escape {
    /// Como estão (mensagens, atributos, `<var>`).
    #[default]
    None,
    /// Corpo de bloco de comandos (uma linha por comando): um valor com
    /// quebra de linha ou caractere de controle é recusado, para uma
    /// variável não virar um comando a mais no equipamento. `| safe`
    /// libera quando é de propósito.
    Cli,
    /// Corpo XML (NETCONF): `& < > " '` viram entidades. `| safe` insere
    /// XML pronto.
    Xml,
}

impl Escape {
    /// Nome do template; o modo de escape sai dele.
    fn template_name(self) -> &'static str {
        match self {
            Escape::None => "<string>",
            Escape::Cli => "<cli>",
            Escape::Xml => "<xml>",
        }
    }
}

const CLI_MODE: &str = "cli";
const XML_MODE: &str = "xml";

/// Recusa valor que mudaria as linhas do bloco de comandos.
fn check_cli_value(text: &str) -> Result<(), minijinja::Error> {
    if text.chars().any(|c| c.is_control() && c != '\t') {
        return Err(minijinja::Error::new(
            ErrorKind::InvalidOperation,
            "um valor tem quebra de linha ou caractere de controle e viraria \
             outro comando no equipamento; se for de propósito, use `| safe`",
        ));
    }
    Ok(())
}

fn write_xml(out: &mut minijinja::Output<'_>, text: &str) -> std::fmt::Result {
    for c in text.chars() {
        match c {
            '&' => out.write_str("&amp;")?,
            '<' => out.write_str("&lt;")?,
            '>' => out.write_str("&gt;")?,
            '"' => out.write_str("&quot;")?,
            '\'' => out.write_str("&apos;")?,
            c => out.write_char(c)?,
        }
    }
    Ok(())
}

/// Valores que passaram pelo filtro `| secret`.
pub type Secrets = Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>;

/// Ambiente de templates (filtros, regras de variável indefinida).
pub struct Templates {
    env: Environment<'static>,
    secrets: Secrets,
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
        // Comandos de CLI não são HTML: nada de escapar `<` e `&`. O modo
        // vem do nome do template (veja [`Escape`]).
        env.set_auto_escape_callback(|name| match name {
            "<cli>" => AutoEscape::Custom(CLI_MODE.into()),
            "<xml>" => AutoEscape::Custom(XML_MODE.into()),
            _ => AutoEscape::None,
        });
        env.set_fuel(Some(FUEL));
        // `{{ community | secret }}`: o valor entra no comando como está,
        // mas é guardado para ser mascarado no histórico.
        let secrets = Secrets::default();
        let seen = Arc::clone(&secrets);
        env.add_filter("secret", move |value: Value| -> Value {
            let text = value.to_string();
            if !text.is_empty() {
                seen.lock().unwrap_or_else(|e| e.into_inner()).insert(text);
            }
            value
        });
        // Valores como o resto do mundo de redes escreve: `true`/`false`
        // (não `True`/`False`, que quebra XML do NETCONF) e nulo vazio.
        env.set_formatter(|out, state, value| match value.kind() {
            ValueKind::Bool => {
                out.write_str(if value.is_true() { "true" } else { "false" })?;
                Ok(())
            }
            ValueKind::None => Ok(()),
            _ => match state.auto_escape() {
                AutoEscape::Custom(mode) => {
                    let text = value.to_string();
                    if value.is_safe() {
                        out.write_str(&text)?;
                    } else if mode == CLI_MODE {
                        check_cli_value(&text)?;
                        out.write_str(&text)?;
                    } else {
                        write_xml(out, &text)?;
                    }
                    Ok(())
                }
                _ => minijinja::escape_formatter(out, state, value),
            },
        });
        // Mesmo resultado com ou sem `{{ }}` no texto: a quebra de linha do
        // fim fica.
        if let Ok(syntax) = minijinja::syntax::SyntaxConfig::builder()
            .keep_trailing_newline(true)
            .build()
        {
            env.set_syntax(syntax);
        }
        Self { env, secrets }
    }

    /// Guarda um valor para mascarar (ex.: `<vars>` com nome de senha).
    pub fn remember_secret(&self, value: &str) {
        if !value.is_empty() {
            self.secrets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(value.to_owned());
        }
    }

    /// Valores marcados com `| secret` até agora, para mascarar no
    /// histórico.
    pub fn secrets(&self) -> Vec<String> {
        self.secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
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
        self.render_escaped(source, ctx, Escape::None)
    }

    /// Como [`render_context`](Self::render_context), com o modo de escape
    /// do lugar onde o texto vai (veja [`Escape`]).
    pub fn render_escaped(
        &self,
        source: &str,
        ctx: &Context,
        escape: Escape,
    ) -> Result<String, TemplateError> {
        if !has_template(source) {
            return Ok(source.to_owned());
        }
        let scope = Value::from_object(Scope(Arc::clone(&ctx.values)));
        let out = self
            .env
            .render_named_str(escape.template_name(), source, scope)?;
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
    fn secret_filter_keeps_value_and_remembers_it() {
        let t = Templates::new();
        let c = Context::from_vars(&vars(json!({ "c": "s3cr3t", "n": 7 })));
        assert_eq!(
            t.render_escaped("snmp-server community {{ c | secret }} RO", &c, Escape::Cli)
                .unwrap(),
            "snmp-server community s3cr3t RO"
        );
        assert_eq!(t.render_context("{{ n | secret }}", &c).unwrap(), "7");
        assert_eq!(t.secrets(), vec!["7".to_owned(), "s3cr3t".to_owned()]);
        // Continua sem deixar passar quebra de linha.
        let c = Context::from_vars(&vars(json!({ "c": "a\nreload" })));
        assert!(
            t.render_escaped("x {{ c | secret }}", &c, Escape::Cli)
                .is_err()
        );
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

    fn ctx(value: serde_json::Value) -> Context {
        Context::from_vars(&vars(value))
    }

    #[test]
    fn cli_refuses_values_that_add_commands() {
        let t = Templates::new();
        for bad in ["10\nreload", "10\r\nreload", "10\u{3}", "x\n"] {
            let err = t
                .render_escaped("vlan {{ v }}", &ctx(json!({ "v": bad })), Escape::Cli)
                .unwrap_err();
            assert!(err.to_string().contains("| safe"), "{err}");
        }
        // Quebras do próprio template continuam valendo.
        let out = t
            .render_escaped(
                "{% for v in vlans %}vlan {{ v }}\n{% endfor %}",
                &ctx(json!({ "vlans": [10, 20] })),
                Escape::Cli,
            )
            .unwrap();
        assert_eq!(out, "vlan 10\nvlan 20\n");
        // Tab, números e listas passam; `| safe` libera de propósito.
        let c = ctx(json!({ "t": "a\tb", "n": 5, "cfg": "a\nb" }));
        assert_eq!(
            t.render_escaped("{{ t }} {{ n }}", &c, Escape::Cli)
                .unwrap(),
            "a\tb 5"
        );
        assert_eq!(
            t.render_escaped("{{ cfg | safe }}", &c, Escape::Cli)
                .unwrap(),
            "a\nb"
        );
        // Fora do bloco de comandos nada muda.
        assert_eq!(t.render_context("{{ cfg }}", &c).unwrap(), "a\nb");
    }

    #[test]
    fn xml_escapes_values() {
        let t = Templates::new();
        let c = ctx(json!({ "d": "</config><kill-session/>", "x": "<a/>", "ok": true }));
        assert_eq!(
            t.render_escaped("<d>{{ d }}</d>", &c, Escape::Xml).unwrap(),
            "<d>&lt;/config&gt;&lt;kill-session/&gt;</d>"
        );
        assert_eq!(
            t.render_escaped("{{ x | safe }} {{ ok }} '{{ \"a&b\" }}'", &c, Escape::Xml)
                .unwrap(),
            "<a/> true 'a&amp;b'"
        );
        // `| escape` (dos scripts antigos) não escapa duas vezes.
        assert_eq!(
            t.render_escaped("{{ \"a&b\" | escape }}", &c, Escape::Xml)
                .unwrap(),
            "a&amp;b"
        );
    }
}
