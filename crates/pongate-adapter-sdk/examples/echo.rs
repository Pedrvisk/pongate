//! Minimal native worker. Reserve stdout for replies and do not print requests.

use std::io;

use pongate_adapter_sdk::v1::{Reply, ReplyOutput, VERSION, worker_loop};

fn main() -> io::Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    worker_loop(&mut input, &mut output, |request| {
        let Ok(request) = request else {
            return Reply::failure("invalid request");
        };
        if request.version == VERSION && request.tag == "echo" {
            Reply::success(ReplyOutput::raw(request.body.into_owned()))
        } else {
            Reply::failure("unsupported version or tag")
        }
    })
}
