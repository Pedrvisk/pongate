//! Casos de borda do parser, um por um.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pongate_script::{MAX_DEPTH, Node, parse};

fn body(source: &str) -> String {
    parse(source).unwrap().blocks()[0].body.clone()
}

fn error(source: &str) -> String {
    parse(source).expect_err(source).to_string()
}

#[test]
fn commands_with_shell_and_xml_characters() {
    let cases = [
        "show run | include ^interface|description",
        "show ip route vrf A | begin Gateway > out.txt",
        "display current-configuration | include <vlan>",
        "echo 'a' && echo \"b\" & disown",
        "<get-config><source><running/></source></get-config>",
        "{ \"json\": [1, 2, {\"a\": null}] }",
        "test -> arrow => fat <= le >= ge <> ne",
        "<!-- isto vai para o equipamento -->",
    ];
    for command in cases {
        assert_eq!(body(&format!("<ssh>{command}</ssh>")), command);
    }
}

#[test]
fn template_syntax_is_kept_for_the_engine() {
    let text = "vlan {{ vlan }}\n{% for p in ports %}interface {{ p }}{% endfor %}\n{# nota #}";
    assert_eq!(body(&format!("<ssh>\n{text}\n</ssh>")), text);
}

#[test]
fn crlf_and_lf_give_the_same_tree() {
    let lf = "<vars>\n  a = 1\n  b = x y\n</vars>\n<ssh as=\"v\">\n  show a\n\n  show b\n</ssh>\n<log>\n  ok {{ a }}\n</log>\n";
    let crlf = lf.replace('\n', "\r\n");
    assert_eq!(parse(lf).unwrap(), parse(&crlf).unwrap());
    // CR sozinho (Mac antigo) não quebra linha, mas também não some do
    // texto: fica no corpo e o equipamento recebe igual.
    assert_eq!(body("<ssh>a\rb</ssh>"), "a\rb");
}

#[test]
fn utf8_bom_is_ignored_and_columns_still_match() {
    let script = parse("\u{feff}<ssh>show version</ssh>").unwrap();
    assert_eq!(script.nodes.len(), 1);
    // O BOM conta como um caractere na coluna, igual às ferramentas que
    // leem o arquivo cru.
    assert_eq!(
        error("\u{feff}<ssh>sem fim"),
        "line 1, column 2: missing </ssh>"
    );
    // BOM no meio do arquivo não é BOM: é texto solto.
    assert!(error("<ssh>a</ssh>\u{feff}").contains("unexpected text"));
}

#[test]
fn unicode_everywhere() {
    let script = parse(
        "<vars>\n  descrição_ok = Cliente São João 漢字 🚀\n</vars>\n<ssh as=\"saída\">interface Gi1/0/1\n description Ação «teste» — ✓</ssh>",
    );
    // Nome de variável só ASCII; valor pode ter qualquer coisa.
    assert!(
        script
            .unwrap_err()
            .to_string()
            .contains("invalid variable name")
    );

    let script = parse(
        "<vars>\n  descricao = Cliente São João 漢字 🚀\n</vars>\n<ssh as=\"saida\">interface Gi1/0/1\n description Ação «teste» — ✓</ssh>",
    )
    .unwrap();
    let Node::Vars { vars, .. } = &script.nodes[0] else {
        panic!()
    };
    assert_eq!(vars[0].1, "Cliente São João 漢字 🚀");
    assert_eq!(
        script.blocks()[0].body,
        "interface Gi1/0/1\n description Ação «teste» — ✓"
    );
    // Coluna conta caracteres, não bytes.
    assert_eq!(
        error("<log>ção</log>\nção <ssh>"),
        "line 2, column 1: unexpected text outside a tag; put commands inside <ssh>, <telnet>, or another block"
    );
    assert_eq!(
        error("<ssh a=\"ção\" a=\"x\">x</ssh>"),
        "line 1, column 14: duplicate 'a' attribute"
    );
}

