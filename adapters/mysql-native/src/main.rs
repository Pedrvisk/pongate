mod database;

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::process::ExitCode;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const VERSION: u32 = 1;
const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
struct Request {
    version: u32,
    session: u64,
    tag: String,
    body: String,
    attrs: BTreeMap<String, String>,
    config: BTreeMap<String, String>,
    db: Vec<String>,
    credential: Option<Credential>,
}

#[derive(Deserialize)]
struct Credential {
    username: Option<String>,
    password: String,
}

impl Request {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(String::as_str)
    }

    fn setting(&self, name: &str) -> Option<&str> {
        self.attr(name)
            .or_else(|| self.config.get(name).map(String::as_str))
            .filter(|value| !value.trim().is_empty())
    }
}

#[derive(Serialize)]
struct Output {
    raw: String,
    parsed: Value,
}

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Serialize)]
struct Reply {
    version: u32,
    #[serde(flatten)]
    result: ReplyBody,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ReplyBody {
    Output(Output),
    Error(&'static str),
}

fn read_frame(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    if input.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut header[1..])?;
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

fn write_reply(output: &mut impl Write, result: Result<Output>) -> io::Result<()> {
    let encode = |result| {
        serde_json::to_vec(&Reply {
            version: VERSION,
            result,
        })
    };
    let payload = encode(match result {
        Ok(output) => ReplyBody::Output(output),
        Err(error) => ReplyBody::Error(error),
    })?;
    let payload = if payload.len() > MAX_FRAME {
        encode(ReplyBody::Error("SQL response exceeds 16 MiB"))?
    } else {
        payload
    };
    output.write_all(&(payload.len() as u32).to_be_bytes())?;
    output.write_all(&payload)?;
    output.flush()
}

fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut pool = None;
    while let Some(bytes) = read_frame(&mut input)? {
        let reply = match serde_json::from_slice::<Request>(&bytes) {
            Ok(request) if request.version == VERSION && request.tag == "mysql" => {
                runtime.block_on(database::execute(request, &mut pool))
            }
            Ok(_) => Err("unsupported version or tag"),
            Err(_) => Err("invalid request"),
        };
        write_reply(&mut output, reply)?;
    }
    Ok(())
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
    use serde_json::json;

    fn frame(bytes: &[u8]) -> Vec<u8> {
        let mut result = (bytes.len() as u32).to_be_bytes().to_vec();
        result.extend(bytes);
        result
    }

    #[test]
    fn reply_output_and_oversized_frame_follow_wire_contract() {
        let mut output = Vec::new();
        write_reply(
            &mut output,
            Ok(Output {
                raw: "teste".into(),
                parsed: json!({"count": 1}),
            }),
        )
        .unwrap();
        write_reply(
            &mut output,
            Ok(Output {
                raw: "x".repeat(MAX_FRAME),
                parsed: Value::Null,
            }),
        )
        .unwrap();
        let mut input = output.as_slice();
        for expected in [
            json!({"version": 1,"output": {"raw": "teste", "parsed": {"count": 1}}}),
            json!({"version": 1,"error": "SQL response exceeds 16 MiB"}),
        ] {
            let bytes = read_frame(&mut input).unwrap().unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
        }
    }

    #[test]
    fn frames_are_bounded_and_replies_never_echo_request_errors() {
        let mut input = frame(br#"{"password":"sentinela","version":"sentinela"}"#);
        let request = json!({
            "version": 1, "session": 1, "tag": "mysql", "target": {"host": "device", "port": 22, "platform": "linux"},
            "vars": {}, "body": "SELECT 1", "attrs": {"url": "mysql://user:sentinela@denied/db"},
            "config": {}, "db": [], "credential": null
        });
        input.extend(frame(&serde_json::to_vec(&request).unwrap()));
        let mut output = Vec::new();
        serve(input.as_slice(), &mut output).unwrap();
        let mut reply = output.as_slice();
        for error in ["invalid request", "database not allowed for the adapter"] {
            let bytes = read_frame(&mut reply).unwrap().unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"version": 1, "error": error})
            );
        }
        assert!(read_frame(&mut reply).unwrap().is_none());
        assert!(read_frame(&mut ((MAX_FRAME + 1) as u32).to_be_bytes().as_slice()).is_err());
        assert!(read_frame(&mut [0, 0, 0, 2, b'x'].as_slice()).is_err());
    }
}
