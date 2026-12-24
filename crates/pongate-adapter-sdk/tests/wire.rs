#![allow(clippy::unwrap_used)]

use std::borrow::Cow;
use std::io;

use pongate_adapter_sdk::v1::{
    Credential, MAX_FRAME, Reply, Request, Target, VERSION, encode_frame, read_frame, worker_loop,
};
use serde_json::{Value, json};

#[test]
fn native_request_keeps_every_v1_field() {
    let mut request = Request {
        version: VERSION,
        session: u64::MAX,
        tag: "datacom".into(),
        target: Target {
            host: "olt.example".into(),
            port: 0,
            platform: "".into(),
        },
        body: "".into(),
        attrs: Cow::Owned([("from".into(), "previous.onu".into())].into()),
        vars: Cow::Owned(
            [(
                "previous".into(),
                json!({"onu": {"raw": "Serial Number : DACM1"}}),
            )]
            .into_iter()
            .collect(),
        ),
        config: Cow::default(),
        db: Cow::Borrowed(&[]),
        net: Cow::Borrowed(&[]),
        credential: None,
    };
    let mut expected = json!({
        "version": 1, "session": u64::MAX, "tag": "datacom",
        "target": {"host": "olt.example", "port": 0, "platform": ""},
        "body": "", "attrs": {"from": "previous.onu"},
        "vars": {"previous": {"onu": {"raw": "Serial Number : DACM1"}}},
        "config": {}, "db": [], "net": [], "credential": null
    });
    assert_eq!(
        read_frame::<Value>(&mut encode_frame(&request).unwrap().as_slice()).unwrap(),
        Some(expected.clone())
    );

    request.credential = Some(Credential {
        username: None,
        password: String::new(),
    });
    expected["credential"] = json!({"username": null, "password": ""});
    assert_eq!(serde_json::to_value(&request).unwrap(), expected);
    let decoded: Request<'_> = serde_json::from_value(expected.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), expected);
    expected.as_object_mut().unwrap().remove("credential");
    assert!(
        serde_json::from_value::<Request<'_>>(expected)
            .unwrap()
            .credential
            .is_none()
    );
}

#[test]
fn datacom_replies_keep_v1_shape() {
    for (json, raw, parsed, error) in [
        (
            json!({"version": 1, "output": {"raw": "ONU DACM1", "parsed": {"serial_number": "DACM1"}}}),
            Some("ONU DACM1"),
            Some(json!({"serial_number": "DACM1"})),
            None,
        ),
        (
            json!({"version": 1, "output": {"raw": ""}}),
            Some(""),
            None,
            None,
        ),
        (json!({"version": 1, "error": ""}), None, None, Some("")),
    ] {
        let reply: Reply = read_frame(&mut encode_frame(&json).unwrap().as_slice())
            .unwrap()
            .unwrap();
        assert!(reply.validate().is_ok());
        assert_eq!(reply.error.as_deref(), error);
        assert_eq!(reply.output.as_ref().map(|output| output.raw.as_str()), raw);
        assert_eq!(
            reply
                .output
                .as_ref()
                .and_then(|output| output.parsed.as_ref()),
            parsed.as_ref()
        );
        assert_eq!(serde_json::to_value(reply).unwrap(), json);
    }
}

#[test]
fn framing_boundary_and_truncation() {
    let exact = "x".repeat(MAX_FRAME - 2);
    let frame = encode_frame(&exact).unwrap();
    assert_eq!(frame[..4], (MAX_FRAME as u32).to_be_bytes());
    assert_eq!(
        read_frame::<String>(&mut frame.as_slice()).unwrap(),
        Some(exact)
    );
    assert_eq!(
        encode_frame(&"x".repeat(MAX_FRAME - 1)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    for (mut frame, kind) in [
        (&[0, 0][..], io::ErrorKind::UnexpectedEof),
        (&[0, 0, 0, 2, b'x'], io::ErrorKind::UnexpectedEof),
        (&[0, 0, 0, 0], io::ErrorKind::InvalidData),
        (&[0, 0, 0, 1, b'{'], io::ErrorKind::InvalidData),
        (&u32::MAX.to_be_bytes(), io::ErrorKind::InvalidData),
    ] {
        assert_eq!(read_frame::<Value>(&mut frame).unwrap_err().kind(), kind);
    }

    let mut frames = encode_frame(&0).unwrap();
    frames.extend(encode_frame(&1).unwrap());
    let mut stream = frames.as_slice();
    for expected in [Some(0), Some(1), None] {
        assert_eq!(read_frame::<u8>(&mut stream).unwrap(), expected);
    }
}

#[test]
fn worker_loop_uses_bounded_framing_and_hides_json_errors() {
    let mut input = encode_frame(&Request {
        version: VERSION,
        session: 1,
        tag: "echo".into(),
        target: Target {
            host: "h".into(),
            port: 1,
            platform: "p".into(),
        },
        body: "x".into(),
        attrs: Cow::default(),
        vars: Cow::default(),
        config: Cow::default(),
        db: Cow::default(),
        net: Cow::default(),
        credential: None,
    })
    .unwrap();
    input.extend_from_slice(&[0, 0, 0, 1, b'{']);
    let mut output = Vec::new();
    worker_loop(&mut input.as_slice(), &mut output, |request| {
        let error = request.err();
        Reply {
            version: VERSION,
            output: None,
            error: Some(if error.is_some() {
                "invalid request".into()
            } else {
                "accepted".into()
            }),
        }
    })
    .unwrap();
    let mut replies = output.as_slice();
    for expected in [Some("accepted"), Some("invalid request")] {
        assert_eq!(
            read_frame::<Reply>(&mut replies)
                .unwrap()
                .unwrap()
                .error
                .as_deref(),
            expected
        );
    }
    assert!(read_frame::<Reply>(&mut replies).unwrap().is_none());

    let oversized = u32::MAX.to_be_bytes();
    assert_eq!(
        worker_loop(
            &mut oversized.as_slice(),
            &mut Vec::new(),
            |_| unreachable!()
        )
        .unwrap_err()
        .kind(),
        io::ErrorKind::InvalidData
    );
}
