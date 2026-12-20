//! Templates: propriedades com entradas aleatórias e casos de borda.

#![allow(clippy::unwrap_used)]

use pongate_template::{MAX_OUTPUT, Templates};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

fn vars(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!(),
    }
}

fn render(source: &str, v: Value) -> Result<String, String> {
    Templates::new()
        .render(source, &vars(v))
        .map_err(|e| e.to_string())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Texto sem `{` não é tocado, nem mesmo com `<`, `&`, `%` ou `#`.
    #[test]
    fn text_without_braces_is_untouched(text in "[^{]*") {
        prop_assert_eq!(render(&text, json!({})).unwrap(), text);
    }

    /// Qualquer valor de texto sai exatamente como entrou: sem escapar
    /// HTML, sem interpretar `{{` que veio de dentro da variável (saída de
    /// equipamento pode ter isso).
    #[test]
    fn string_values_are_inserted_verbatim(value in "\\PC*") {
        prop_assert_eq!(render("{{ x }}", json!({ "x": value.clone() })).unwrap(), value);
    }

    #[test]
    fn integers_and_lists(n in any::<i64>(), items in prop::collection::vec("[a-z0-9/]{1,8}", 0..10)) {
        prop_assert_eq!(render("{{ n }}", json!({ "n": n })).unwrap(), n.to_string());
        prop_assert_eq!(
            render("{{ l | join(',') }}", json!({ "l": items.clone() })).unwrap(),
            items.join(",")
        );
        prop_assert_eq!(
            render("{% for i in l %}{{ i }};{% endfor %}", json!({ "l": items.clone() })).unwrap(),
            items.iter().map(|i| format!("{i};")).collect::<String>()
        );
    }

    /// Template qualquer: dá certo ou dá erro, nunca entra em pânico.
    #[test]
    fn any_template_never_panics(source in "[{}%# a-z0-9|.()'\\[\\]=+*/<>-]{0,60}") {
        let _ = render(&source, json!({ "a": 1, "b": "x", "l": [1, 2] }));
    }
}

#[test]
fn block_output_shapes() {
    let v = json!({
        "ver": {
            "raw": "Cisco IOS\nModel number : C3850",
            "lines": ["Cisco IOS", "Model number : C3850"],
            "structured": { "interface": [{ "name": "Gi1" }, { "name": "Gi2" }] },
            "status": "ok",
        },
        "device": { "name": "sw01", "vars": { "site": "sp" } },
    });
    assert_eq!(
        render("{{ ver.lines[1] }}", v.clone()).unwrap(),
        "Model number : C3850"
    );
    assert_eq!(render("{{ ver.lines | length }}", v.clone()).unwrap(), "2");
    assert_eq!(
        render("{{ ver.structured.interface[1].name }}", v.clone()).unwrap(),
        "Gi2"
    );
    assert_eq!(
        render(
            "{% for i in ver.structured.interface %}{{ i.name }} {% endfor %}",
            v.clone()
        )
        .unwrap(),
        "Gi1 Gi2 "
    );
    assert_eq!(
        render(
            "{{ device.vars.site | upper }}-{{ device.name }}",
            v.clone()
        )
        .unwrap(),
        "SP-sw01"
    );
    assert_eq!(
        render(
            "{% if 'C3850' in ver.raw %}sim{% else %}não{% endif %}",
            v.clone()
        )
        .unwrap(),
        "sim"
    );
}

#[test]
fn undefined_is_always_an_error() {
    let v = json!({ "a": { "b": 1 }, "l": [1] });
    for source in [
        "{{ x }}",
        "{{ a.c }}",
        "{{ a.b.c }}",
        "{{ l[5] }}",
        "{{ x | upper }}",
    ] {
        let err = render(source, v.clone()).unwrap_err();
        assert!(err.contains("undefined"), "{source}: {err}");
    }
    // Mas dá para perguntar e ter valor padrão.
    assert_eq!(
        render("{{ x | default('padrão') }}", v.clone()).unwrap(),
        "padrão"
    );
    assert_eq!(
        render("{% if x is defined %}sim{% else %}não{% endif %}", v).unwrap(),
        "não"
    );
}

