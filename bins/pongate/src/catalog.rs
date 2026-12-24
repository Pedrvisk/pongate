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
const MAX_DRIVER_SIZE: u64 = 64 * 1024;
const MAX_EXECUTABLE_SIZE: u64 = 64 * 1024 * 1024;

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
    #[serde(deserialize_with = "unique_map")]
    targets: BTreeMap<String, Target>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    manifest: Asset,
    executable: Asset,
    #[serde(default, deserialize_with = "unique_map")]
    drivers: BTreeMap<String, Asset>,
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
    Ok(fetch_index()?
        .and_then(|index| current_target().and_then(|target| index.resolve(name, &target))))
}

pub fn available() -> anyhow::Result<Vec<(String, String, String)>> {
    let Some(target) = current_target() else {
        return Ok(Vec::new());
    };
    let Some(index) = fetch_index()? else {
        return Ok(Vec::new());
    };
    Ok(index
        .entries
        .into_iter()
        .filter(|entry| entry.targets.contains_key(&target))
        .map(|entry| (entry.name, entry.release, entry.repository))
        .collect())
}

fn fetch_index() -> anyhow::Result<Option<Index>> {
    let response = client()
        .get(INDEX_URL)
        .call()
        .context("could not download the official adapter catalog")?;
    read_index(response)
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
        let manifest_spec = remote_manifest(&manifest, &self.name, cfg!(windows))?;
        let executable = &manifest_spec.adapter.native;
        ensure!(
            manifest_spec.provides.drivers.len() == self.target.drivers.len()
                && manifest_spec
                    .provides
                    .drivers
                    .iter()
                    .all(|name| self.target.drivers.contains_key(name)),
            "remote manifest drivers do not match the catalog"
        );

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
        if !self.target.drivers.is_empty() {
            let folder = dir.path().join("drivers");
            std::fs::create_dir(&folder)?;
            for (name, asset) in &self.target.drivers {
                let file = std::fs::File::create_new(folder.join(format!("{name}.toml")))?;
                self.download(&agent, asset, file)?;
            }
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
                ensure!(files.drivers.len() <= 32, "too many driver assets");
                let mut asset_names = BTreeSet::from([files.manifest.file.to_ascii_lowercase()]);
                ensure!(
                    asset_names.insert(files.executable.file.to_ascii_lowercase()),
                    "duplicate asset names in the catalog"
                );
                for (name, asset) in &files.drivers {
                    ensure!(component(name), "invalid driver name in the catalog");
                    asset.validate(MAX_DRIVER_SIZE)?;
                    ensure!(
                        asset_names.insert(asset.file.to_ascii_lowercase()),
                        "duplicate asset names in the catalog"
                    );
                }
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

fn unique_map<'de, V: Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, V>, D::Error> {
    struct EntriesVisitor<V>(std::marker::PhantomData<V>);
    impl<'de, V: Deserialize<'de>> serde::de::Visitor<'de> for EntriesVisitor<V> {
        type Value = BTreeMap<String, V>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("unique keys")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut targets = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if targets.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate key in the catalog"));
                }
            }
            Ok(targets)
        }
    }
    deserializer.deserialize_map(EntriesVisitor(std::marker::PhantomData))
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
    ureq::Agent::config_builder()
        .https_only(true)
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

fn remote_manifest(bytes: &[u8], name: &str, windows: bool) -> anyhow::Result<Manifest> {
    let manifest =
        Manifest::parse(std::str::from_utf8(bytes).context("remote manifest is not UTF-8")?)?;
    ensure!(
        manifest.adapter.name == name,
        "remote manifest name does not match the catalog"
    );
    let executable = &manifest.adapter.native;
    ensure!(component(executable), "invalid native executable name");
    ensure!(
        !windows || executable.to_ascii_lowercase().ends_with(".exe"),
        "Windows native executable must end with .exe"
    );
    Ok(manifest)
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
    fn catalog_accepts_hashed_driver_assets_only() {
        let mut json = index();
        let target = &mut json["entries"][0]["targets"][PLATFORM];
        target["drivers"] = serde_json::json!({
            "datacom_dmos": {"file": "driver.toml", "size": 3, "sha256": DIGEST}
        });
        let parsed = Index::parse(json.to_string().as_bytes()).unwrap();
        assert_eq!(
            parsed.resolve("mysql", PLATFORM).unwrap().target.drivers["datacom_dmos"].file,
            "driver.toml"
        );
        let target = &mut json["entries"][0]["targets"][PLATFORM];
        target["drivers"]["datacom_dmos"]["file"] = "../driver.toml".into();
        assert!(Index::parse(json.to_string().as_bytes()).is_err());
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
            remote_manifest(
                format!("{MANIFEST}native = {filename:?}\n{TAGS}").as_bytes(),
                name,
                windows,
            )
        };
        assert_eq!(
            read("mysqld.exe", "mysql", true).unwrap().adapter.native,
            "mysqld.exe"
        );
        assert!(read("mysqld.exe", "outro", true).is_err());
        assert!(read("mysqld", "mysql", true).is_err());
        assert!(read("../mysqld", "mysql", false).is_err());
        assert!(remote_manifest(format!("{MANIFEST}{TAGS}").as_bytes(), "mysql", false).is_err());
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
