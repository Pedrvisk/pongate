//! Testes de propriedade do parser: milhares de scripts gerados ao acaso.
//!
//! - qualquer texto: o parser nunca entra em pânico e o erro aponta uma
//!   linha e coluna que existem;
//! - ida e volta: um AST gerado, escrito como texto (com indentação, CRLF e
//!   comentários aleatórios), volta igual depois do parse;
//! - corpo de bloco: a indentação comum sai e nenhum caractere de conteúdo
//!   se perde.

#![allow(clippy::unwrap_used)] // geradores e helpers fora de #[test]

use std::collections::BTreeMap;

use pongate_script::{
    Block, BlockKind, ForNode, IfNode, Node, Script, SetNode, TransactionNode, TxStep, WaitNode,
    parse,
};
use proptest::prelude::*;

fn config() -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(512);
    ProptestConfig {
        cases,
        ..ProptestConfig::default()
    }
}

// ---------------------------------------------------------------------------
// Qualquer texto
// ---------------------------------------------------------------------------

/// Pedaços que montam scripts quase válidos, para o gerador chegar nos
/// caminhos de erro mais fundos do parser.
fn soup() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        Just("<ssh>".to_owned()),
        Just("</ssh>".to_owned()),
        Just("<ssh as=\"x\">".to_owned()),
        Just("<if cond=\"a\">".to_owned()),
        Just("</if>".to_owned()),
        Just("<else/>".to_owned()),
        Just("<for item=\"i\" in=\"l\">".to_owned()),
        Just("</for>".to_owned()),
        Just("<wait until=\"x\">".to_owned()),
        Just("<wait seconds=\"1\"/>".to_owned()),
        Just("</wait>".to_owned()),
        Just("<vars>".to_owned()),
        Just("</vars>".to_owned()),
        Just("<set var=\"v\" value=\"1\"/>".to_owned()),
        Just("<log>".to_owned()),
        Just("</log>".to_owned()),
        Just("<!--".to_owned()),
        Just("-->".to_owned()),
        Just("\n".to_owned()),
        Just("\r\n".to_owned()),
        Just("\u{feff}".to_owned()),
        Just("'".to_owned()),
        Just("\"".to_owned()),
        Just("=".to_owned()),
        Just("/>".to_owned()),
        Just("<".to_owned()),
        Just(">".to_owned()),
        "[a-z ]{0,6}",
        "\\PC{0,4}",
    ];
    prop::collection::vec(piece, 0..40).prop_map(|p| p.concat())
}

fn check_error_position(source: &str) {
    if let Err(err) = parse(source) {
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let lines: Vec<&str> = source.split('\n').collect();
        assert!(
            err.line >= 1 && err.line <= lines.len(),
            "linha {} fora do texto ({} linhas): {err}",
            err.line,
            lines.len()
        );
        let width = lines[err.line - 1].chars().count() + 2; // +1 do BOM, +1 do fim
        assert!(
            err.column >= 1 && err.column <= width,
            "coluna {} fora da linha {}: {err}",
            err.column,
            err.line
        );
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn never_panics_on_any_text(source in "\\PC*") {
        check_error_position(&source);
    }

    #[test]
    fn never_panics_on_tag_soup(source in soup()) {
        check_error_position(&source);
    }
}

// ---------------------------------------------------------------------------
// Ida e volta: AST -> texto -> AST
// ---------------------------------------------------------------------------

fn ident() -> impl Strategy<Value = String> {
    "[a-z_][a-z0-9_]{0,8}"
}

/// Linha de comando: qualquer coisa visível, inclusive `<`, `>`, `|`, `&`,
/// aspas e Unicode; nunca `</` (fecharia o bloco).
fn content_line() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 |&<>='\"{}%#.:/_çãé漢\u{3000}\t-]{0,30}".prop_map(|l| {
        let l = l.replace("</", "< /").replace("<!--", "< !--");
        l.trim().to_owned()
    })
}

