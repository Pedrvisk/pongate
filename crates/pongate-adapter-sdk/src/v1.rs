//! Protocol v1: a four-byte big-endian payload length followed by UTF-8 JSON.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

pub const VERSION: u8 = 1;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Requests can borrow host data when encoding. Decoding owns all fields.
#[derive(Serialize, Deserialize)]
pub struct Request<'a> {
    pub version: u8,
    pub session: u64,
    pub tag: Cow<'a, str>,
    pub target: Target<'a>,
    pub body: Cow<'a, str>,
    pub attrs: Cow<'a, BTreeMap<String, String>>,
    pub vars: Cow<'a, Map<String, Value>>,
    pub config: Cow<'a, BTreeMap<String, String>>,
    pub db: Cow<'a, [String]>,
    pub credential: Option<Credential>,
}

#[derive(Serialize, Deserialize)]
pub struct Target<'a> {
    pub host: Cow<'a, str>,
    pub port: u16,
    pub platform: Cow<'a, str>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Credential {
    pub username: Option<String>,
    pub password: String,
}

#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<ReplyOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Reply {
    /// Require v1 and exactly one non-null result. Empty strings are valid.
    pub fn validate(&self) -> io::Result<()> {
        if self.version != VERSION || self.output.is_some() == self.error.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid native adapter reply",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub struct ReplyOutput {
    pub raw: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parsed: Option<Value>,
}

/// Encode a whole frame, enforcing the size limit during serialization.
pub fn encode_frame(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut frame = Frame(vec![0; 4]);
    serde_json::to_writer(&mut frame, message).map_err(|err| {
        io::Error::new(
            err.io_error_kind().unwrap_or(io::ErrorKind::InvalidData),
            "cannot encode native adapter frame",
        )
    })?;
    let len = u32::try_from(frame.0.len() - 4).map_err(io::Error::other)?;
    frame.0[..4].copy_from_slice(&len.to_be_bytes());
    Ok(frame.0)
}

struct Frame(Vec<u8>);

impl Write for Frame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > (MAX_FRAME + 4).saturating_sub(self.0.len()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Decode one frame. `None` means clean EOF before the next header.
pub fn read_frame<T: DeserializeOwned>(stream: &mut impl Read) -> io::Result<Option<T>> {
    let mut header = [0; 4];
    match stream.read_exact(&mut header[..1]) {
        Ok(()) => (),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    stream.read_exact(&mut header[1..])?;
    let mut payload = vec![0; payload_length(header)?];
    stream.read_exact(&mut payload)?;
    decode_payload(&payload).map(Some)
}

/// Async equivalent of [`read_frame`]. Discard the stream after cancellation.
#[cfg(feature = "tokio")]
pub async fn read_frame_async<T: DeserializeOwned>(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> io::Result<Option<T>> {
    use tokio::io::AsyncReadExt;

    let mut header = [0; 4];
    if stream.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    stream.read_exact(&mut header[1..]).await?;
    let mut payload = vec![0; payload_length(header)?];
    stream.read_exact(&mut payload).await?;
    decode_payload(&payload).map(Some)
}

fn payload_length(header: [u8; 4]) -> io::Result<usize> {
    let len = u32::from_be_bytes(header) as usize;
    if !(1..=MAX_FRAME).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid frame length",
        ));
    }
    Ok(len)
}

fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> io::Result<T> {
    // JSON errors may quote input that contains credentials.
    serde_json::from_slice(payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid native adapter JSON"))
}