#[test]
fn mixed_indentation_never_loses_text() {
    // Tab numa linha, espaços na outra: não há prefixo comum, nada é
    // cortado do conteúdo.
    assert_eq!(
        body("<ssh>\n\tconf t\n    vlan 10\n</ssh>"),
        "\tconf t\n    vlan 10"
    );
    // Espaço ideográfico e espaço comum.
    assert_eq!(body("<ssh>\n  a\n\u{3000}b\n</ssh>"), "  a\n\u{3000}b");
    // Prefixo comum de tabs sai inteiro.
    assert_eq!(
        body("<ssh>\n\t\tconf t\n\t\t vlan 10\n</ssh>"),
        "conf t\n vlan 10"
    );
    // Linhas em branco no meio continuam, só sem espaços.
    assert_eq!(body("<ssh>\n  a\n     \n  b\n</ssh>"), "a\n\nb");
}

#[test]
fn quotes_and_attributes() {
    let script =
        parse(r#"<ssh as='x' expect="(?i)password: '?" mode = "config"   >a</ssh>"#).unwrap();
    let b = &script.blocks()[0];
    assert_eq!(b.attrs["as"], "x");
    assert_eq!(b.attrs["expect"], "(?i)password: '?");
    assert_eq!(b.attrs["mode"], "config");
    // Valor vazio e valor com `>` e `/>` dentro.
    let script = parse(r#"<ssh a="" b="x > y" c="/>">z</ssh>"#).unwrap();
    let b = &script.blocks()[0];
    assert_eq!(
        (
            b.attrs["a"].as_str(),
            b.attrs["b"].as_str(),
            b.attrs["c"].as_str()
        ),
        ("", "x > y", "/>")
    );
    // Atributo multilinha é mantido como está.
    let script = parse("<if cond=\"a and\n b\"><log>x</log></if>").unwrap();
    let Node::If(n) = &script.nodes[0] else {
        panic!()
    };
    assert_eq!(n.cond, "a and\n b");

    assert!(error(r#"<ssh as="x>y</ssh>"#).contains("unclosed quotes"));
    assert!(error("<ssh as>x</ssh>").contains("expected '='"));
    assert!(error("<ssh 1a=\"x\">x</ssh>").contains("expected a name"));
    assert!(error("<ssh").contains("is missing its closing"));
    assert!(error("<").contains("expected a name"));
    assert!(error("< ssh>x</ssh>").contains("expected a name"));
}

#[test]
fn closing_tags() {
    // Espaço antes do `>` no fechamento das tags de controle.
    assert!(parse("<if cond=\"a\"><log>x</log></if  >").is_ok());
    assert!(error("<if cond=\"a\"><log>x</log></for>").contains("expected </if>"));
    assert!(error("<if cond=\"a\"><log>x</log>").contains("missing closing tag for <if>"));
    assert!(error("<for item=\"i\" in=\"l\"></if>").contains("expected </for>"));
    // Bloco cru termina no primeiro </tag>, mesmo dentro de aspas.
    assert_eq!(body("<ssh>echo \"</sshx>\"</ssh>"), "echo \"</sshx>\"");
    // Outra tag de fechamento no corpo é só texto.
    assert_eq!(body("<ssh></telnet></if></ssh>"), "</telnet></if>");
}

#[test]
fn if_else_forms() {
    let script = parse(
        "<if cond=\"a\">\n  <log>1</log>\n<else/>\n  <log>2</log>\n</if>\n<if cond=\"b\"><else/></if>\n<if cond=\"c\"><else /><log>3</log></if>",
    )
    .unwrap();
    let ifs: Vec<_> = script
        .nodes
        .iter()
        .map(|n| match n {
            Node::If(n) => (n.then.len(), n.otherwise.len()),
            _ => panic!(),
        })
        .collect();
    assert_eq!(ifs, [(1, 1), (0, 0), (0, 1)]);

    assert_eq!(
        error("<if cond=\"a\"><else/><log>x</log><else/></if>"),
        "line 1, column 33: <if> has more than one <else/>"
    );
    assert!(error("<if cond=\"a\"><else></else></if>").contains("<else/> is only allowed"));
    assert!(
        error("<if cond=\"a\"><for item=\"i\" in=\"l\"><else/></for></if>")
            .contains("<else/> is only allowed")
    );
    assert!(error("<if cond=\"a\"/>").contains("requires a body"));
}

#[test]
fn nesting_limit() {
    let ok = "<if cond=\"a\">".repeat(MAX_DEPTH) + "<log>x</log>" + &"</if>".repeat(MAX_DEPTH);
    assert!(parse(&ok).is_ok());

    let deep = MAX_DEPTH + 1;
    let too_deep = "<if cond=\"a\">".repeat(deep) + &"</if>".repeat(deep);
    assert!(error(&too_deep).contains("nested too deeply"));

    // Muito mais fundo do que a pilha aguentaria sem o limite, inclusive
    // sem fechar nada: erro, não estouro de pilha.
    let huge = "<for item=\"i\" in=\"l\">".repeat(1_000_000);
    assert!(error(&huge).contains("nested too deeply"));
    let mixed = "<wait until=\"x\"><if cond=\"a\">".repeat(100_000);
    assert!(error(&mixed).contains("nested too deeply"));
}

#[test]
fn huge_script_parses_in_linear_time() {
    // 200 mil blocos (~7 MB). Antes o número da linha era recontado do
    // começo a cada nó e isso levava minutos.
    let source = "<ssh as=\"x\">show version</ssh>\n".repeat(200_000);
    let started = std::time::Instant::now();
    let script = parse(&source).unwrap();
    assert_eq!(script.nodes.len(), 200_000);
    let Node::Block(last) = script.nodes.last().unwrap() else {
        panic!()
    };
    assert_eq!(last.line, 200_000);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );

    // Um bloco só, com corpo gigante.
    let big = format!("<ssh>{}</ssh>", "linha de comando\n".repeat(500_000));
    assert_eq!(
        parse(&big).unwrap().blocks()[0].body.lines().count(),
        500_000
    );
}

#[test]
fn error_line_numbers_deep_in_the_file() {
    let mut source = "<log>ok</log>\n".repeat(9_999);
    source.push_str("  <ssh as=x>");
    assert_eq!(
        error(&source),
        "line 10000, column 11: attribute value must be quoted"
    );
    // Erro dentro de <vars> aponta a linha certa do arquivo.
    let source = "<log>a</log>\n<vars>\n  a = 1\n\n  # comentário\n  b c\n</vars>";
    assert_eq!(
        error(source),
        "line 6, column 1: expected 'name = value', found 'b c'"
    );
}

#[test]
fn comments() {
    let script = parse("<!-- a --><!----><!-- <ssh>x</ssh> --><log>x</log><!--\n\n-->").unwrap();
    assert_eq!(script.nodes.len(), 1);
    // `--` dentro do comentário não fecha nada.
    assert!(parse("<!-- a -- b --><log>x</log>").is_ok());
    assert_eq!(
        error("<log>x</log>\n  <!-- sem fim"),
        "line 2, column 3: comment starts with <!-- but is missing -->"
    );
}

#[test]
fn empty_and_whitespace_only_scripts() {
    for source in ["", " ", "\n\n\t\r\n", "\u{feff}", "<!-- só comentário -->"] {
        assert!(parse(source).unwrap().nodes.is_empty(), "{source:?}");
    }
    // Tags vazias.
    assert_eq!(body("<ssh></ssh>"), "");
    assert_eq!(body("<ssh/>"), "");
    assert_eq!(body("<ssh>   \n\t\n</ssh>"), "");
}

#[test]
fn vars_block_details() {
    let script = parse(
        "<vars>\n  # comentário\n  a=1\n  b = x = y\n  c =\n  d = {{ a }}-{{ b | upper }}\n  e = # não é comentário\n</vars>",
    )
    .unwrap();
    let Node::Vars { vars, line, .. } = &script.nodes[0] else {
        panic!()
    };
    assert_eq!(*line, 1);
    let expected = [
        ("a", "1"),
        ("b", "x = y"),
        ("c", ""),
        ("d", "{{ a }}-{{ b | upper }}"),
        ("e", "# não é comentário"),
    ];
    let got: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(got, expected);
    assert!(error("<vars>\n  = 1\n</vars>").contains("invalid variable name: ''"));
    assert!(error("<vars>\n  a-b = 1\n</vars>").contains("invalid variable name: 'a-b'"));
    assert!(parse("<vars/>").is_ok());
}

#[test]
fn adapter_and_qualified_tags() {
    let script =
        parse("<zabbix:ack as=\"r\">evento 1</zabbix:ack><my-adapter_2>x</my-adapter_2>").unwrap();
    let tags: Vec<&str> = script.blocks().iter().map(|b| b.kind.tag()).collect();
    assert_eq!(tags, ["zabbix:ack", "my-adapter_2"]);
}

#[test]
fn transaction_structure() {
    let script = parse(
        r#"<ssh>antes</ssh>
<transaction backup="true">
  <!-- passo 1 -->
  <ssh mode="config">vlan 10</ssh>
  <rollback>
    <ssh mode="config">no vlan 10</ssh>
  </rollback>
  <log>sem desfazer</log>
  <verify>
    <ssh>show vlan 10</ssh>
  </verify>
</transaction>"#,
    )
    .unwrap();
    let Node::Transaction(tx) = &script.nodes[1] else {
        panic!("esperava transaction: {:?}", script.nodes[1]);
    };
    assert_eq!(tx.line, 2);
    assert_eq!(tx.attrs["backup"], "true");
    assert_eq!(tx.steps.len(), 2);
    assert_eq!(tx.steps[0].rollback_line, Some(5));
    assert_eq!(tx.steps[0].rollback.len(), 1);
    assert!(tx.steps[1].rollback.is_empty());
    assert_eq!(tx.verify.len(), 1);
    // blocks() enxerga passos, rollback e verify.
    let bodies: Vec<&str> = script.blocks().iter().map(|b| b.body.as_str()).collect();
    assert_eq!(bodies, ["antes", "vlan 10", "no vlan 10", "show vlan 10"]);
}

#[test]
fn transaction_errors() {
    for (source, expected) in [
        (
            "<rollback><ssh>x</ssh></rollback>",
            "is only allowed directly inside <transaction>",
        ),
        (
            "<verify><ssh>x</ssh></verify>",
            "is only allowed directly inside <transaction>",
        ),
        (
            "<transaction><rollback><ssh>x</ssh></rollback></transaction>",
            "immediately follow the step",
        ),
        (
            "<transaction><ssh>a</ssh><rollback><ssh>x</ssh></rollback><rollback><ssh>y</ssh></rollback></transaction>",
            "consecutive <rollback> blocks",
        ),
        (
            "<transaction><ssh>a</ssh><rollback></rollback></transaction>",
            "empty <rollback>",
        ),
        (
            "<transaction><ssh>a</ssh><verify><ssh>b</ssh></verify><ssh>c</ssh></transaction>",
            "<verify> must be the last",
        ),
        (
            "<transaction><transaction><ssh>a</ssh></transaction></transaction>",
            "<transaction> cannot be nested",
        ),
        (
            "<transaction><ssh>a</ssh><rollback><transaction><ssh>b</ssh></transaction></rollback></transaction>",
            "<transaction> cannot be nested",
        ),
        ("<transaction></transaction>", "has no steps"),
        ("<transaction/>", "requires a body"),
        (
            "<transaction><ssh>a</ssh>",
            "missing closing tag for <transaction>",
        ),
        ("<transaction><ssh>a</ssh></if>", "expected </transaction>"),
        (
            "<if cond=\"x\"><ssh>a</ssh><rollback><ssh>b</ssh></rollback></if>",
            "is only allowed directly inside <transaction>",
        ),
    ] {
        let err = error(source);
        assert!(err.contains(expected), "{source}: {err}");
    }
}
