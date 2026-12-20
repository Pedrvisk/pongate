use pongate_core::{Output, Vars};
use serde_json::{Value, json};

/// Valor de variável a partir de texto: inteiro, decimal ou texto.
pub(crate) fn parse_scalar(text: &str) -> Value {
    let trimmed = text.trim();
    // Zero à esquerda (`007`, `0100`) é texto: PIN, código, porta "01".
    let digits = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
    if digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.") {
        return Value::String(text.to_owned());
    }
    if let Ok(n) = trimmed.parse::<i64>() {
        return Value::from(n);
    }
    if let Ok(f) = trimmed.parse::<f64>()
        && f.is_finite()
        && trimmed.contains('.')
    {
        return Value::from(f);
    }
    Value::String(text.to_owned())
}

/// Busca `a.b.c` nas variáveis (índices numéricos acessam listas).
pub(crate) fn lookup<'a>(vars: &'a Vars, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut current = vars.get(parts.next()?)?;
    for part in parts {
        current = match current {
            Value::Object(map) => map.get(part)?,
            Value::Array(items) => items.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

/// Como a saída de um bloco aparece no script: `x.raw`, `x.lines`,
/// `x.structured`, `x.status` e `x.duration_ms`.
pub(crate) fn output_value(output: &Output) -> Value {
    let mut value = json!({
        "raw": output.raw,
        "lines": output.lines(),
        "structured": output.structured,
        "status": output.status,
        "duration_ms": u64::try_from(output.duration.as_millis()).unwrap_or(u64::MAX),
    });
    if let Some(error) = output
        .structured
        .as_ref()
        .and_then(|s| s.get("error"))
        .cloned()
    {
        value["error"] = error;
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalars() {
        assert_eq!(parse_scalar("120"), json!(120));
        assert_eq!(parse_scalar("1.5"), json!(1.5));
        assert_eq!(parse_scalar("CUSTOMER_X"), json!("CUSTOMER_X"));
        assert_eq!(parse_scalar("inf"), json!("inf"));
        assert_eq!(parse_scalar("0"), json!(0));
        assert_eq!(parse_scalar("-0"), json!(0));
        assert_eq!(parse_scalar("007"), json!("007"));
        assert_eq!(parse_scalar("0.5"), json!(0.5));
        assert_eq!(parse_scalar("-12"), json!(-12));
        assert_eq!(parse_scalar("1e3"), json!("1e3"));
        assert_eq!(
            parse_scalar("99999999999999999999"),
            json!("99999999999999999999")
        );
        assert_eq!(parse_scalar(" 42 "), json!(42));
        assert_eq!(parse_scalar("10.0.0.1"), json!("10.0.0.1"));
        assert_eq!(parse_scalar("Gi1/0/1"), json!("Gi1/0/1"));
    }

    #[test]
    fn lookup_paths() {
        let vars = match json!({ "ver": { "lines": ["a", "b"] } }) {
            Value::Object(m) => m,
            _ => unreachable!(),
        };
        assert_eq!(lookup(&vars, "ver.lines.1"), Some(&json!("b")));
        assert_eq!(lookup(&vars, "ver.nada"), None);
    }
}
