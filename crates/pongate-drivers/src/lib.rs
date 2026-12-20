//! Drivers de fabricante e sessão de CLI interativa do pongate.
//!
//! O ponto mais difícil de automatizar uma CLI é saber quando um comando
//! terminou. Cada [`Driver`] descreve, para um fabricante, o regex do prompt,
//! como desligar a paginação, como entrar nos modos enable/config e quais
//! mensagens são erro. A [`CliSession`] usa essas regras sobre qualquer fluxo
//! de bytes, então SSH e Telnet compartilham o mesmo código.

mod cli;
mod driver;

pub use cli::{BlockOptions, CliSession, Mode};
pub use driver::{Driver, DriverError, Drivers, Enable};