/// Corpo já no formato que o parser devolve: sem linhas vazias nas pontas,
/// sem espaço no fim das linhas e com pelo menos uma linha sem indentação.
fn canonical_body() -> impl Strategy<Value = String> {
    prop::collection::vec((content_line(), "[ \t]{0,3}"), 1..6).prop_map(|lines| {
        let mut out: Vec<String> = lines
            .into_iter()
            .map(|(l, indent)| {
                if l.is_empty() {
                    String::new()
                } else {
                    format!("{indent}{l}")
                }
            })
            .collect();
        while out.first().is_some_and(|l| l.is_empty()) {
            out.remove(0);
        }
        while out.last().is_some_and(|l| l.is_empty()) {
            out.pop();
        }
        if let Some(first) = out.first_mut() {
            *first = first.trim_start().to_owned();
        }
        out.join("\n")
    })
}

fn attr_value() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 <>|&=.{}'_-]{0,12}"
}

fn attrs(reserved: &'static [&'static str]) -> impl Strategy<Value = BTreeMap<String, String>> {
    prop::collection::btree_map(ident(), attr_value(), 0..4).prop_map(move |m| {
        m.into_iter()
            .filter(|(k, _)| !reserved.contains(&k.as_str()))
            .collect()
    })
}

fn block() -> impl Strategy<Value = Node> {
    (
        prop_oneof![
            Just(BlockKind::Ssh),
            Just(BlockKind::Telnet),
            Just(BlockKind::Netconf),
            Just(BlockKind::Snmp),
            "[a-z]{3,6}:[a-z]{2,5}".prop_map(BlockKind::Adapter),
        ],
        attrs(&[]),
        prop_oneof![canonical_body(), Just(String::new())],
    )
        .prop_map(|(kind, attrs, body)| {
            Node::Block(Block {
                kind,
                attrs,
                body,
                line: 0,
            })
        })
}

fn leaf() -> impl Strategy<Value = Node> {
    prop_oneof![
        4 => block(),
        1 => prop::collection::vec((ident(), "[a-zA-Z0-9 ._{}|-]{0,10}"), 1..4).prop_map(|vars| {
            Node::Vars {
                line: 0,
                vars: vars.into_iter().map(|(k, v)| (k, v.trim().to_owned())).collect(),
                secret: false,
            }
        }),
        1 => (ident(), attrs(&["var"])).prop_map(|(var, attrs)| {
            Node::Set(SetNode { var, attrs, line: 0 })
        }),
        1 => canonical_body().prop_map(|message| Node::Log { line: 0, message }),
    ]
}

fn node() -> impl Strategy<Value = Node> {
    leaf().prop_recursive(4, 48, 5, |inner| {
        let children = prop::collection::vec(inner, 0..5);
        prop_oneof![
            (
                attr_value(),
                children.clone(),
                prop::option::of(children.clone())
            )
                .prop_map(|(cond, then, otherwise)| {
                    // Sem <else/> o `otherwise` fica vazio; com <else/> vazio
                    // também. As duas formas têm de voltar iguais.
                    Node::If(IfNode {
                        cond,
                        then,
                        otherwise: otherwise.unwrap_or_default(),
                        line: 0,
                    })
                }),
            (ident(), attr_value(), children.clone()).prop_map(|(item, iter, body)| {
                Node::For(ForNode {
                    item,
                    iter,
                    body,
                    line: 0,
                })
            }),
            (
                prop::collection::vec(
                    prop::sample::select(&["until", "timeout", "interval", "as", "from"][..]),
                    0..3
                ),
                attr_value(),
                prop::collection::vec(block(), 1..3),
            )
                .prop_map(|(keys, value, body)| {
                    let attrs = keys
                        .into_iter()
                        .map(|k| (k.to_owned(), value.clone()))
                        .collect();
                    Node::Wait(WaitNode {
                        attrs,
                        body,
                        line: 0,
                    })
                }),
        ]
    })
}

/// `<transaction>` (só no nível de cima: não pode haver uma dentro de
/// outra), com passos, `<rollback>` opcional e `<verify>` opcional.
fn transaction() -> impl Strategy<Value = Node> {
    (
        prop::collection::vec(
            (
                node(),
                prop::option::of(prop::collection::vec(node(), 1..3)),
            ),
            1..4,
        ),
        prop::collection::vec(node(), 0..3),
        prop::option::of(Just("120".to_owned())),
    )
        .prop_map(|(steps, verify, confirm)| {
            let mut attrs = BTreeMap::new();
            if let Some(value) = confirm {
                attrs.insert("confirm_timeout".to_owned(), value);
            }
            Node::Transaction(TransactionNode {
                attrs,
                steps: steps
                    .into_iter()
                    .map(|(node, rollback)| TxStep {
                        node,
                        rollback_line: rollback.as_ref().map(|_| 0),
                        rollback: rollback.unwrap_or_default(),
                    })
                    .collect(),
                verify,
                line: 0,
            })
        })
}

