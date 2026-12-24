mod database;

use std::io::{self, Read, Write};
use std::process::ExitCode;

use pongate_adapter_sdk::v1::{Reply, VERSION, worker_loop};
const MAX_FRAME: usize = 16 * 1024 * 1024;

type Result<T> = std::result::Result<T, &'static str>;

fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut pool = None;
    worker_loop(&mut input, &mut output, |request| {
        let result = match request {
            Ok(request) if request.version == VERSION && request.tag == "mysql" => {
                runtime.block_on(database::execute(request, &mut pool))
            }
            Ok(_) => Err("unsupported version or tag"),
            Err(_) => Err("invalid request"),
        };
        let reply = match result {
            Ok(output) => Reply::success(output),
            Err(error) => Reply::failure(error),
        };
        if pongate_adapter_sdk::v1::encode_frame(&reply).is_err() {
            Reply::failure("SQL response exceeds 16 MiB")
        } else {
            reply
        }
    })
}

fn main() -> ExitCode {
    if serve(io::stdin().lock(), io::stdout().lock()).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pongate_adapter_sdk::v1::{MAX_FRAME, ReplyOutput, encode_frame, read_frame};
    use serde_json::json;

    fn reply(output: ReplyOutput) -> Reply {
        Reply::success(output)
    }

    #[test]
    fn sdk_framing_and_oversized_reply_fallback_follow_wire_contract() {
        let mut bytes = encode_frame(&reply(ReplyOutput {
            raw: "test".into(),
            parsed: Some(json!({"count": 1})),
        }))
        .unwrap();
        let fallback = Reply::failure("SQL response exceeds 16 MiB");
        let oversized = reply(ReplyOutput::structured(
            "x".repeat(MAX_FRAME),
            serde_json::Value::Null,
        ));
        bytes.extend(encode_frame(&fallback).unwrap());
        assert!(encode_frame(&oversized).is_err());
        let mut input = bytes.as_slice();
        assert_eq!(
            read_frame::<Reply>(&mut input)
                .unwrap()
                .unwrap()
                .output
                .unwrap()
                .raw,
            "test"
        );
        assert_eq!(
            read_frame::<Reply>(&mut input)
                .unwrap()
                .unwrap()
                .error
                .as_deref(),
            Some("SQL response exceeds 16 MiB")
        );
        assert!(read_frame::<Reply>(&mut input).unwrap().is_none());
    }

    #[test]
    fn worker_hides_decode_errors_and_uses_shared_framing() {
        let input = vec![0, 0, 0, 1, b'{'];
        let mut output = Vec::new();
        serve(input.as_slice(), &mut output).unwrap();
        let mut reply = output.as_slice();
        assert_eq!(
            read_frame::<Reply>(&mut reply)
                .unwrap()
                .unwrap()
                .error
                .as_deref(),
            Some("invalid request")
        );
    }
}
