//! Catálogo oficial de adapters nativos e componentes embutidos no binário.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, ensure};
use pongate_runner::pongate_adapter_host::Manifest;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::http::{Response, Uri, header};

const INDEX_URL: &str =
    "https://raw.githubusercontent.com/Pedrvisk/pongate-adapters/main/catalog-v1.json";
const MANIFEST_FILE: &str = "pongate-adapter.toml";
const MAX_INDEX_SIZE: u64 = 1024 * 1024;
const MAX_MANIFEST_SIZE: u64 = 64 * 1024;
const MAX_EXECUTABLE_SIZE: u64 = 64 * 1024 * 1024;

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
            .find(|(path, _)| *path == MANIFEST_FILE)
            .context("bundled catalog entry has no manifest")?;
        let text = std::str::from_utf8(bytes).context("invalid bundled manifest encoding")?;
        Ok(Manifest::parse(text)?)
    }

    pub fn extract(&self) -> anyhow::Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        for (path, bytes) in self.files {
            let target = dir.path().join(path);
            if let Some(folder) = target.parent() {
                std::fs::create_dir_all(folder)
                    .with_context(|| format!("could not create {}", folder.display()))?;
            }
            std::fs::write(&target, bytes)
                .with_context(|| format!("could not write {}", target.display()))?;
        }
        Ok(dir)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u32,
    entries: Vec<IndexedEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexedEntry {
    name: String,
    repository: String,
    release: String,
    #[serde(deserialize_with = "unique_targets")]
    targets: BTreeMap<String, Target>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    manifest: Asset,
    executable: Asset,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    file: String,
    size: u64,
    sha256: String,
}

pub struct RemoteEntry {
    name: String,
    release_url: String,
    target: Target,
}

/// Busca o adapter oficial para o alvo deste binário. Falhas não viram ausência.
pub fn resolve_remote(name: &str) -> anyhow::Result<Option<RemoteEntry>> {
    if !adapter_name(name) {
        return Ok(None);
    }
    let response = client()
        .get(INDEX_URL)
        .call()
        .context("could not download the official adapter catalog")?;
    Ok(read_index(response)?
        .and_then(|index| current_target().and_then(|target| index.resolve(name, &target))))
}

fn read_index(mut response: Response<ureq::Body>) -> anyhow::Result<Option<Index>> {
    if response.status() == 404 {
        return Ok(None);
    }
    check_status(&response)?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_INDEX_SIZE + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_INDEX_SIZE,
        "official catalog exceeds the size limit"
    );
    Index::parse(&bytes).map(Some)
}

impl RemoteEntry {
    pub fn origin(&self) -> &str {
        &self.release_url
    }
    /// Baixa, verifica e guarda o pacote até o `TempDir` sair de escopo.
    pub fn stage(&self, parent: &Path) -> anyhow::Result<tempfile::TempDir> {
        let agent = client();
        let mut manifest = Vec::new();
        self.download(&agent, &self.target.manifest, &mut manifest)?;
        let executable = native_filename(&manifest, &self.name, cfg!(windows))?;

        let mut builder = tempfile::Builder::new();
        builder.prefix(".catalogo-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder
            .tempdir_in(parent)
            .context("could not create a staging directory for the adapter")?;
        std::fs::write(dir.path().join(MANIFEST_FILE), &manifest)?;
        let mut file = std::fs::File::create_new(dir.path().join(executable))?;
        self.download(&agent, &self.target.executable, &mut file)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(dir)
    }

    fn download(&self, agent: &ureq::Agent, asset: &Asset, out: impl Write) -> anyhow::Result<()> {
        let mut url = format!("{}/{}", self.release_url, asset.file).parse::<Uri>()?;
        // O GitHub redireciona assets a um domínio próprio com URL de duração limitada.
        for _ in 0..=3 {
            let mut response = agent
                .get(url)
                .call()
                .context("could not download the release asset")?;
            if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                url = redirect_url(&response)?;
                continue;
            }
            check_status(&response)?;
            return verify_asset(response.body_mut().as_reader(), out, asset)
                .with_context(|| format!("could not verify asset {}", asset.file));
        }
        anyhow::bail!("too many redirects for the release asset")
    }
}

