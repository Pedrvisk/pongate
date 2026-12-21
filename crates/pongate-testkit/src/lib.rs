//! Equipamentos e servidores falsos para testar o pongate sem hardware.
//!
//! - [`FakeCisco`]: emulador de CLI Cisco IOS (máquina de estados pura).
//! - [`duplex_cisco`]: o emulador atrás de um `tokio::io::duplex`.
//! - [`FakeSshServer`]: servidor SSH local que atende como o emulador e,
//!   no subsistema `netconf`, como um servidor NETCONF com datastores
//!   `running` e `candidate`.
//! - [`FakeSnmpAgent`]: agente SNMP v1/v2c local com uma MIB-2 pequena.
//! - [`FakeTelnetServer`]: servidor Telnet local (negociação + login) que
//!   atende como o emulador.
//! - [`MockProtocol`]: transporte programável, sem rede, que registra tudo
//!   e confere o contrato do `Transport` (para testar o engine).

mod cisco;
mod dmos;
mod mock;
mod netconf;
mod snmp;
mod ssh;
mod telnet;

pub use cisco::{CiscoOptions, FakeCisco};
pub use dmos::{DmosOptions, FakeDmos};
pub use mock::{Call, MockEvent, MockLog, MockProtocol, Reply};
pub use netconf::NetconfOptions;
pub use snmp::{FakeSnmpAgent, SnmpAgentOptions};
pub use ssh::{FakeSshServer, SshServerOptions};
pub use telnet::{FakeTelnetServer, Negotiated, TelnetServerOptions};

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

/// Liga um [`FakeCisco`] a uma ponta de um `duplex` e devolve a outra ponta,
/// junto com o log de comandos recebidos.
pub fn duplex_cisco(
    opts: CiscoOptions,
) -> (DuplexStream, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let (client, mut server) = tokio::io::duplex(64 * 1024);
    let mut device = FakeCisco::new(opts);
    let log = device.log();
    tokio::spawn(async move {
        if server.write_all(&device.greeting()).await.is_err() {
            return;
        }
        let mut buf = [0u8; 1024];
        loop {
            match server.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let out = device.feed(&buf[..n]);
                    if server.write_all(&out).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    (client, log)
}

/// Gera uma chave Ed25519 para login por chave nos testes. Devolve a chave
/// privada em formato OpenSSH e a pública correspondente.
pub fn client_key() -> (String, russh::keys::PublicKey) {
    use russh::keys::ssh_key::LineEnding;
    use russh::keys::{Algorithm, PrivateKey};

    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
        .unwrap_or_else(|e| panic!("não consegui gerar a chave: {e}"));
    let pem = key
        .to_openssh(LineEnding::LF)
        .unwrap_or_else(|e| panic!("não consegui serializar a chave: {e}"));
    (pem.to_string(), key.public_key().clone())
}
