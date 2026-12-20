//! Delimitação das mensagens NETCONF sobre SSH (RFC 6242).
//!
//! - NETCONF 1.0: cada mensagem termina em `]]>]]>`.
//! - NETCONF 1.1: *chunked framing*, `\n#<tamanho>\n<dados>` repetido e
//!   `\n##\n` no fim. Passa a valer depois do `<hello>` quando os dois lados
//!   anunciam `urn:ietf:params:netconf:base:1.1`.

use pongate_core::{Error, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const END_OF_MESSAGE: &[u8] = b"]]>]]>";
/// Limite de uma mensagem recebida (uma config muito grande ainda cabe).
const MAX_MESSAGE: usize = 256 * 1024 * 1024;

/// Lê e escreve mensagens NETCONF inteiras sobre um fluxo de bytes.
pub(crate) struct Framer<S> {
    stream: S,
    buf: Vec<u8>,
    chunked: bool,
}

impl<S> Framer<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    pub(crate) fn new(stream: S) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            chunked: false,
        }
    }

    /// Passa para o framing do NETCONF 1.1.
    pub(crate) fn use_chunked(&mut self) {
        self.chunked = true;
    }

    pub(crate) fn is_chunked(&self) -> bool {
        self.chunked
    }

    pub(crate) async fn send(&mut self, message: &str) -> Result<()> {
        let mut data = Vec::with_capacity(message.len() + 32);
        if self.chunked {
            if !message.is_empty() {
                data.extend_from_slice(format!("\n#{}\n", message.len()).as_bytes());
                data.extend_from_slice(message.as_bytes());
            }
            data.extend_from_slice(b"\n##\n");
        } else {
            data.extend_from_slice(message.as_bytes());
            data.extend_from_slice(END_OF_MESSAGE);
        }
        self.stream.write_all(&data).await?;
        self.stream.flush().await?;
        Ok(())
    }

    pub(crate) async fn recv(&mut self) -> Result<String> {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let parsed = if self.chunked {
                parse_chunked(&self.buf)?
            } else {
                parse_eom(&self.buf)
            };
            if let Some((message, used)) = parsed {
                self.buf.drain(..used);
                return String::from_utf8(message)
                    .map_err(|_| Error::Other("resposta NETCONF não é UTF-8".to_owned()));
            }
            if self.buf.len() > MAX_MESSAGE {
                return Err(Error::Other(
                    "resposta NETCONF maior que o limite de 256 MiB".to_owned(),
                ));
            }
            let n = self.stream.read(&mut chunk).await?;
            if n == 0 {
                return Err(Error::Other(
                    "o equipamento fechou a sessão NETCONF".to_owned(),
                ));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    pub(crate) fn into_inner(self) -> S {
        self.stream
    }
}

/// Mensagem 1.0: tudo até `]]>]]>`.
fn parse_eom(buf: &[u8]) -> Option<(Vec<u8>, usize)> {
    let pos = buf
        .windows(END_OF_MESSAGE.len())
        .position(|w| w == END_OF_MESSAGE)?;
    Some((buf[..pos].to_vec(), pos + END_OF_MESSAGE.len()))
}

/// Mensagem 1.1. `Ok(None)` quando ainda faltam bytes.
fn parse_chunked(buf: &[u8]) -> Result<Option<(Vec<u8>, usize)>> {
    let invalid = |why: &str| Error::Other(format!("framing NETCONF 1.1 inválido: {why}"));
    let mut message = Vec::new();
    let mut pos = 0;
    loop {
        // Tolera espaços e quebras extras entre os pedaços.
        while pos < buf.len() && matches!(buf[pos], b'\n' | b'\r' | b' ' | b'\t') {
            pos += 1;
        }
        if pos >= buf.len() {
            return Ok(None);
        }
        if buf[pos] != b'#' {
            return Err(invalid("esperava `#`"));
        }
        pos += 1;
        match buf.get(pos) {
            None => return Ok(None),
            Some(b'#') => {
                return match buf.get(pos + 1) {
                    None => Ok(None),
                    Some(b'\n') => Ok(Some((message, pos + 2))),
                    Some(_) => Err(invalid("fim de mensagem sem `\\n`")),
                };
            }
            Some(_) => {}
        }
        let digits = buf[pos..].iter().take_while(|b| b.is_ascii_digit()).count();
        if pos + digits >= buf.len() {
            return Ok(None);
        }
        if digits == 0 || digits > 10 || buf[pos + digits] != b'\n' {
            return Err(invalid("tamanho do pedaço"));
        }
        let size: usize = std::str::from_utf8(&buf[pos..pos + digits])
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|&n| n > 0 && n <= MAX_MESSAGE)
            .ok_or_else(|| invalid("tamanho do pedaço"))?;
        pos += digits + 1;
        if buf.len() < pos + size {
            return Ok(None);
        }
        message.extend_from_slice(&buf[pos..pos + size]);
        pos += size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_of_message() {
        assert_eq!(parse_eom(b"<a/>]]>]]>rest"), Some((b"<a/>".to_vec(), 10)));
        assert_eq!(parse_eom(b"<a/>]]>"), None);
    }

    #[test]
    fn chunked_messages() {
        let data = b"\n#4\n<rpc\n#17\n message-id=\"1\"/>\n##\nnext";
        let (msg, used) = parse_chunked(data).unwrap().unwrap();
        assert_eq!(msg, b"<rpc message-id=\"1\"/>");
        assert_eq!(&data[used..], b"next");
        // Incompleto em vários pontos.
        for cut in [1, 3, 6, 20, data.len() - 6] {
            assert!(parse_chunked(&data[..cut]).unwrap().is_none(), "{cut}");
        }
        assert!(parse_chunked(b"\nX4\n").is_err());
        assert!(parse_chunked(b"\n#0\n").is_err());
    }

    #[tokio::test]
    async fn round_trip_both_framings() {
        let (a, b) = tokio::io::duplex(1024);
        let (mut client, mut server) = (Framer::new(a), Framer::new(b));
        client.send("<hello/>").await.unwrap();
        assert_eq!(server.recv().await.unwrap(), "<hello/>");
        client.use_chunked();
        server.use_chunked();
        client.send("<rpc>ção</rpc>").await.unwrap();
        assert_eq!(server.recv().await.unwrap(), "<rpc>ção</rpc>");
        assert!(client.is_chunked());
        drop(client.into_inner());
    }
}
