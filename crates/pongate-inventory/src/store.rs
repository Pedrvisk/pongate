use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pongate_core::{Credential, CredentialKind, Device};
use pongate_store::{Collection, Record, Store, StoreError};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::kinds::valid_kind_name;
use crate::model::check_name;
use crate::{
    CredentialInfo, DeviceEntry, DeviceKind, Group, ImportSummary, InventoryError, InventoryFile,
    KindSource, Resolved, Result, Vault, builtin_kinds,
};

const KEY_CHECK: &str = "key_check";
const KEY_CHECK_AAD: &[u8] = b"pongate:meta:key_check";
const KEY_CHECK_TEXT: &[u8] = b"pongate";

const DEVICE: &str = "equipamento";
const GROUP: &str = "grupo";
const CREDENTIAL: &str = "credencial";
const KIND: &str = "tipo de dispositivo";

/// Inventário de equipamentos, grupos e credenciais sobre qualquer
/// [`Store`].
///
/// As referências (grupo de um equipamento, credencial de um grupo) são
/// conferidas aqui, não no banco, para funcionar igual em todos eles.
pub struct Inventory {
    store: Box<dyn Store>,
    /// Alterações uma de cada vez: conferir referências e gravar viram um
    /// passo só para quem usa o mesmo `Inventory` (a API, o `pongated`).
    /// Sem isso, um `remove_credential` e um `add_device` simultâneos
    /// podiam deixar um equipamento apontando para uma credencial apagada.
    writes: tokio::sync::Mutex<()>,
}

fn credential_aad(name: &str) -> Vec<u8> {
    format!("pongate:credential:{name}").into_bytes()
}

fn kind_name(kind: &CredentialKind) -> &'static str {
    match kind {
        CredentialKind::Password { .. } => "password",
        CredentialKind::Key { .. } => "key",
        CredentialKind::SnmpCommunity { .. } => "snmp_community",
        CredentialKind::SnmpV3 { .. } => "snmp_v3",
    }
}

fn decode<T: DeserializeOwned>(collection: Collection, record: Record) -> Result<T> {
    serde_json::from_value(record.data).map_err(|e| {
        InventoryError::Corrupt(format!("{}/{}: {e}", collection.as_str(), record.name))
    })
}

fn encode<T: Serialize>(name: &str, value: &T) -> Result<Record> {
    let data =
        serde_json::to_value(value).map_err(|e| InventoryError::Corrupt(format!("{name}: {e}")))?;
    Ok(Record::new(name, data))
}

fn sealed_field(record: &Record) -> Result<Vec<u8>> {
    record
        .data
        .get("sealed")
        .and_then(Value::as_str)
        .and_then(|s| BASE64.decode(s).ok())
        .ok_or_else(|| InventoryError::Corrupt(format!("credencial {}", record.name)))
}

impl Inventory {
    /// Abre o inventário no banco da URL (veja [`pongate_store::connect`]).
    pub async fn connect(url: &str) -> Result<Self> {
        Ok(Self::from_store(pongate_store::connect(url).await?))
    }

    pub fn from_store(store: Box<dyn Store>) -> Self {
        Self {
            store,
            writes: tokio::sync::Mutex::new(()),
        }
    }

