use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use regex::{Regex, RegexBuilder};
use serde::Deserialize;

/// Drivers que já vêm compilados no binário.
const BUILTIN: &[(&str, &str)] = &[
    ("generic", include_str!("../drivers/generic.toml")),
    ("cisco_ios", include_str!("../drivers/cisco_ios.toml")),
];

/// Erro ao carregar a definição de um driver.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("driver {name}: TOML inválido: {source}")]
    Toml {
        name: String,
        #[source]
        source: Box<toml::de::Error>,
    },

    #[error("driver {driver}: regex inválida em `{field}`: {source}")]
    Regex {
        driver: String,
        field: &'static str,
        #[source]
        source: Box<regex::Error>,
    },

    #[error("driver {0}: o prompt precisa casar com a última linha da tela")]
    EmptyPrompt(String),

    #[error("não consegui ler {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// Definição de driver como está no arquivo TOML.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DriverSpec {
    name: String,
    #[serde(default)]
    description: String,
    prompt: String,
    #[serde(default)]
    privileged_prompt: Option<String>,
    #[serde(default)]
    config_prompt: Option<String>,
    #[serde(default)]
    pager: Option<String>,
    #[serde(default = "default_pager_continue")]
    pager_continue: String,
    #[serde(default)]
    disable_paging: Vec<String>,
    #[serde(default)]
    config_enter: Vec<String>,
    #[serde(default)]
    config_exit: Vec<String>,
    #[serde(default)]
    config_abort: Vec<String>,
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default)]
    enable: Option<EnableSpec>,
    #[serde(default = "default_newline")]
    newline: String,
    #[serde(default)]
    backup_command: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnableSpec {
    command: String,
    password_prompt: String,
}

fn default_pager_continue() -> String {
    " ".to_owned()
}

fn default_newline() -> String {
    "\n".to_owned()
}

/// Como entrar no modo privilegiado.
#[derive(Debug, Clone)]
pub struct Enable {
    pub command: String,
    pub password_prompt: Regex,
}

/// Perfil de um fabricante: como reconhecer o prompt, desligar a paginação,
/// entrar nos modos enable/config e identificar mensagens de erro.
///
/// Os drivers são definidos em TOML. Os embutidos ficam em
/// `crates/pongate-drivers/drivers/`, e o usuário pode carregar os seus com
/// [`Drivers::load_dir`] sem recompilar.
#[derive(Debug, Clone)]
pub struct Driver {
    pub name: String,
    pub description: String,
    /// Casa com a última linha da tela quando o equipamento espera comando.
    /// Um grupo nomeado `host` (opcional) ajuda a evitar falso positivo:
    /// depois do primeiro prompt, só aceitamos prompts com o mesmo host.
    pub prompt: Regex,
    pub privileged_prompt: Option<Regex>,
    pub config_prompt: Option<Regex>,
    pub pager: Option<Regex>,
    pub pager_continue: String,
    pub disable_paging: Vec<String>,
    pub config_enter: Vec<String>,
    pub config_exit: Vec<String>,
    /// Comandos que descartam a configuração pendente e saem do modo de
    /// configuração quando um comando (ou o `commit` de `config_exit`)
    /// falha, nos equipamentos com commit (`abort` no DmOS). Vazio: usa
    /// `config_exit`.
    pub config_abort: Vec<String>,
    pub errors: Vec<Regex>,
    pub enable: Option<Enable>,
    pub newline: String,
    /// Comando que mostra a configuração em uso (backup antes das
    /// mudanças), ex.: `show running-config`.
    pub backup_command: Option<String>,
}

impl Driver {
    /// Lê um driver a partir do conteúdo de um arquivo TOML.
    pub fn from_toml(source: &str) -> Result<Self, DriverError> {
        let spec: DriverSpec = toml::from_str(source).map_err(|e| DriverError::Toml {
            name: "?".to_owned(),
            source: Box::new(e),
        })?;
        Self::from_spec(spec)
    }

    fn from_spec(spec: DriverSpec) -> Result<Self, DriverError> {
        let name = spec.name;
        let compile = |field: &'static str, pattern: &str, multi_line: bool| {
            RegexBuilder::new(pattern)
                .multi_line(multi_line)
                .build()
                .map_err(|e| DriverError::Regex {
                    driver: name.clone(),
                    field,
                    source: Box::new(e),
                })
        };
        let optional = |field: &'static str, pattern: Option<&String>| {
            pattern.map(|p| compile(field, p, false)).transpose()
        };

        let prompt = compile("prompt", &spec.prompt, false)?;
        if prompt.as_str().is_empty() {
            return Err(DriverError::EmptyPrompt(name));
        }
        let privileged_prompt = optional("privileged_prompt", spec.privileged_prompt.as_ref())?;
        let config_prompt = optional("config_prompt", spec.config_prompt.as_ref())?;
        let pager = optional("pager", spec.pager.as_ref())?;
        let errors = spec
            .errors
            .iter()
            .map(|p| compile("errors", p, true))
            .collect::<Result<Vec<_>, _>>()?;
        let enable = spec
            .enable
            .map(|e| {
                Ok::<_, DriverError>(Enable {
                    password_prompt: compile("enable.password_prompt", &e.password_prompt, false)?,
                    command: e.command,
                })
            })
            .transpose()?;

        Ok(Self {
            description: spec.description,
            prompt,
            privileged_prompt,
            config_prompt,
            pager,
            pager_continue: spec.pager_continue,
            disable_paging: spec.disable_paging,
            config_enter: spec.config_enter,
            config_exit: spec.config_exit,
            config_abort: spec.config_abort,
            errors,
            enable,
            newline: spec.newline,
            backup_command: spec.backup_command,
            name,
        })
    }

    /// Diz se a linha é um prompt deste driver e devolve o host capturado
    /// (vazio quando o driver não tem o grupo `host`).
    pub fn match_prompt<'a>(&self, line: &'a str) -> Option<&'a str> {
        self.prompt
            .captures(line)
            .map(|c| c.name("host").map_or("", |m| m.as_str()))
    }

    pub fn is_privileged(&self, prompt: &str) -> bool {
        self.privileged_prompt
            .as_ref()
            .is_some_and(|re| re.is_match(prompt))
    }

    pub fn is_config(&self, prompt: &str) -> bool {
        self.config_prompt
            .as_ref()
            .is_some_and(|re| re.is_match(prompt))
    }

    /// Primeira linha da saída que casa com algum padrão de erro do driver.
    pub fn find_error<'a>(&self, output: &'a str) -> Option<&'a str> {
        self.errors.iter().find_map(|re| {
            re.find(output).map(|m| {
                let start = output[..m.start()].rfind('\n').map_or(0, |i| i + 1);
                let end = output[m.start()..]
                    .find('\n')
                    .map_or(output.len(), |i| m.start() + i);
                output[start..end].trim()
            })
        })
    }
}