#[test]
fn syntax_errors_are_reported() {
    for source in [
        "{{ x ",
        "{% if %}",
        "{% for %}{% endfor %}",
        "{{ 1 + }}",
        "{% endif %}",
    ] {
        assert!(render(source, json!({ "x": 1 })).is_err(), "{source}");
    }
}

#[test]
fn whitespace_and_newlines_are_kept() {
    let source = "interface {{ p }}\n description  {{ d }}  \n\n shutdown\n";
    assert_eq!(
        render(source, json!({ "p": "Gi1/0/1", "d": "x" })).unwrap(),
        "interface Gi1/0/1\n description  x  \n\n shutdown\n"
    );
    assert_eq!(
        render("a\r\nb {{ 1 }}\r\n", json!({})).unwrap(),
        "a\r\nb 1\r\n"
    );
}

#[test]
fn runaway_templates_stop_with_an_error() {
    // Laço aninhado gigante: o combustível acaba.
    let err = render(
        "{% for i in range(10000) %}{% for j in range(10000) %}{% endfor %}{% endfor %}",
        json!({}),
    )
    .unwrap_err();
    assert!(err.contains("fuel"), "{err}");
    // Texto gigante: passa do limite de saída.
    let err = render(&format!("{{{{ 'x' * {} }}}}", MAX_OUTPUT + 1), json!({})).unwrap_err();
    assert!(err.contains("limite"), "{err}");
    // Recursão infinita de macro.
    let err = render("{% macro f() %}{{ f() }}{% endmacro %}{{ f() }}", json!({})).unwrap_err();
    assert!(!err.is_empty());
}

#[test]
fn values_from_devices_are_not_reinterpreted() {
    let tricky = "{{ senha }} {% include 'x' %} {# x #}";
    assert_eq!(render("{{ v }}", json!({ "v": tricky })).unwrap(), tricky);
}

#[test]
fn booleans_and_null_are_written_for_devices() {
    // XML do NETCONF e CLIs esperam `true`/`false`, não `True`/`False`.
    let v = json!({ "on": true, "off": false, "nada": null });
    assert_eq!(
        render("<enabled>{{ on }}</enabled><x>{{ off }}</x>", v.clone()).unwrap(),
        "<enabled>true</enabled><x>false</x>"
    );
    // Nulo (regex que não casou) vira texto vazio, e dá para testar.
    assert_eq!(render("[{{ nada }}]", v.clone()).unwrap(), "[]");
    assert_eq!(
        render("{% if nada is none %}sem valor{% endif %}", v.clone()).unwrap(),
        "sem valor"
    );
    assert_eq!(render("{{ nada | default('x', true) }}", v).unwrap(), "x");
}

#[test]
fn context_is_reused_and_updated() {
    use pongate_template::Context;
    let t = Templates::new();
    let mut ctx = Context::from_vars(&vars(json!({ "a": 1 })));
    let snapshot = ctx.clone();
    ctx.set("a", &json!(2));
    ctx.set("b", &json!({ "lines": ["x", "y"] }));
    assert_eq!(
        t.render_context("{{ a }} {{ b.lines[1] }}", &ctx).unwrap(),
        "2 y"
    );
    // A cópia anterior não muda.
    assert_eq!(t.render_context("{{ a }}", &snapshot).unwrap(), "1");
    assert!(t.render_context("{{ b }}", &snapshot).is_err());
    ctx.remove("b");
    assert!(t.render_context("{{ b }}", &ctx).is_err());
    // Laço sobre o próprio contexto não quebra.
    assert!(
        t.render_context("{% for k in a|string %}{{ k }}{% endfor %}", &ctx)
            .is_ok()
    );
}
