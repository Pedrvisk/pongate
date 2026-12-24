use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::time::Duration;

use crate::network_allowed;
use crate::v1::{DeviceCredential, Reply, ReplyOutput, VERSION, device_worker_loop};
use pongate_core::{BlockRequest, Credential, CredentialKind, Secret, Target, Transport};

fn login(
    tag: &str,
    user: Option<&str>,
    password: Option<&str>,
    stored: Option<&DeviceCredential>,
    enable: Option<&str>,
) -> Option<CredentialKind> {
    let (username, password, enable) = match (user, password) {
        (Some(user), Some(password)) if !password.trim().is_empty() => (user, password, enable),
        (None, None) => {
            let stored = stored?;
            let username = stored
                .username
                .as_deref()
                .filter(|s| !s.trim().is_empty())?;
            let enable = enable.or(stored.enable.as_deref());
            if let Some(key) = &stored.private_key {
                if tag != "ssh"
                    || key.trim().is_empty()
                    || stored.password.is_some()
                    || enable.is_some()
                {
                    return None;
                }
                return Some(CredentialKind::Key {
                    username: username.into(),
                    private_key: Secret::new(key.as_str()),
                    passphrase: stored.passphrase.as_deref().map(Secret::new),
                });
            }
            if stored.passphrase.is_some() {
                return None;
            }
            (username, stored.password.as_deref()?, enable)
        }
        _ => return None,
    };
    let enable = enable.filter(|_| matches!(tag, "ssh" | "telnet"));
    if username.trim().is_empty()
        || password.is_empty()
        || enable.is_some_and(|s| s.trim().is_empty() || s.contains(['\r', '\n', '\0']))
    {
        return None;
    }
    Some(CredentialKind::Password {
        username: username.into(),
        password: Secret::new(password),
        enable: enable.map(Secret::new),
    })
}

#[derive(PartialEq)]
struct SessionKey {
    id: u64,
    target: Target,
    login: CredentialKind,
    policy: String,
}