    /// Nome do banco em uso.
    pub fn backend(&self) -> &'static str {
        self.store.backend()
    }

    async fn get<T: DeserializeOwned>(
        &self,
        collection: Collection,
        kind: &'static str,
        name: &str,
    ) -> Result<T> {
        match self.store.get(collection, name).await? {
            Some(record) => decode(collection, record),
            None => Err(InventoryError::NotFound {
                kind,
                name: name.to_owned(),
            }),
        }
    }

    async fn exists(&self, collection: Collection, name: &str) -> Result<bool> {
        Ok(self.store.get(collection, name).await?.is_some())
    }

    async fn list<T: DeserializeOwned>(&self, collection: Collection) -> Result<Vec<T>> {
        self.store
            .list(collection)
            .await?
            .into_iter()
            .map(|r| decode(collection, r))
            .collect()
    }

    /// Grava o registro. `create_only` falha se ele já existir; senão cria ou
    /// substitui. Devolve `true` quando criou.
    async fn write(
        &self,
        collection: Collection,
        kind: &'static str,
        record: Record,
        create_only: bool,
    ) -> Result<bool> {
        if !create_only && self.store.update(collection, &record).await? {
            return Ok(false);
        }
        match self.store.insert(collection, &record).await {
            Ok(()) => Ok(true),
            // Outro processo criou entre o update e o insert: num "cria ou
            // substitui" isso é substituir, não conflito.
            Err(StoreError::Duplicate { .. })
                if !create_only && self.store.update(collection, &record).await? =>
            {
                Ok(false)
            }
            Err(StoreError::Duplicate { name, .. }) => {
                Err(InventoryError::AlreadyExists { kind, name })
            }
            Err(e) => Err(e.into()),
        }
    }

    async fn remove(&self, collection: Collection, kind: &'static str, name: &str) -> Result<()> {
        if self.store.delete(collection, name).await? {
            Ok(())
        } else {
            Err(InventoryError::NotFound {
                kind,
                name: name.to_owned(),
            })
        }
    }

    async fn check_credential_ref(&self, credential: Option<&str>) -> Result<()> {
        if let Some(name) = credential
            && !self.exists(Collection::Credentials, name).await?
        {
            return Err(InventoryError::NotFound {
                kind: CREDENTIAL,
                name: name.to_owned(),
            });
        }
        Ok(())
    }

    // ---- equipamentos ----------------------------------------------------

    async fn check_device(
        &self,
        entry: &DeviceEntry,
        known_groups: &BTreeSet<String>,
    ) -> Result<()> {
        self.check_device_with(entry, known_groups, &BTreeSet::new())
            .await
    }

    /// Como [`check_device`](Self::check_device), aceitando também grupos e
    /// tipos que ainda vão ser criados (import).
    async fn check_device_with(
        &self,
        entry: &DeviceEntry,
        known_groups: &BTreeSet<String>,
        known_kinds: &BTreeSet<String>,
    ) -> Result<()> {
        let device = &entry.device;
        check_name(&device.name)?;
        if device.host.trim().is_empty() {
            return Err(InventoryError::Corrupt(format!(
                "o equipamento `{}` está sem host",
                device.name
            )));
        }
        let mut seen = BTreeSet::new();
        for group in &device.groups {
            if !seen.insert(group) {
                return Err(InventoryError::Corrupt(format!(
                    "o grupo `{group}` aparece duas vezes em `{}`",
                    device.name
                )));
            }
            if !known_groups.contains(group) && !self.exists(Collection::Groups, group).await? {
                return Err(InventoryError::NotFound {
                    kind: GROUP,
                    name: group.clone(),
                });
            }
        }
        self.check_credential_ref(entry.credential.as_deref())
            .await?;
        self.check_kind_ref(device.kind.as_deref(), known_kinds)
            .await?;
        self.check_protocol_credentials(&entry.protocol_credentials)
            .await
    }

    async fn check_protocol_credentials(&self, map: &BTreeMap<String, String>) -> Result<()> {
        for (protocol, credential) in map {
            let valid = !protocol.is_empty()
                && protocol.len() <= 32
                && protocol
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == ':');
            if !valid {
                return Err(InventoryError::Corrupt(format!(
                    "protocolo `{protocol}` inválido (use o nome da tag, ex.: snmp)"
                )));
            }
            self.check_credential_ref(Some(credential)).await?;
        }
        Ok(())
    }

    /// Cadastra um equipamento novo.
    pub async fn add_device(&self, entry: &DeviceEntry) -> Result<()> {
        let _write = self.writes.lock().await;
        self.check_device(entry, &BTreeSet::new()).await?;
        let record = encode(&entry.device.name, entry)?;
        self.write(Collection::Devices, DEVICE, record, true)
            .await?;
        Ok(())
    }

    /// Cria ou substitui um equipamento. Devolve `true` quando criou.
    pub async fn save_device(&self, entry: &DeviceEntry) -> Result<bool> {
        let _write = self.writes.lock().await;
        self.check_device(entry, &BTreeSet::new()).await?;
        let record = encode(&entry.device.name, entry)?;
        self.write(Collection::Devices, DEVICE, record, false).await
    }

    pub async fn device(&self, name: &str) -> Result<DeviceEntry> {
        self.get(Collection::Devices, DEVICE, name).await
    }

    /// Todos os equipamentos, ordenados por nome.
    pub async fn devices(&self) -> Result<Vec<DeviceEntry>> {
        self.list(Collection::Devices).await
    }

    pub async fn remove_device(&self, name: &str) -> Result<()> {
        let _write = self.writes.lock().await;
        self.remove(Collection::Devices, DEVICE, name).await
    }

    // ---- grupos ----------------------------------------------------------

    async fn check_group(&self, group: &Group) -> Result<()> {
        self.check_group_with(group, &BTreeSet::new()).await
    }

    async fn check_group_with(&self, group: &Group, known_kinds: &BTreeSet<String>) -> Result<()> {
        check_name(&group.name)?;
        self.check_credential_ref(group.credential.as_deref())
            .await?;
        self.check_kind_ref(group.kind.as_deref(), known_kinds)
            .await?;
        self.check_protocol_credentials(&group.protocol_credentials)
            .await
    }

    pub async fn add_group(&self, group: &Group) -> Result<()> {
        let _write = self.writes.lock().await;
        self.check_group(group).await?;
        let record = encode(&group.name, group)?;
        self.write(Collection::Groups, GROUP, record, true).await?;
        Ok(())
    }

    /// Cria ou substitui um grupo. Devolve `true` quando criou.
    pub async fn save_group(&self, group: &Group) -> Result<bool> {
        let _write = self.writes.lock().await;
        self.check_group(group).await?;
        let record = encode(&group.name, group)?;
        self.write(Collection::Groups, GROUP, record, false).await
    }

    pub async fn group(&self, name: &str) -> Result<Group> {
        self.get(Collection::Groups, GROUP, name).await
    }

    pub async fn groups(&self) -> Result<Vec<Group>> {
        self.list(Collection::Groups).await
    }

    /// Remove um grupo que nenhum equipamento usa.
    pub async fn remove_group(&self, name: &str) -> Result<()> {
        let _write = self.writes.lock().await;
        let members: Vec<String> = self
            .devices()
            .await?
            .into_iter()
            .filter(|e| e.device.groups.iter().any(|g| g == name))
            .map(|e| e.device.name)
            .collect();
        if !members.is_empty() {
            return Err(InventoryError::InUse {
                kind: GROUP,
                name: name.to_owned(),
                by: format!("{} equipamento(s): {}", members.len(), members.join(", ")),
            });
        }
        self.remove(Collection::Groups, GROUP, name).await
    }

    // ---- tipos de dispositivo --------------------------------------------

    /// Embutido (os que não ficam no banco).
    fn fixed_kind(&self, name: &str) -> Option<DeviceKind> {
        builtin_kinds().into_iter().find(|k| k.name == name)
    }

    /// Todos os tipos: embutidos e personalizados, por nome.
    pub async fn kinds(&self) -> Result<Vec<DeviceKind>> {
        let mut all: Vec<DeviceKind> = builtin_kinds();
        for mut kind in self.list::<DeviceKind>(Collection::DeviceKinds).await? {
            // Um personalizado com o nome de um embutido criado antes de
            // existir o embutido: vale o embutido.
            if all.iter().any(|k| k.name == kind.name) {
                continue;
            }
            kind.source = KindSource::Custom;
            all.push(kind);
        }
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    pub async fn kind(&self, name: &str) -> Result<DeviceKind> {
        if let Some(kind) = self.fixed_kind(name) {
            return Ok(kind);
        }
        let mut kind: DeviceKind = self.get(Collection::DeviceKinds, KIND, name).await?;
        kind.source = KindSource::Custom;
        Ok(kind)
    }

    async fn check_kind_ref(&self, kind: Option<&str>, known: &BTreeSet<String>) -> Result<()> {
        let Some(name) = kind else {
            return Ok(());
        };
        if self.fixed_kind(name).is_some()
            || known.contains(name)
            || self.exists(Collection::DeviceKinds, name).await?
        {
            return Ok(());
        }
        Err(InventoryError::NotFound {
            kind: KIND,
            name: name.to_owned(),
        })
    }

    fn check_custom_kind(&self, kind: &DeviceKind) -> Result<()> {
        if !valid_kind_name(&kind.name) {
            return Err(InventoryError::InvalidKindName(kind.name.clone()));
        }
        if let Some(fixed) = self.fixed_kind(&kind.name) {
            return Err(InventoryError::ReadOnlyKind {
                name: kind.name.clone(),
                origin: fixed.source.to_string(),
            });
        }
        if kind.label.trim().is_empty() {
            return Err(InventoryError::Corrupt(format!(
                "o tipo `{}` está sem nome para mostrar (label)",
                kind.name
            )));
        }
        Ok(())
    }

    fn kind_record(kind: &DeviceKind) -> Result<Record> {
        let mut kind = kind.clone();
        kind.source = KindSource::Custom;
        encode(&kind.name, &kind)
    }

    /// Cria um tipo personalizado.
    pub async fn add_kind(&self, kind: &DeviceKind) -> Result<()> {
        let _write = self.writes.lock().await;
        self.check_custom_kind(kind)?;
        self.write(
            Collection::DeviceKinds,
            KIND,
            Self::kind_record(kind)?,
            true,
        )
        .await?;
        Ok(())
    }

    /// Cria ou altera um tipo personalizado. Devolve `true` quando criou.
    pub async fn save_kind(&self, kind: &DeviceKind) -> Result<bool> {
        let _write = self.writes.lock().await;
        self.check_custom_kind(kind)?;
        self.write(
            Collection::DeviceKinds,
            KIND,
            Self::kind_record(kind)?,
            false,
        )
        .await
    }

    /// Quem usa o tipo (equipamentos e grupos), para mostrar e para
    /// impedir a remoção.
    pub async fn kind_users(&self, name: &str) -> Result<Vec<String>> {
        let mut users: Vec<String> = self
            .devices()
            .await?
            .into_iter()
            .filter(|e| e.device.kind.as_deref() == Some(name))
            .map(|e| format!("equipamento {}", e.device.name))
            .collect();
        users.extend(
            self.groups()
                .await?
                .into_iter()
                .filter(|g| g.kind.as_deref() == Some(name))
                .map(|g| format!("grupo {}", g.name)),
        );
        Ok(users)
    }

    /// Remove um tipo personalizado que ninguém usa.
    pub async fn remove_kind(&self, name: &str) -> Result<()> {
        let _write = self.writes.lock().await;
        if let Some(fixed) = self.fixed_kind(name) {
            return Err(InventoryError::ReadOnlyKind {
                name: name.to_owned(),
                origin: fixed.source.to_string(),
            });
        }
        let users = self.kind_users(name).await?;
        if !users.is_empty() {
            return Err(InventoryError::InUse {
                kind: KIND,
                name: name.to_owned(),
                by: users.join(", "),
            });
        }
        self.remove(Collection::DeviceKinds, KIND, name).await
    }

    // ---- credenciais -----------------------------------------------------

    /// Confere se a chave do cofre é a deste inventário. Na primeira vez
    /// grava a verificação, e a partir daí outra chave é recusada.
    pub async fn verify_key(&self, vault: &Vault) -> Result<()> {
        if let Some(record) = self.store.get(Collection::Meta, KEY_CHECK).await? {
            let sealed = sealed_field(&record)?;
            let text = vault.open(KEY_CHECK_AAD, &sealed)?;
            return if text.as_slice() == KEY_CHECK_TEXT {
                Ok(())
            } else {
                Err(InventoryError::WrongKey)
            };
        }
        // Sem verificação gravada mas com credenciais: a chave tem que abrir
        // uma delas antes de virar a chave oficial.
        if let Some(record) = self
            .store
            .list(Collection::Credentials)
            .await?
            .into_iter()
            .next()
        {
            let sealed = sealed_field(&record)?;
            vault.open(&credential_aad(&record.name), &sealed)?;
        }
        let sealed = vault.seal(KEY_CHECK_AAD, KEY_CHECK_TEXT)?;
        let record = Record::new(KEY_CHECK, json!({ "sealed": BASE64.encode(sealed) }));
        match self.store.insert(Collection::Meta, &record).await {
            // Outro processo gravou ao mesmo tempo: confere de novo.
            Err(StoreError::Duplicate { .. }) => Box::pin(self.verify_key(vault)).await,
            other => Ok(other?),
        }
    }

    async fn write_credential(
        &self,
        vault: &Vault,
        credential: &Credential,
        create_only: bool,
    ) -> Result<bool> {
        check_name(&credential.name)?;
        self.verify_key(vault).await?;
        let plain = Zeroizing::new(
            serde_json::to_vec(&credential.kind)
                .map_err(|e| InventoryError::Corrupt(format!("credencial: {e}")))?,
        );
        let sealed = vault.seal(&credential_aad(&credential.name), &plain)?;
        let record = Record::new(
            credential.name.clone(),
            json!({ "kind": kind_name(&credential.kind), "sealed": BASE64.encode(sealed) }),
        );
        self.write(Collection::Credentials, CREDENTIAL, record, create_only)
            .await
    }

    /// Guarda uma credencial nova, cifrada.
    pub async fn add_credential(&self, vault: &Vault, credential: &Credential) -> Result<()> {
        let _write = self.writes.lock().await;
        self.write_credential(vault, credential, true).await?;
        Ok(())
    }

    /// Cria ou substitui (ex.: troca de senha). Devolve `true` quando criou.
    pub async fn save_credential(&self, vault: &Vault, credential: &Credential) -> Result<bool> {
        let _write = self.writes.lock().await;
        self.write_credential(vault, credential, false).await
    }

    /// Decifra uma credencial.
    pub async fn credential(&self, vault: &Vault, name: &str) -> Result<Credential> {
        self.verify_key(vault).await?;
        let record = self
            .store
            .get(Collection::Credentials, name)
            .await?
            .ok_or_else(|| InventoryError::NotFound {
                kind: CREDENTIAL,
                name: name.to_owned(),
            })?;
        let sealed = sealed_field(&record)?;
        let plain = vault.open(&credential_aad(name), &sealed)?;
        let kind = serde_json::from_slice(&plain)
            .map_err(|_| InventoryError::Corrupt(format!("credencial {name}")))?;
        Ok(Credential {
            name: name.to_owned(),
            kind,
        })
    }

    /// Lista as credenciais sem decifrar nada.
    pub async fn credentials(&self) -> Result<Vec<CredentialInfo>> {
        let devices = self.devices().await?;
        let groups = self.groups().await?;
        let mut out = Vec::new();
        for record in self.store.list(Collection::Credentials).await? {
            let name = record.name;
            let used_by = devices.iter().filter(|d| d.uses_credential(&name)).count()
                + groups.iter().filter(|g| g.uses_credential(&name)).count();
            let kind = record
                .data
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_owned();
            out.push(CredentialInfo {
                name,
                kind,
                used_by: u32::try_from(used_by).unwrap_or(u32::MAX),
            });
        }
        Ok(out)
    }

    /// Remove uma credencial que nenhum equipamento ou grupo usa.
    pub async fn remove_credential(&self, name: &str) -> Result<()> {
        let _write = self.writes.lock().await;
        let mut users: Vec<String> = self
            .devices()
            .await?
            .into_iter()
            .filter(|e| e.uses_credential(name))
            .map(|e| format!("equipamento {}", e.device.name))
            .collect();
        users.extend(
            self.groups()
                .await?
                .into_iter()
                .filter(|g| g.uses_credential(name))
                .map(|g| format!("grupo {}", g.name)),
        );
        if !users.is_empty() {
            return Err(InventoryError::InUse {
                kind: CREDENTIAL,
                name: name.to_owned(),
                by: users.join(", "),
            });
        }
        self.remove(Collection::Credentials, CREDENTIAL, name).await
    }

    // ---- herança ---------------------------------------------------------

    /// O equipamento com as variáveis herdadas dos grupos e o nome da
    /// credencial efetiva, com a origem (`device` ou `group:<nome>`). Não
    /// precisa da chave mestra.
    pub async fn effective(&self, name: &str) -> Result<(Device, Option<(String, String)>)> {
        let entry = self.device(name).await?;
        let mut groups = BTreeMap::new();
        for group_name in &entry.device.groups {
            groups.insert(group_name.clone(), self.group(group_name).await?);
        }
        inherit(entry, &groups)
    }

    /// Todos os equipamentos já com a herança dos grupos, lendo os grupos
    /// uma vez só. Ordenados por nome.
    pub async fn effective_devices(&self) -> Result<Vec<(Device, Option<(String, String)>)>> {
        let groups: BTreeMap<String, Group> = self
            .groups()
            .await?
            .into_iter()
            .map(|g| (g.name.clone(), g))
            .collect();
        self.devices()
            .await?
            .into_iter()
            .map(|entry| inherit(entry, &groups))
            .collect()
    }

    /// Nomes dos equipamentos que casam com o seletor (tipo efetivo, com a
    /// herança do grupo), em ordem alfabética.
    pub async fn select(&self, selector: &crate::Selector) -> Result<Vec<String>> {
        Ok(self
            .effective_devices()
            .await?
            .into_iter()
            .filter(|(d, _)| selector.matches(d))
            .map(|(d, _)| d.name)
            .collect())
    }

    /// Credenciais por protocolo (nome e origem), herdadas dos grupos: a do
    /// equipamento vence, depois a do primeiro grupo que tiver.
    pub async fn effective_protocol_credentials(
        &self,
        name: &str,
    ) -> Result<BTreeMap<String, (String, String)>> {
        let entry = self.device(name).await?;
        let mut out: BTreeMap<String, (String, String)> = entry
            .protocol_credentials
            .into_iter()
            .map(|(p, c)| (p, (c, "device".to_owned())))
            .collect();
        for group_name in &entry.device.groups {
            let group = self.group(group_name).await?;
            for (protocol, credential) in group.protocol_credentials {
                out.entry(protocol)
                    .or_insert_with(|| (credential, format!("group:{}", group.name)));
            }
        }
        Ok(out)
    }

    /// Tudo o que é preciso para rodar um script no equipamento.
    pub async fn resolve(&self, vault: &Vault, name: &str) -> Result<Resolved> {
        let (device, credential) = self.effective(name).await?;
        let (credential_name, source) =
            credential.ok_or_else(|| InventoryError::NoCredential(name.to_owned()))?;
        let credential = self.credential(vault, &credential_name).await?;
        let mut protocol_credentials = BTreeMap::new();
        for (protocol, (credential, _)) in self.effective_protocol_credentials(name).await? {
            protocol_credentials.insert(protocol, self.credential(vault, &credential).await?);
        }
        Ok(Resolved {
            device,
            credential,
            credential_source: source,
            protocol_credentials,
        })
    }

    // ---- import/export ---------------------------------------------------

    /// Grupos e equipamentos (sem segredos), pronto para virar YAML.
    pub async fn export(&self) -> Result<InventoryFile> {
        Ok(InventoryFile {
            kinds: self
                .kinds()
                .await?
                .into_iter()
                .filter(|k| k.source == KindSource::Custom)
                .collect(),
            groups: self.groups().await?,
            devices: self.devices().await?,
        })
    }

    /// Cria ou atualiza os grupos e equipamentos do arquivo. Tudo é
    /// conferido antes da primeira gravação; as credenciais citadas já
    /// precisam existir no cofre.
    pub async fn import(&self, file: &InventoryFile) -> Result<ImportSummary> {
        let _write = self.writes.lock().await;
        let mut file_kinds = BTreeSet::new();
        for kind in &file.kinds {
            self.check_custom_kind(kind)?;
            if !file_kinds.insert(kind.name.clone()) {
                return Err(InventoryError::Corrupt(format!(
                    "o tipo `{}` aparece duas vezes no arquivo",
                    kind.name
                )));
            }
        }
        let mut file_groups = BTreeSet::new();
        for group in &file.groups {
            self.check_group_with(group, &file_kinds).await?;
            if !file_groups.insert(group.name.clone()) {
                return Err(InventoryError::Corrupt(format!(
                    "o grupo `{}` aparece duas vezes no arquivo",
                    group.name
                )));
            }
        }
        let mut file_devices = BTreeSet::new();
        for entry in &file.devices {
            self.check_device_with(entry, &file_groups, &file_kinds)
                .await?;
            if !file_devices.insert(entry.device.name.clone()) {
                return Err(InventoryError::Corrupt(format!(
                    "o equipamento `{}` aparece duas vezes no arquivo",
                    entry.device.name
                )));
            }
        }

        let mut summary = ImportSummary::default();
        for kind in &file.kinds {
            let record = Self::kind_record(kind)?;
            if self
                .write(Collection::DeviceKinds, KIND, record, false)
                .await?
            {
                summary.kinds_created += 1;
            } else {
                summary.kinds_updated += 1;
            }
        }
        for group in &file.groups {
            let record = encode(&group.name, group)?;
            if self.write(Collection::Groups, GROUP, record, false).await? {
                summary.groups_created += 1;
            } else {
                summary.groups_updated += 1;
            }
        }
        for entry in &file.devices {
            let record = encode(&entry.device.name, entry)?;
            if self
                .write(Collection::Devices, DEVICE, record, false)
                .await?
            {
                summary.devices_created += 1;
            } else {
                summary.devices_updated += 1;
            }
        }
        Ok(summary)
    }
}

/// Aplica a herança dos grupos: variáveis (o último grupo vence, as do
/// equipamento vencem todas), tipo e credencial do primeiro grupo que tiver.
fn inherit(
    entry: DeviceEntry,
    groups: &BTreeMap<String, Group>,
) -> Result<(Device, Option<(String, String)>)> {
    let mut device = entry.device;
    let mut vars: BTreeMap<String, Value> = BTreeMap::new();
    let mut credential = entry.credential.map(|c| (c, "device".to_owned()));
    for group_name in &device.groups {
        let group = groups
            .get(group_name)
            .ok_or_else(|| InventoryError::NotFound {
                kind: GROUP,
                name: group_name.clone(),
            })?;
        vars.extend(group.vars.clone());
        if device.kind.is_none() {
            device.kind.clone_from(&group.kind);
        }
        if credential.is_none() {
            credential = group
                .credential
                .clone()
                .map(|c| (c, format!("group:{}", group.name)));
        }
    }
    vars.extend(std::mem::take(&mut device.vars));
    device.vars = vars;
    Ok((device, credential))
}
