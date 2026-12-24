//! Minimal native worker. Reserve stdout for replies and do not print requests.

use std::io::{self, Write};

use pongate_adapter_sdk::v1::{Reply, ReplyOutput, Request, VERSION, encode_frame, read_frame};

fn main() -> io::Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    while let Some(request) = read_frame::<Request<'_>>(&mut input)? {
        let mut reply = Reply {
            version: VERSION,
            output: None,
            error: None,
        };
        if request.version == VERSION && request.tag == "echo" {
            reply.output = Some(ReplyOutput {
                raw: request.body.into_owned(),
                parsed: None,
            });
        } else {
            reply.error = Some("unsupported version or tag".into());
        }
        output.write_all(&encode_frame(&reply)?)?;
        output.flush()?;
    }
    Ok(())
}
