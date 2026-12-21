//! Núcleo do pongate: tipos de domínio, erros e a trait [`Transport`].
//!
//! Este crate não depende de nenhum outro crate do projeto. Todos os
//! transportes (SSH, Telnet, NETCONF, SNMP e os vindos de adapters)
//! implementam [`Transport`], e o engine só conversa com essa interface.

mod device;
mod error;
mod output;
mod secret;
mod transport;

pub use device::{Credential, CredentialKind, Device, SnmpV3Auth, Target};
pub use error::{Error, Result};
pub use output::{Output, OutputStatus};
pub use secret::{Secret, is_secret_name, url_password};
pub use transport::{BlockRequest, Transport, TxOptions, Vars, parse_duration};