impl Index {
    fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let index: Self = serde_json::from_slice(bytes).context("invalid official catalog")?;
        ensure!(index.version == 1, "unsupported official catalog version");
        let mut names = BTreeSet::new();
        for entry in &index.entries {
            ensure!(
                adapter_name(&entry.name),
                "invalid adapter name in the catalog"
            );
            ensure!(
                names.insert(&entry.name),
                "duplicate adapter name in the catalog"
            );
            ensure!(
                entry
                    .repository
                    .split_once('/')
                    .is_some_and(|(owner, repo)| { component(owner) && component(repo) })
                    && component(&entry.release),
                "invalid repository or release tag in the catalog"
            );
            for (target, files) in &entry.targets {
                ensure!(component(target), "invalid target in the catalog");
                ensure!(
                    files.manifest.file != files.executable.file,
                    "duplicate asset names in the catalog"
                );
                files.manifest.validate(MAX_MANIFEST_SIZE)?;
                files.executable.validate(MAX_EXECUTABLE_SIZE)?;
            }
        }
        Ok(index)
    }

    fn resolve(self, name: &str, platform: &str) -> Option<RemoteEntry> {
        let mut entry = self.entries.into_iter().find(|entry| entry.name == name)?;
        let target = entry.targets.remove(platform)?;
        Some(RemoteEntry {
            name: entry.name,
            release_url: format!(
                "https://github.com/{}/releases/download/{}",
                entry.repository, entry.release
            ),
            target,
        })
    }
}

fn unique_targets<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Target>, D::Error> {
    struct TargetsVisitor;
    impl<'de> serde::de::Visitor<'de> for TargetsVisitor {
        type Value = BTreeMap<String, Target>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("unique targets")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut targets = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if targets.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate target in the catalog"));
                }
            }
            Ok(targets)
        }
    }
    deserializer.deserialize_map(TargetsVisitor)
}

impl Asset {
    fn validate(&self, max_size: u64) -> anyhow::Result<()> {
        ensure!(component(&self.file), "invalid asset name in the catalog");
        ensure!(
            (1..=max_size).contains(&self.size),
            "invalid asset size in the catalog"
        );
        ensure!(
            self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid SHA-256 in the catalog"
        );
        Ok(())
    }
}

fn component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn adapter_name(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn current_target() -> Option<String> {
    let arch = std::env::consts::ARCH;
    if !matches!(arch, "x86_64" | "aarch64") {
        return None;
    }
    let suffix = match std::env::consts::OS {
        "linux" if cfg!(target_env = "gnu") => "unknown-linux-gnu",
        "linux" if cfg!(target_env = "musl") => "unknown-linux-musl",
        "macos" => "apple-darwin",
        "windows" if cfg!(target_env = "msvc") => "pc-windows-msvc",
        "windows" if cfg!(all(target_env = "gnu", target_abi = "llvm")) => "pc-windows-gnullvm",
        "windows" if cfg!(all(target_env = "gnu", target_abi = "")) => "pc-windows-gnu",
        _ => return None,
    };
    Some(format!("{arch}-{suffix}"))
}

fn client() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
        .build();
    ureq::Agent::config_builder()
        .https_only(true)
        .tls_config(tls)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .new_agent()
}

fn check_status(response: &Response<ureq::Body>) -> anyhow::Result<()> {
    ensure!(
        response.status() == 200,
        "unexpected HTTP {} response from GitHub",
        response.status()
    );
    Ok(())
}

fn redirect_url(response: &Response<ureq::Body>) -> anyhow::Result<Uri> {
    let url: Uri = response
        .headers()
        .get(header::LOCATION)
        .context("redirect has no destination")?
        .to_str()?
        .parse()
        .context("invalid redirect destination")?;
    ensure!(
        url.scheme_str() == Some("https")
            && matches!(
                url.authority().map(|a| a.as_str()),
                Some(
                    "github.com"
                        | "release-assets.githubusercontent.com"
                        | "objects.githubusercontent.com"
                )
            ),
        "redirect destination is not an approved GitHub host"
    );
    Ok(url)
}

fn verify_asset(reader: impl Read, mut out: impl Write, asset: &Asset) -> anyhow::Result<()> {
    let mut reader = reader.take(asset.size + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    let mut size = 0;
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(size <= asset.size, "asset exceeds the expected size");
        hash.update(&buffer[..n]);
        out.write_all(&buffer[..n])?;
    }
    ensure!(size == asset.size, "asset is smaller than expected");
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    ensure!(
        digest.eq_ignore_ascii_case(&asset.sha256),
        "SHA-256 mismatch"
    );
    Ok(())
}

