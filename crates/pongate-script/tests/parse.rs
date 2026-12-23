use pongate_script::{BlockKind, Node, parse};

#[test]
fn full_example_snapshot() {
    let source = include_str!("../../../examples/vlan.pg");
    let script = parse(source).expect("example must be valid");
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
        panic!("expected <set>");
    };
    assert_eq!(set.var, "m");
    assert_eq!(set.attrs.get("from").map(String::as_str), Some("ver"));
}

#[test]
fn errors_have_line_and_column() {
    let cases = [
        ("<ssh>show version", "line 1, column 1: missing </ssh>"),
        (
            "\n\n  show version",
            "line 3, column 3: unexpected text outside a tag; put commands inside <ssh>, <telnet>, or another block",
        ),
        (
            "<if>\n</if>",
            "line 1, column 1: <if> requires the attribute 'cond'",
        ),
        (
            "<if cond=\"a\"><ssh>x</ssh></for>",
            "line 1, column 26: expected </if>, found </for>",
        ),
        ("</ssh>", "line 1, column 1: </ssh> has no opening tag"),
        (
            "<ssh as=ver>x</ssh>",
            "line 1, column 9: attribute value must be quoted",
        ),
        (
            "<ssh as=\"a\" as=\"b\">x</ssh>",
            "line 1, column 13: duplicate 'as' attribute",
        ),
        (
            "<set var=\"x\"></set>",
            "line 1, column 1: <set> must be self-closing: <set ... />",
        ),
        (
            "<else/>",
            "line 1, column 1: <else/> is only allowed inside <if>",
        ),
        (
            "<vars>\n a = 1\n oops\n</vars>",
            "line 3, column 1: expected 'name = value', found 'oops'",
        ),
        (
            "<!-- sem fim",
            "line 1, column 1: comment starts with <!-- but is missing -->",
        ),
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
    assert_eq!(script.blocks().len(), 1, "blocks() descends into <wait>");

    for (bad, expected) in [
        ("<wait/>", "requires `seconds`"),
        (r#"<wait until="x"/>"#, "requires `seconds`"),
        (
            r#"<wait seconds="1" until="x"/>"#,
            "requires a <wait> with a body",
        ),
        ("<wait></wait>", "empty <wait>"),
        (
            r#"<wait until="a" regex="b"><ssh>x</ssh></wait>"#,
            "not both",
        ),
        ("<wait><ssh>x</ssh>", "missing closing tag for <wait>"),
    ] {
        let err = parse(bad).unwrap_err();
        assert!(err.message.contains(expected), "{bad}: {}", err.message);
    }
}
