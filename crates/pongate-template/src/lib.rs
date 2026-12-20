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
        Self { env }
    }

    /// Renderiza `source` com as variáveis dadas. Texto sem `{{`/`{%` volta
    /// como está.
    pub fn render(
        &self,
        source: &str,
        vars: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<String, TemplateError> {
        if !source.contains("{{") && !source.contains("{%") && !source.contains("{#") {
            return Ok(source.to_owned());
        }
        let ctx = Value::from(minijinja::value::Serde(vars));
        Ok(self.env.render_str(source, ctx)?)
    }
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
