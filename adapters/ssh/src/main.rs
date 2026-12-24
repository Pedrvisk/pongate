use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use pongate_adapter_sdk::v1::{Reply, ReplyOutput, VERSION, worker_loop};
use pongate_core::{BlockRequest, Credential, CredentialKind, Target, Transport};
use pongate_drivers::Drivers;
use pongate_ssh::{HostKeyPolicy, SshConfig, SshTransport};

fn network_allowed(rules: &[String], host: &str, port: u16) -> bool {
    let normalized_host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    rules.iter().any(|rule| {
        let Some((rule_host, rule_port)) = rule.rsplit_once(':') else {
            return false;
        };
        let rule_host = rule_host
            .trim_matches(['[', ']'])
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let host_ok = match rule_host.strip_prefix("*.") {
            Some(suffix) => normalized_host.ends_with(&format!(".{suffix}")),
            None => normalized_host == rule_host,
        };
        host_ok && (rule_port == "*" || rule_port.parse::<u16>().ok() == Some(port))
    })
}

struct Session {
    id: u64,
    host: String,
    port: u16,
    platform: String,
    policy: HostKeyPolicy,
    login: CredentialKind,
    transport: SshTransport,
}

fn login(
    user: Option<&str>,
    password: Option<&str>,
    stored: Option<&pongate_adapter_sdk::v1::Credential>,
) -> Option<CredentialKind> {
    let (username, password) = match (user, password) {
        (Some(user), Some(password)) => (user, password),
        (None, None) => {
            let stored = stored?;
            (stored.username.as_deref()?, stored.password.as_str())
        }
        _ => return None,
    };
    if username.trim().is_empty() || password.is_empty() {
        return None;
    }
    Some(CredentialKind::Password {
        username: username.into(),
        password: pongate_core::Secret::new(password),
        enable: None,
    })
}

fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let drivers = Arc::new(Drivers::builtin().map_err(io::Error::other)?);
    let mut session: Option<Session> = None;
    worker_loop(&mut input, &mut output, |request| {
        let Ok(request) = request else {
            return Reply::failure("invalid request");
        };
        if request.version != VERSION || request.tag != "ssh" {
            return Reply::failure("unsupported version or tag");
        }
        let host = request.target.host.to_string();
        let port = request.target.port;
        let platform = request.target.platform.to_string();
        if !network_allowed(request.net.as_ref(), &host, port) {
            return Reply::failure("SSH target not allowed by adapter net permission");
        }
        let policy = match request.setting("host_key_policy").unwrap_or("accept-new") {
            "accept-any" => HostKeyPolicy::AcceptAny,
            "strict" => HostKeyPolicy::Strict { known_hosts: None },
            "accept-new" => HostKeyPolicy::default(),
            _ => return Reply::failure("invalid SSH host_key_policy"),
        };
        let Some(login) = login(
            request.attr("user").or_else(|| request.attr("username")),
            request.attr("password"),
            request.credential.as_ref(),
        ) else {
            return Reply::failure("SSH username and password required");
        };
        let mut active = if let Some(current) = session.take().filter(|s| {
            s.id == request.session
                && s.host == host
                && s.port == port
                && s.platform == platform
                && s.policy == policy
                && s.login == login
        }) {
            current
        } else {
            let target = Target {
                host: host.clone(),
                port,
                platform: platform.clone(),
            };
            let credential = Credential {
                name: "adapter-request".into(),
                kind: login,
            };
            let mut config = SshConfig {
                host_key: policy.clone(),
                ..SshConfig::default()
            };
            if let Some(value) = request.setting("connect_timeout") {
                let Ok(seconds) = value.parse::<u32>() else {
                    return Reply::failure("invalid SSH connect_timeout");
                };
                config.connect_timeout = Duration::from_secs(seconds.into());
            }
            let mut transport = SshTransport::new(config, Arc::clone(&drivers));
            if runtime
                .block_on(transport.connect(&target, &credential))
                .is_err()
            {
                return Reply::failure("SSH connection or authentication failed");
            }
            Session {
                id: request.session,
                host,
                port,
                platform,
                policy,
                login: credential.kind,
                transport,
            }
        };
        let mut attrs = request.attrs.into_owned();
        for key in ["timeout", "mode", "expect"] {
            if !attrs.contains_key(key)
                && let Some(v) = request.config.get(key)
            {
                attrs.insert(key.into(), v.clone());
            }
        }
        let block = BlockRequest {
            body: request.body.into_owned(),
            attrs,
        };
        match runtime.block_on(active.transport.execute(&block, request.vars.as_ref())) {
            Ok(output) => {
                session = Some(active);
                Reply::success(ReplyOutput::raw(output.raw))
            }
            Err(_) => Reply::failure("SSH command failed; session discarded"),
        }
    })
}

fn main() -> ExitCode {
    if serve(io::stdin().lock(), io::stdout().lock()).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_login_replaces_but_never_mixes_with_stored_login() {
        let stored = pongate_adapter_sdk::v1::Credential {
            username: Some("operator".into()),
            password: "stored".into(),
        };
        assert_eq!(
            login(None, None, Some(&stored)),
            login(Some("operator"), Some("stored"), None)
        );
        assert_eq!(
            login(Some("reader"), Some("inline"), Some(&stored)),
            login(Some("reader"), Some("inline"), None)
        );
        assert!(login(Some("reader"), None, Some(&stored)).is_none());
        assert!(login(None, Some("inline"), Some(&stored)).is_none());
    }
    #[test]
    fn allowlist_supports_ipv6_and_bracketed_rules() {
        assert!(network_allowed(
            &["[2001:db8::1]:22".into()],
            "2001:db8::1",
            22
        ));
        assert!(network_allowed(
            &["2001:db8::1:22".into()],
            "2001:db8::1",
            22
        ));
        assert!(!network_allowed(
            &["2001:db8::2:22".into()],
            "2001:db8::1",
            22
        ));
    }
}
