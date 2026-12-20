//! Inventário de equipamentos e cofre de credenciais do pongate.
//!
//! - [`Inventory`]: equipamentos, grupos e credenciais guardados em SQLite.
//! - [`Vault`] e [`MasterKey`]: cifram os segredos das credenciais com
//!   AES-256-GCM. A chave mestra nunca vai para o banco; fica num arquivo
//!   separado ou numa variável de ambiente.
//! - [`InventoryFile`]: import/export em YAML (sem segredos), para versionar
//!   o inventário em git.
//!
//! Herança: um equipamento recebe as variáveis dos seus grupos (na ordem em
//! que os grupos aparecem, o último vence) e as próprias variáveis vencem
//! as dos grupos. A credencial é a do equipamento ou, se ele não tiver, a do
//! primeiro grupo que tiver uma. O tipo de dispositivo segue a mesma regra.

mod error;
mod kinds;
mod model;
mod selector;
mod store;
mod vault;

pub use error::{InventoryError, Result};
pub use kinds::{DeviceKind, KindSource, builtin_kinds};
pub use model::{CredentialInfo, DeviceEntry, Group, ImportSummary, InventoryFile, Resolved};
pub use selector::{Selector, glob};
pub use store::Inventory;
pub use vault::{MasterKey, Vault};