/// Serve a device tag over stdio, reusing the transport for matching sessions.
/// The factory receives the connect timeout and host key policy.
pub fn run<T: Transport>(tag: &str, build: impl Fn(Duration, &str) -> Option<T>) -> ExitCode {
    match serve(tag, build, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn serve<T: Transport>(
    tag: &str,
    build: impl Fn(Duration, &str) -> Option<T>,
    mut input: impl Read,
    mut output: impl Write,
) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut session: Option<(SessionKey, T)> = None;
    device_worker_loop(&mut input, &mut output, |request| {
        let Ok(request) = request else {
            return Reply::failure("invalid request");
        };
        if request.version != VERSION || request.tag != tag {
            return Reply::failure("unsupported version or tag");
        }
        if !network_allowed(&request.net, &request.target.host, request.target.port) {
            return Reply::failure("target not allowed by adapter net permission");
        }
        let attr = |name: &str| request.attrs.get(name).map(String::as_str);
        let Some(login) = login(
            tag,
            attr("user").or_else(|| attr("username")),
            attr("password"),
            request.credential.as_ref(),
            attr("enable_password"),
        ) else {
            return Reply::failure("invalid or unsupported device credentials");
        };
        let key = SessionKey {
            id: request.session,
            target: Target {
                host: request.target.host.to_string(),
                port: request.target.port,
                platform: request.target.platform.to_string(),
            },
            login,
            policy: request
                .setting("host_key_policy")
                .unwrap_or("accept-new")
                .to_owned(),
        };
        let mut transport =
            if let Some((_, active)) = session.take().filter(|(previous, _)| previous == &key) {
                active
            } else {
                let Ok(seconds) = request
                    .setting("connect_timeout")
                    .unwrap_or("15")
                    .parse::<u32>()
                else {
                    return Reply::failure("invalid connect_timeout");
                };
                let Some(mut transport) = build(Duration::from_secs(seconds.into()), &key.policy)
                else {
                    return Reply::failure("invalid transport settings");
                };
                let credential = Credential {
                    name: "adapter-request".into(),
                    kind: key.login.clone(),
                };
                if runtime
                    .block_on(transport.connect(&key.target, &credential))
                    .is_err()
                {
                    return Reply::failure("connection or authentication failed");
                }
                transport
            };
        let mut attrs = request.attrs.into_owned();
        for name in [
            "enable_password",
            "user",
            "username",
            "password",
            "credential",
            "connect_timeout",
            "host_key_policy",
        ] {
            attrs.remove(name);
        }
        for name in ["timeout", "mode", "expect"] {
            if !attrs.contains_key(name)
                && let Some(value) = request.config.get(name)
            {
                attrs.insert(name.into(), value.clone());
            }
        }
        let block = BlockRequest {
            body: request.body.into_owned(),
            attrs,
        };
        match runtime.block_on(transport.execute(&block, request.vars.as_ref())) {
            Ok(output) => {
                session = Some((key, transport));
                Reply::success(ReplyOutput {
                    raw: output.raw,
                    parsed: output.structured,
                })
            }
            Err(_) => Reply::failure("operation failed; session discarded"),
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn inline_login_replaces_but_never_mixes_with_stored_login() {
        let stored = DeviceCredential {
            username: Some("operator".into()),
            password: Some("stored".into()),
            enable: Some("privileged".into()),
            ..Default::default()
        };
        assert_eq!(
            login("netconf", None, None, Some(&stored), Some("ignored")),
            login("netconf", Some("operator"), Some("stored"), None, None)
        );
        assert_eq!(
            login("ssh", Some("reader"), Some("inline"), Some(&stored), None),
            login("ssh", Some("reader"), Some("inline"), None, None)
        );
        assert!(login("ssh", Some(""), Some(""), Some(&stored), None).is_none());
        assert!(login("ssh", Some("reader"), None, Some(&stored), None).is_none());
        assert!(login("ssh", None, Some("inline"), Some(&stored), None).is_none());
    }

    #[test]
    fn enable_changes_session_login_for_both_credential_sources() {
        let mut stored = DeviceCredential {
            username: Some("operator".into()),
            password: Some("stored".into()),
            enable: Some("first".into()),
            ..Default::default()
        };
        for tag in ["ssh", "telnet"] {
            let inline = |enable| login(tag, Some("operator"), Some("stored"), None, enable);
            let privileged = login(tag, None, None, Some(&stored), None).unwrap();
            assert_eq!(Some(privileged.clone()), inline(Some("first")));
            let changed = login(tag, None, None, Some(&stored), Some("second"));
            assert_eq!(changed, inline(Some("second")));
            assert_ne!(Some(privileged), changed);
            assert!(login(tag, None, None, Some(&stored), Some(" ")).is_none());
        }
        stored.enable = Some("one\ntwo".into());
        assert!(login("telnet", None, None, Some(&stored), None).is_none());
    }

    #[test]
    fn only_ssh_accepts_unmixed_vault_keys() {
        let mut stored = DeviceCredential {
            username: Some("operator".into()),
            private_key: Some("key".into()),
            passphrase: Some("phrase".into()),
            ..Default::default()
        };
        let key = login("ssh", None, None, Some(&stored), None).unwrap();
        assert_eq!(
            key,
            CredentialKind::Key {
                username: "operator".into(),
                private_key: Secret::new("key"),
                passphrase: Some(Secret::new("phrase")),
            }
        );
        for tag in ["netconf", "telnet"] {
            assert!(login(tag, None, None, Some(&stored), None).is_none());
        }
        assert!(login("ssh", None, None, Some(&stored), Some("enable")).is_none());
        stored.enable = Some("enable".into());
        assert!(login("ssh", None, None, Some(&stored), None).is_none());
        stored.enable = None;
        stored.password = Some("password".into());
        assert!(login("ssh", None, None, Some(&stored), None).is_none());
        stored.private_key = None;
        assert!(login("ssh", None, None, Some(&stored), None).is_none());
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