/// Coleção de drivers disponíveis, indexada pelo nome da plataforma.
#[derive(Debug, Clone, Default)]
pub struct Drivers {
    by_name: BTreeMap<String, Arc<Driver>>,
}

impl Drivers {
    /// Só os drivers embutidos (`generic`, `cisco_ios`).
    pub fn builtin() -> Result<Self, DriverError> {
        let mut drivers = Self::default();
        for (name, source) in BUILTIN {
            let driver = Driver::from_toml(source).map_err(|e| match e {
                DriverError::Toml { source, .. } => DriverError::Toml {
                    name: (*name).to_owned(),
                    source,
                },
                other => other,
            })?;
            drivers.insert(driver);
        }
        Ok(drivers)
    }

    /// Adiciona ou substitui um driver.
    pub fn insert(&mut self, driver: Driver) {
        self.by_name.insert(driver.name.clone(), Arc::new(driver));
    }

    /// Carrega todos os `*.toml` de um diretório. Um driver com o mesmo nome
    /// de um embutido substitui o embutido.
    pub fn load_dir(&mut self, dir: &Path) -> Result<usize, DriverError> {
        let io_err = |source| DriverError::Io {
            path: dir.display().to_string(),
            source,
        };
        let mut paths = std::fs::read_dir(dir)
            .map_err(io_err)?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "toml"))
            .collect::<Vec<_>>();
        paths.sort();
        for path in &paths {
            self.load_file(path)?;
        }
        Ok(paths.len())
    }

    /// Carrega um driver de um arquivo TOML (ex.: um driver trazido por um
    /// adapter). Substitui o driver de mesmo nome.
    pub fn load_file(&mut self, path: &Path) -> Result<(), DriverError> {
        let source = std::fs::read_to_string(path).map_err(|source| DriverError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let driver = Driver::from_toml(&source).map_err(|e| match e {
            DriverError::Toml { source, .. } => DriverError::Toml {
                name: path.display().to_string(),
                source,
            },
            other => other,
        })?;
        self.insert(driver);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<Arc<Driver>> {
        self.by_name.get(name).cloned()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.by_name.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cisco() -> Arc<Driver> {
        Drivers::builtin().unwrap().get("cisco_ios").unwrap()
    }

    #[test]
    fn builtin_drivers_load() {
        let drivers = Drivers::builtin().unwrap();
        assert_eq!(
            drivers.names().collect::<Vec<_>>(),
            ["cisco_ios", "generic"]
        );
    }

    #[test]
    fn cisco_prompts() {
        let d = cisco();
        assert_eq!(d.match_prompt("R1>"), Some("R1"));
        assert_eq!(d.match_prompt("core-sw.lab#"), Some("core-sw.lab"));
        assert_eq!(d.match_prompt("R1(config-if)# "), Some("R1"));
        assert_eq!(d.match_prompt("Building configuration..."), None);
        assert_eq!(d.match_prompt("interface Gi0/1 # comentario"), None);
        assert!(!d.is_privileged("R1>"));
        assert!(d.is_privileged("R1#"));
        assert!(d.is_config("R1(config-vlan)#"));
        assert!(!d.is_config("R1#"));
    }

    #[test]
    fn cisco_errors() {
        let d = cisco();
        let out = "show foo\n        ^\n% Invalid input detected at '^' marker.\n";
        assert_eq!(
            d.find_error(out),
            Some("% Invalid input detected at '^' marker.")
        );
        assert_eq!(
            d.find_error("% Incomplete command."),
            Some("% Incomplete command.")
        );
        assert_eq!(d.find_error("Cisco IOS Software, Version 15.2"), None);
        assert_eq!(
            d.find_error("%SYS-5-CONFIG_I: Configured from console"),
            None
        );
    }

    #[test]
    fn generic_prompt() {
        let d = Drivers::builtin().unwrap().get("generic").unwrap();
        assert!(d.match_prompt("user@box:~$ ").is_some());
        assert!(d.match_prompt("[admin@MikroTik] > ").is_some());
        assert!(d.match_prompt("loading...").is_none());
    }

    #[test]
    fn invalid_regex_is_reported() {
        let err = Driver::from_toml("name = 'x'\nprompt = '('").unwrap_err();
        assert!(
            err.to_string().contains("regex inválida em `prompt`"),
            "{err}"
        );
    }

    #[test]
    fn unknown_field_is_rejected() {
        assert!(Driver::from_toml("name = 'x'\nprompt = '#$'\nfoo = 1").is_err());
    }
}
