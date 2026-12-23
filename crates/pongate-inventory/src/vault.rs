use std::fmt;
use std::io::Write;
use std::path::Path;

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use zeroize::Zeroizing;

use crate::{InventoryError, Result};

/// Versão do formato dos dados cifrados (primeiro byte).
const FORMAT_V1: u8 = 1;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// Chave mestra de 256 bits. É zerada da memória quando sai de escopo e
/// nunca aparece em `Debug`.
#[derive(Clone)]
pub struct MasterKey(Zeroizing<[u8; KEY_LEN]>);

impl MasterKey {
    /// Gera uma chave nova com o gerador do sistema operacional.
    pub fn generate() -> Self {
        let key = Aes256Gcm::generate_key(OsRng);
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        bytes.copy_from_slice(&key);
        Self(bytes)
    }

    /// Lê a chave em base64 (o mesmo formato do arquivo e da variável
    /// `PONGATE_MASTER_KEY`).
    pub fn from_base64(text: &str) -> Result<Self> {
        let decoded = Zeroizing::new(
            BASE64
                .decode(text.trim())
                .map_err(|_| InventoryError::InvalidKey("not valid base64".to_owned()))?,
        );
        if decoded.len() != KEY_LEN {
            return Err(InventoryError::InvalidKey(format!(
                "got {} bytes, expected {KEY_LEN}",
                decoded.len()
            )));
        }
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        bytes.copy_from_slice(&decoded);
        Ok(Self(bytes))
    }

    pub fn to_base64(&self) -> Zeroizing<String> {
        Zeroizing::new(BASE64.encode(self.0.as_slice()))
    }

    /// Lê a chave de um arquivo criado por [`MasterKey::write_new`].
    pub fn load(path: &Path) -> Result<Self> {
        let text = Zeroizing::new(std::fs::read_to_string(path)?);
        Self::from_base64(&text)
    }

    /// Grava a chave num arquivo novo (falha se ele já existir, para nunca
    /// sobrescrever uma chave em uso). No Unix o arquivo fica com
    /// permissão 0600.
    pub fn write_new(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        file.write_all(self.to_base64().as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        Ok(())
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(***)")
    }
}

/// Cifra e decifra segredos com AES-256-GCM.
///
/// Cada valor cifrado leva um nonce aleatório próprio e é amarrado a um
/// contexto (`aad`, ex.: o nome da credencial). Assim um segredo copiado
/// para outro registro no banco não decifra.
pub struct Vault {
    cipher: Aes256Gcm,
}

impl Vault {
    pub fn new(key: &MasterKey) -> Self {
        Self {
            cipher: Aes256Gcm::new(key.0.as_slice().into()),
        }
    }

    /// `versão || nonce || texto cifrado + tag`.
    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| InventoryError::Corrupt("cifragem".to_owned()))?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
        out.push(FORMAT_V1);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Decifra o que [`Vault::seal`] produziu com o mesmo `aad`. Chave
    /// errada, contexto errado ou dado adulterado viram
    /// [`InventoryError::WrongKey`].
    pub fn open(&self, aad: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let Some((&version, rest)) = sealed.split_first() else {
            return Err(InventoryError::Corrupt(
                "encrypted value is empty".to_owned(),
            ));
        };
        if version != FORMAT_V1 || rest.len() < NONCE_LEN {
            return Err(InventoryError::Corrupt(format!(
                "encrypted value (format {version})"
            )));
        }
        let (nonce, ciphertext) = rest.split_at(NONCE_LEN);
        self.cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| InventoryError::WrongKey)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open() {
        let vault = Vault::new(&MasterKey::generate());
        let sealed = vault.seal(b"cred:a", b"hunter2").unwrap();
        assert!(!sealed.windows(7).any(|w| w == b"hunter2"));
        assert_eq!(
            vault.open(b"cred:a", &sealed).unwrap().as_slice(),
            b"hunter2"
        );
        // Mesmo texto, nonce diferente.
        assert_ne!(sealed, vault.seal(b"cred:a", b"hunter2").unwrap());
    }

    #[test]
    fn wrong_key_context_or_tampering_fail() {
        let vault = Vault::new(&MasterKey::generate());
        let mut sealed = vault.seal(b"cred:a", b"hunter2").unwrap();
        let other = Vault::new(&MasterKey::generate());
        assert!(matches!(
            other.open(b"cred:a", &sealed),
            Err(InventoryError::WrongKey)
        ));
        assert!(matches!(
            vault.open(b"cred:b", &sealed),
            Err(InventoryError::WrongKey)
        ));
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert!(vault.open(b"cred:a", &sealed).is_err());
        assert!(vault.open(b"cred:a", &[]).is_err());
    }

    #[test]
    fn key_base64_and_file() {
        let key = MasterKey::generate();
        let again = MasterKey::from_base64(&key.to_base64()).unwrap();
        assert_eq!(key.0.as_slice(), again.0.as_slice());
        assert_eq!(format!("{key:?}"), "MasterKey(***)");
        assert!(MasterKey::from_base64("abc").is_err());
        assert!(MasterKey::from_base64("não é base64!").is_err());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("master.key");
        key.write_new(&path).unwrap();
        assert!(key.write_new(&path).is_err(), "must not overwrite");
        let loaded = MasterKey::load(&path).unwrap();
        assert_eq!(key.0.as_slice(), loaded.0.as_slice());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