fn top_node() -> impl Strategy<Value = Node> {
    prop_oneof![6 => node(), 1 => transaction()]
}

/// Como o texto vai ser escrito.
#[derive(Debug, Clone)]
struct Style {
    crlf: bool,
    indent: String,
    comments: bool,
}

fn style() -> impl Strategy<Value = Style> {
    (any::<bool>(), "[ \t]{0,4}", any::<bool>()).prop_map(|(crlf, indent, comments)| Style {
        crlf,
        indent,
        comments,
    })
}

fn quote(value: &str) -> String {
    if value.contains('"') {
        format!("'{value}'")
    } else {
        format!("\"{value}\"")
    }
}

fn write_attrs(out: &mut String, attrs: &BTreeMap<String, String>) {
    for (k, v) in attrs {
        out.push(' ');
        out.push_str(k);
        out.push('=');
        out.push_str(&quote(v));
    }
}

fn write_body(out: &mut String, body: &str, indent: &str) {
    out.push('\n');
    for line in body.lines() {
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
        out.push('\n');
    }
}

fn write_nodes(out: &mut String, nodes: &[Node], style: &Style, depth: usize) {
    let pad = style.indent.repeat(depth);
    for node in nodes {
        if style.comments {
            out.push_str(&format!("{pad}<!-- nó <ssh> & </if> -->\n"));
        }
        out.push_str(&pad);
        match node {
            Node::Block(b) => {
                let tag = b.kind.tag();
                out.push('<');
                out.push_str(tag);
                write_attrs(out, &b.attrs);
                out.push('>');
                write_body(out, &b.body, &format!("{pad}{}", style.indent));
                out.push_str(&format!("{pad}</{tag}>\n"));
            }
            Node::Vars { vars, secret, .. } => {
                let tag = if *secret { "secrets" } else { "vars" };
                out.push_str(&format!("<{tag}>\n"));
                for (k, v) in vars {
                    out.push_str(&format!("{pad}{}{k} = {v}\n", style.indent));
                }
                out.push_str(&format!("{pad}</{tag}>\n"));
            }
            Node::Set(set) => {
                out.push_str("<set var=");
                out.push_str(&quote(&set.var));
                write_attrs(out, &set.attrs);
                out.push_str(" />\n");
            }
            Node::Log { message, .. } => {
                out.push_str("<log>");
                write_body(out, message, &format!("{pad}{}", style.indent));
                out.push_str(&format!("{pad}</log>\n"));
            }
            Node::If(n) => {
                out.push_str(&format!("<if cond={}>\n", quote(&n.cond)));
                write_nodes(out, &n.then, style, depth + 1);
                if !n.otherwise.is_empty() {
                    out.push_str(&format!("{pad}<else/>\n"));
                    write_nodes(out, &n.otherwise, style, depth + 1);
                }
                out.push_str(&format!("{pad}</if>\n"));
            }
            Node::For(n) => {
                out.push_str(&format!(
                    "<for item={} in={}>\n",
                    quote(&n.item),
                    quote(&n.iter)
                ));
                write_nodes(out, &n.body, style, depth + 1);
                out.push_str(&format!("{pad}</for>\n"));
            }
            Node::Wait(n) => {
                out.push_str("<wait");
                write_attrs(out, &n.attrs);
                out.push_str(">\n");
                write_nodes(out, &n.body, style, depth + 1);
                out.push_str(&format!("{pad}</wait>\n"));
            }
            Node::Transaction(n) => {
                out.push_str("<transaction");
                write_attrs(out, &n.attrs);
                out.push_str(">\n");
                for step in &n.steps {
                    write_nodes(out, std::slice::from_ref(&step.node), style, depth + 1);
                    if step.rollback_line.is_some() {
                        out.push_str(&format!("{pad}{}<rollback>\n", style.indent));
                        write_nodes(out, &step.rollback, style, depth + 2);
                        out.push_str(&format!("{pad}{}</rollback>\n", style.indent));
                    }
                }
                if !n.verify.is_empty() {
                    out.push_str(&format!("{pad}{}<verify>\n", style.indent));
                    write_nodes(out, &n.verify, style, depth + 2);
                    out.push_str(&format!("{pad}{}</verify>\n", style.indent));
                }
                out.push_str(&format!("{pad}</transaction>\n"));
            }
            Node::Rhai { code, .. } => {
                out.push_str("<rhai>");
                write_body(out, code, &style.indent);
                out.push_str("</rhai>\n");
            }
        }
    }
}

