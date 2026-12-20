//! Seletor de equipamentos: "todas as OLTs Huawei do grupo sp".
//!
//! Cada critério aceita vários valores (basta casar um) e os critérios se
//! somam (todos precisam casar). Os valores aceitam `*` como curinga
//! (`huawei*`). O tipo usado é o efetivo, com a herança do grupo.

use pongate_core::Device;
use serde::{Deserialize, Serialize};

/// Critérios para escolher equipamentos do inventário.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selector {
    /// Tipo de dispositivo (`olt`, `switch` ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<String>,
    /// Plataforma (driver), ex.: `huawei*`, `cisco_ios`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    /// Grupo do equipamento.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// Tag do equipamento.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Nome do equipamento.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

impl Selector {
    /// Sem nenhum critério (casaria com tudo).
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
            && self.platforms.is_empty()
            && self.groups.is_empty()
            && self.tags.is_empty()
            && self.devices.is_empty()
    }

    /// Confere o equipamento já com a herança aplicada.
    pub fn matches(&self, device: &Device) -> bool {
        let one = |patterns: &[String], value: &str| {
            patterns.is_empty() || patterns.iter().any(|p| glob(p, value))
        };
        let any = |patterns: &[String], values: &[String]| {
            patterns.is_empty() || patterns.iter().any(|p| values.iter().any(|v| glob(p, v)))
        };
        one(&self.devices, &device.name)
            && one(&self.platforms, &device.platform)
            && (self.kinds.is_empty()
                || device
                    .kind
                    .as_deref()
                    .is_some_and(|k| self.kinds.iter().any(|p| glob(p, k))))
            && any(&self.groups, &device.groups)
            && any(&self.tags, &device.tags)
    }
}

impl std::fmt::Display for Selector {
    /// `kind=olt platform=huawei* group=sp,rj`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        for (name, values) in [
            ("kind", &self.kinds),
            ("platform", &self.platforms),
            ("group", &self.groups),
            ("tag", &self.tags),
            ("device", &self.devices),
        ] {
            if !values.is_empty() {
                parts.push(format!("{name}={}", values.join(",")));
            }
        }
        if parts.is_empty() {
            f.write_str("(todos)")
        } else {
            f.write_str(&parts.join(" "))
        }
    }
}

/// Casa `pattern` com `value`; `*` vale qualquer sequência (inclusive
/// vazia). Sem diferença de maiúsculas.
pub fn glob(pattern: &str, value: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let value: Vec<char> = value.to_lowercase().chars().collect();
    // Algoritmo clássico com volta ao último `*`: linear na prática.
    let (mut p, mut v) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while v < value.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, v));
            p += 1;
        } else if p < pattern.len() && pattern[p] == value[v] {
            p += 1;
            v += 1;
        } else if let Some((sp, sv)) = star {
            p = sp + 1;
            v = sv + 1;
            star = Some((sp, sv + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_rules() {
        for (p, v) in [
            ("huawei*", "huawei_smartax"),
            ("*", ""),
            ("*ios*", "cisco_ios_xe"),
            ("OLT", "olt"),
            ("a*b*c", "aXXbYYc"),
            ("sw-??", "sw-??"),
        ] {
            assert!(glob(p, v), "{p} ~ {v}");
        }
        for (p, v) in [
            ("huawei*", "cisco"),
            ("olt", "olt2"),
            ("a*b", "ac"),
            ("", "x"),
        ] {
            assert!(!glob(p, v), "{p} !~ {v}");
        }
    }

    fn device() -> Device {
        let mut d = Device::new("olt-centro", "10.0.0.1", "huawei_smartax");
        d.kind = Some("olt".to_owned());
        d.groups = vec!["sp".to_owned(), "olts".to_owned()];
        d.tags = vec!["prod".to_owned()];
        d
    }

    #[test]
    fn criteria_are_anded_and_values_ored() {
        let d = device();
        let mut s = Selector::default();
        assert!(s.is_empty() && s.matches(&d));
        s.kinds = vec!["switch".to_owned(), "olt".to_owned()];
        assert!(s.matches(&d));
        s.platforms = vec!["huawei*".to_owned()];
        assert!(s.matches(&d));
        s.groups = vec!["rj".to_owned()];
        assert!(!s.matches(&d));
        s.groups.push("sp".to_owned());
        assert!(s.matches(&d));
        s.tags = vec!["lab".to_owned()];
        assert!(!s.matches(&d));

        let mut no_kind = device();
        no_kind.kind = None;
        let s = Selector {
            kinds: vec!["*".to_owned()],
            ..Selector::default()
        };
        assert!(!s.matches(&no_kind));
        assert_eq!(
            Selector {
                kinds: vec!["olt".to_owned()],
                platforms: vec!["huawei*".to_owned(), "zte*".to_owned()],
                ..Selector::default()
            }
            .to_string(),
            "kind=olt platform=huawei*,zte*"
        );
    }
}
