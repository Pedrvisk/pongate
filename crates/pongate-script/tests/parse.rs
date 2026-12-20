use pongate_script::{BlockKind, Node, parse};

#[test]
fn full_example_snapshot() {
    let source = include_str!("../../../examples/vlan.pg");
    let script = parse(source).expect("exemplo deve ser válido");
    insta::assert_debug_snapshot!(script);
}

#[test]
fn raw_body_keeps_angle_brackets_and_pipes() {
    let script = parse("<ssh>show run | include > 10 <x></ssh>").unwrap();
    let blocks = script.blocks();
    assert_eq!(blocks[0].body, "show run | include > 10 <x>");
}

#[test]
fn output_var_comes_from_as_attribute() {
    let script = parse(r#"<telnet as="out">show clock</telnet>"#).unwrap();
    let block = script.blocks()[0];
    assert_eq!(block.kind, BlockKind::Telnet);
    assert_eq!(block.output_var(), Some("out"));
}

#[test]
fn blocks_are_found_inside_if_and_for() {
    let source = r#"
        <if cond="a"><ssh>x</ssh><else/><snmp>1.3</snmp></if>
        <for item="i" in="list"><netconf op="get"/></for>
    "#;
    let kinds: Vec<_> = parse(source)
        .unwrap()
        .blocks()
        .iter()
        .map(|b| b.kind.clone())
        .collect();
    assert_eq!(
        kinds,
        vec![BlockKind::Ssh, BlockKind::Snmp, BlockKind::Netconf]
    );
}

#[test]
fn unknown_tag_becomes_adapter_block() {
    let script = parse(r#"<zabbix:ack event="1"/>"#).unwrap();
    assert_eq!(
        script.blocks()[0].kind,
        BlockKind::Adapter("zabbix:ack".to_owned())
    );
}

#[test]
fn set_keeps_other_attributes() {
    let script = parse(r#"<set var="m" from="ver" regex="(\S+)"/>"#).unwrap();
    let Node::Set(set) = &script.nodes[0] else {
        panic!("esperava <set>");
    };
    assert_eq!(set.var, "m");
    assert_eq!(set.attrs.get("from").map(String::as_str), Some("ver"));
}

#[test]
fn errors_have_line_and_column() {
    let cases = [
        ("<ssh>show version", "linha 1, coluna 1: faltou </ssh>"),
        (
            "\n\n  show version",
            "linha 3, coluna 3: texto solto fora de uma tag; coloque comandos dentro de <ssh>, <telnet> ...",
        ),
        (
            "<if>\n</if>",
            "linha 1, coluna 1: <if> precisa do atributo 'cond'",
        ),
        (
            "<if cond=\"a\"><ssh>x</ssh></for>",
            "linha 1, coluna 26: esperava </if>, encontrou </for>",
        ),
        ("</ssh>", "linha 1, coluna 1: </ssh> sem tag de abertura"),
        (
            "<ssh as=ver>x</ssh>",
            "linha 1, coluna 9: valor de atributo deve estar entre aspas",
        ),
        (
            "<ssh as=\"a\" as=\"b\">x</ssh>",
            "linha 1, coluna 13: atributo 'as' repetido",
        ),
        (
            "<set var=\"x\"></set>",
            "linha 1, coluna 1: <set> deve ser fechada na própria tag: <set ... />",
        ),
        (
            "<else/>",
            "linha 1, coluna 1: <else/> só pode aparecer dentro de <if>",
        ),
        (
            "<vars>\n a = 1\n oops\n</vars>",
            "linha 3, coluna 1: esperava 'nome = valor', encontrou 'oops'",
        ),
        ("<!-- sem fim", "linha 1, coluna 1: comentário <!-- sem -->"),
    ];
    for (source, expected) in cases {
        let err = parse(source).expect_err(source);
        assert_eq!(err.to_string(), expected, "script: {source:?}");
    }
}

#[test]
fn wait_forms() {
    let script = parse(
        r#"
<wait seconds="5"/>
<wait until="Success rate is 100" timeout="120">
  <ssh as="p">ping 10.0.0.1</ssh>
</wait>
"#,
    )
    .unwrap();
    let Node::Wait(pause) = &script.nodes[0] else {
        panic!("{:?}", script.nodes[0]);
    };
    assert!(pause.body.is_empty());
    assert_eq!(pause.attrs["seconds"], "5");
    let Node::Wait(poll) = &script.nodes[1] else {
        panic!("{:?}", script.nodes[1]);
    };
    assert_eq!(poll.line, 3);
    assert_eq!(poll.attrs["until"], "Success rate is 100");
    assert_eq!(script.blocks().len(), 1, "blocks() entra no <wait>");

    for (bad, expected) in [
        ("<wait/>", "precisa de `seconds`"),
        (r#"<wait until="x"/>"#, "precisa de `seconds`"),
        (
            r#"<wait seconds="1" until="x"/>"#,
            "só vale em <wait> com blocos",
        ),
        ("<wait></wait>", "<wait> vazio"),
        (
            r#"<wait until="a" regex="b"><ssh>x</ssh></wait>"#,
            "não os dois",
        ),
        ("<wait><ssh>x</ssh>", "faltou fechar <wait>"),
    ] {
        let err = parse(bad).unwrap_err();
        assert!(err.message.contains(expected), "{bad}: {}", err.message);
    }
}
