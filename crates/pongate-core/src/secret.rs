use std::fmt;

use serde::{Deserialize, Serialize};

/// Pedaços de nome que indicam valor sensível. Variável, atributo ou
/// entrada de `<vars>` com um desses no nome tem o valor mascarado no
/// histórico, nos logs e nos erros.
const SECRET_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "senha",
    "secret",
    "segredo",
    "token",
    "community",
    "apikey",
    "api_key",
    "private_key",
    "chave_privada",
];

/// Senha dentro de uma URL (`mysql://usuario:senha@host/banco`), para
/// mascarar quando a URL vai escrita no script.
pub fn url_password(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    // A senha pode ter `@`: o host vem depois do último.
    let (userinfo, _) = authority.rsplit_once('@')?;
    let (_, password) = userinfo.split_once(':')?;
    (!password.is_empty()).then_some(password)
}

/// `true` para nomes como `password`, `senha_admin`, `snmpCommunity`,
/// `api_token` ou `pass` (sozinho ou no fim: `enable_pass`).
pub fn is_secret_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase().replace('-', "_");
    SECRET_WORDS.iter().any(|w| lower.contains(w)) || lower == "pass" || lower.ends_with("_pass")
}

#[cfg(test)]
mod url_tests {
    use super::*;

    #[test]
    fn password_inside_url() {
        assert_eq!(
            url_password("mysql://app:S3nha@10.0.0.5/inv"),
            Some("S3nha")
        );
        assert_eq!(url_password("mysql://app:a@b@h:3306/x"), Some("a@b"));
        assert_eq!(url_password("mysql://app@h/x"), None);
        assert_eq!(url_password("https://h/x?u=a:b@c"), None);
        assert_eq!(url_password("sem url"), None);
    }
}

/// Valor sensível (senha, community, chave).
///
/// `Debug` e `Display` nunca mostram o conteúdo, assim um segredo não vaza
/// em logs ou mensagens de erro por acidente. Para ler o valor real é
/// preciso chamar [`Secret::expose`] explicitamente.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Retorna o valor real. Use só no ponto exato onde ele é enviado.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_display_hide_the_value() {
        let secret = Secret::new("hunter2");
        assert_eq!(format!("{secret:?}"), "Secret(***)");
        assert_eq!(format!("{secret}"), "***");
        assert_eq!(secret.expose(), "hunter2");
    }
}
