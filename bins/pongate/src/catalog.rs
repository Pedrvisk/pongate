//! Adapters oficiais que vêm junto com o binário (`pongate adapter
//! available` / `pongate adapter install <nome>`). O código de cada um fica
//! em `adapters/<nome>` e é copiado para `bins/pongate/catalog` por
//! `adapters/build-catalog.sh`.

use std::path::{Path, PathBuf};

use anyhow::Context;
use pongate_runner::pongate_adapter_host::Manifest;

/// Um adapter do catálogo: os arquivos como são instalados.
pub struct Entry {
    pub name: &'static str,
    files: &'static [(&'static str, &'static [u8])],
}

pub const CATALOG: &[Entry] = &[
    Entry {
        name: "datacom",
        files: &[
            (
                "pongate-adapter.toml",
                include_bytes!("../catalog/datacom/pongate-adapter.toml"),
            ),
            (
                "adapter.wasm",
                include_bytes!("../catalog/datacom/adapter.wasm"),
            ),
            (
                "drivers/datacom_dmos.toml",
                include_bytes!("../catalog/datacom/drivers/datacom_dmos.toml"),
            ),
        ],
    },
    Entry {
        name: "mysql",
        files: &[
            (
                "pongate-adapter.toml",
                include_bytes!("../catalog/mysql/pongate-adapter.toml"),
            ),
            (
                "adapter.wasm",
                include_bytes!("../catalog/mysql/adapter.wasm"),
            ),
        ],
    },
];

pub fn find(name: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.name == name)
}

impl Entry {
    pub fn manifest(&self) -> anyhow::Result<Manifest> {
        let (_, bytes) = self
            .files
            .iter()
            .find(|(path, _)| *path == "pongate-adapter.toml")
            .context("catálogo sem manifesto")?;
        let text = std::str::from_utf8(bytes).context("manifesto do catálogo")?;
        Ok(Manifest::parse(text)?)
    }

    /// Escreve os arquivos numa pasta nova dentro de `parent` e devolve o
    /// caminho (para instalar como uma pasta comum).
    pub fn extract(&self, parent: &Path) -> anyhow::Result<PathBuf> {
        let dir = parent.join(format!(".catalogo-{}", self.name));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, bytes) in self.files {
            let target = dir.join(path);
            if let Some(folder) = target.parent() {
                std::fs::create_dir_all(folder)
                    .with_context(|| format!("não consegui criar {}", folder.display()))?;
            }
            std::fs::write(&target, bytes)
                .with_context(|| format!("não consegui gravar {}", target.display()))?;
        }
        Ok(dir)
    }
}