fn native_filename(bytes: &[u8], name: &str, windows: bool) -> anyhow::Result<String> {
    let manifest =
        Manifest::parse(std::str::from_utf8(bytes).context("remote manifest is not UTF-8")?)?;
    ensure!(
        manifest.adapter.name == name,
        "remote manifest name does not match the catalog"
    );
    ensure!(
        manifest.provides.drivers.is_empty(),
        "catalog v1 does not install driver files"
    );
    let executable = manifest
        .adapter
        .native
        .context("remote manifest does not declare a native executable")?;
    ensure!(component(&executable), "invalid native executable name");
    ensure!(
        !windows || executable.to_ascii_lowercase().ends_with(".exe"),
        "Windows native executable must end with .exe"
    );
    Ok(executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLATFORM: &str = "x86_64-pc-windows-msvc";
    const DIGEST: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const MANIFEST: &str = "[adapter]\nname = \"mysql\"\nversion = \"1.0.0\"\n";
    const TAGS: &str = "[provides]\ntags = [\"mysql\"]\n";

    fn index() -> serde_json::Value {
        serde_json::json!({
            "version": 1,
            "entries": [{
                "name": "mysql",
                "repository": "ReviewedOwner/mysql-native",
                "release": "v1.0.0",
                "targets": {(PLATFORM): {
                    "manifest": {"file": "manifest-windows.toml", "size": 3, "sha256": DIGEST},
                    "executable": {"file": "mysql-windows.exe", "size": 3, "sha256": DIGEST}
                }}
            }]
        })
    }

    #[test]
    fn catalog_resolves_exact_target_and_reviewed_repository() {
        let json = index().to_string();
        let read = || Index::parse(json.as_bytes()).unwrap();
        assert!(read().resolve("outro", PLATFORM).is_none());
        assert!(read().resolve("mysql", "aarch64-pc-windows-msvc").is_none());
        let entry = read().resolve("mysql", PLATFORM).unwrap();
        assert_eq!(
            entry.release_url,
            "https://github.com/ReviewedOwner/mysql-native/releases/download/v1.0.0"
        );
        assert_eq!(entry.target.executable.file, "mysql-windows.exe");
    }

    #[test]
    fn catalog_rejects_unknown_versions_unsafe_assets_and_duplicate_targets() {
        let mut json = index();
        json["version"] = 2.into();
        assert!(Index::parse(json.to_string().as_bytes()).is_err());
        for (field, value) in [
            ("file", "../escape.exe".into()),
            ("file", "asset%2fescape.exe".into()),
            ("size", (MAX_MANIFEST_SIZE + 1).into()),
            ("sha256", "x".into()),
        ] {
            let mut json = index();
            json["entries"][0]["targets"][PLATFORM]["manifest"][field] = value;
            assert!(Index::parse(json.to_string().as_bytes()).is_err());
        }
        let targets = index()["entries"][0]["targets"].to_string();
        let properties = &targets[1..targets.len() - 1];
        let duplicate = format!("{{{properties},{properties}}}");
        let json = index().to_string().replace(&targets, &duplicate);
        assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok());
        assert!(Index::parse(json.as_bytes()).is_err());
    }

    #[test]
    fn verified_assets_require_exact_size_and_sha256() {
        let asset = Asset {
            file: "asset".into(),
            size: 3,
            sha256: DIGEST.into(),
        };
        let mut output = Vec::new();
        verify_asset(b"abc".as_slice(), &mut output, &asset).unwrap();
        assert_eq!(output, b"abc");
        for bad in [b"ab".as_slice(), b"abcd", b"abd"] {
            assert!(verify_asset(bad, std::io::sink(), &asset).is_err());
        }
    }

    #[test]
    fn remote_manifest_must_match_native_adapter() {
        let read = |filename: &str, name: &str, windows| {
            native_filename(
                format!("{MANIFEST}native = {filename:?}\n{TAGS}").as_bytes(),
                name,
                windows,
            )
        };
        assert_eq!(read("mysqld.exe", "mysql", true).unwrap(), "mysqld.exe");
        assert!(read("mysqld.exe", "outro", true).is_err());
        assert!(read("mysqld", "mysql", true).is_err());
        assert!(read("../mysqld", "mysql", false).is_err());
        assert!(native_filename(format!("{MANIFEST}{TAGS}").as_bytes(), "mysql", false).is_err());
    }

    #[test]
    fn release_redirects_require_https_and_github_download_hosts() {
        for (location, expected) in [
            (
                "https://release-assets.githubusercontent.com/asset?sig=123",
                true,
            ),
            ("http://github.com/asset", false),
            ("https://github.com.example/asset", false),
            ("https://somebody.github.io/asset", false),
            ("https://github.com:2222/asset", false),
        ] {
            let response = Response::builder()
                .status(302)
                .header(header::LOCATION, location)
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap();
            assert_eq!(redirect_url(&response).is_ok(), expected);
        }
    }

    #[test]
    fn only_index_not_found_is_a_soft_http_failure() {
        let response = |status, body| {
            Response::builder()
                .status(status)
                .body(ureq::Body::builder().data(body))
                .unwrap()
        };
        assert!(read_index(response(404_u16, Vec::new())).unwrap().is_none());
        assert!(read_index(response(500_u16, Vec::new())).is_err());
        assert!(read_index(response(200_u16, vec![b' '; MAX_INDEX_SIZE as usize + 1])).is_err());
        assert!(
            read_index(response(200_u16, index().to_string().into_bytes()))
                .unwrap()
                .is_some()
        );
    }
}