fn render(script: &Script, style: &Style) -> String {
    let mut out = String::new();
    write_nodes(&mut out, &script.nodes, style, 0);
    if style.crlf {
        out = out.replace('\n', "\r\n");
    }
    out
}

/// Zera as linhas para comparar só a estrutura, e confere que cada linha
/// aponta para a tag certa no texto.
fn strip_lines(nodes: &mut [Node], source_lines: &[&str]) {
    let at = |line: usize, tag: &str| {
        let text = source_lines.get(line - 1).copied().unwrap_or_default();
        assert!(
            text.trim_start().starts_with(&format!("<{tag}")),
            "linha {line} deveria abrir <{tag}>: {text:?}"
        );
    };
    for node in nodes {
        match node {
            Node::Block(b) => {
                at(b.line, b.kind.tag());
                b.line = 0;
            }
            Node::Vars { line, .. } => {
                at(*line, "vars");
                *line = 0;
            }
            Node::Set(s) => {
                at(s.line, "set");
                s.line = 0;
            }
            Node::Log { line, .. } => {
                at(*line, "log");
                *line = 0;
            }
            Node::Rhai { line, .. } => *line = 0,
            Node::If(n) => {
                at(n.line, "if");
                n.line = 0;
                strip_lines(&mut n.then, source_lines);
                strip_lines(&mut n.otherwise, source_lines);
            }
            Node::For(n) => {
                at(n.line, "for");
                n.line = 0;
                strip_lines(&mut n.body, source_lines);
            }
            Node::Wait(n) => {
                at(n.line, "wait");
                n.line = 0;
                strip_lines(&mut n.body, source_lines);
            }
            Node::Transaction(n) => {
                at(n.line, "transaction");
                n.line = 0;
                for step in &mut n.steps {
                    strip_lines(std::slice::from_mut(&mut step.node), source_lines);
                    if let Some(line) = step.rollback_line {
                        at(line, "rollback");
                        step.rollback_line = Some(0);
                    }
                    strip_lines(&mut step.rollback, source_lines);
                }
                strip_lines(&mut n.verify, source_lines);
            }
        }
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn roundtrip(nodes in prop::collection::vec(top_node(), 0..8), style in style()) {
        let script = Script { nodes };
        let source = render(&script, &style);
        let mut parsed = match parse(&source) {
            Ok(parsed) => parsed,
            Err(err) => panic!("{err}\n--- script ---\n{source}"),
        };
        let lines: Vec<&str> = source.split('\n').collect();
        strip_lines(&mut parsed.nodes, &lines);
        prop_assert_eq!(parsed, script, "script:\n{}", source);
    }

    #[test]
    fn body_keeps_every_character(
        lines in prop::collection::vec(("[ \t\u{3000}\u{a0}]{0,4}", content_line()), 1..8),
        crlf in any::<bool>(),
    ) {
        let text: Vec<String> = lines.iter().map(|(i, l)| format!("{i}{l}")).collect();
        let nl = if crlf { "\r\n" } else { "\n" };
        let source = format!("<ssh>{nl}{}{nl}</ssh>", text.join(nl));
        let script = parse(&source).unwrap();
        let body = &script.blocks()[0].body;
        let got: Vec<&str> = body.lines().collect();
        let expected: Vec<&str> = text.iter().map(|l| l.trim()).collect();
        // Só as linhas vazias das pontas somem.
        let first = expected.iter().position(|l| !l.is_empty());
        let last = expected.iter().rposition(|l| !l.is_empty());
        let expected = match (first, last) {
            (Some(a), Some(b)) => expected[a..=b].to_vec(),
            _ => Vec::new(),
        };
        prop_assert_eq!(got.len(), expected.len(), "corpo: {:?}", body);
        for (g, e) in got.iter().zip(&expected) {
            prop_assert_eq!(g.trim(), *e, "corpo: {:?}", body);
            prop_assert!(!g.ends_with(char::is_whitespace));
            prop_assert!(!g.contains('\r'));
        }
    }
}
