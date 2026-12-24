use std::io::{self, Read, Write};
use std::process::ExitCode;

use pongate_adapter_sdk::v1::{Reply, VERSION, worker_loop};
use pongate_core::{BlockRequest, Credential, CredentialKind, Target, Transport, Vars};
use pongate_snmp::{SnmpConfig, SnmpTransport};

fn network_allowed(rules: &[String], host: &str, port: u16) -> bool {
    rules.iter().any(|rule| {
        let Some((rule_host, rule_port)) = rule.rsplit_once(':') else {
            return false;
        };
        let normalized_host = host.trim_end_matches('.').to_ascii_lowercase();
        let host_ok = match rule_host.strip_prefix("*.") {
            Some(suffix) => normalized_host.ends_with(&format!(".{suffix}")),
            None => normalized_host == rule_host,
        };
        let port_ok = rule_port == "*" || rule_port.parse::<u16>().ok() == Some(port);
        host_ok && port_ok
    })
}

fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    worker_loop(&mut input, &mut output, |request| {
        let Ok(mut request) = request else {
            return Reply::failure("invalid request");
        };
        let result = if request.version != VERSION || request.tag != "snmp" {
            Err("unsupported version or tag")
        } else {
            let host = request.target.host.to_string();
            let port = request.target.port;
            if !network_allowed(request.net.as_ref(), &host, port) {
                return Reply::failure("SNMP target not allowed by adapter net permission");
            }
            let Some(credential) = request
                .attr("community")
                .map(|community| pongate_adapter_sdk::v1::Credential {
                    username: None,
                    password: community.to_owned(),
                })
                .or_else(|| request.credential.take())
            else {
                return Reply::failure("SNMP community credential unavailable");
            };
            let credential = Credential {
                name: request
                    .config
                    .get("credential")
                    .cloned()
                    .unwrap_or_else(|| "adapter-request".to_owned()),
                kind: CredentialKind::SnmpCommunity {
                    community: credential.password.as_str().into(),
                },
            };
            let target = Target {
                host,
                port,
                platform: request.target.platform.to_string(),
            };
            let mut transport = SnmpTransport::new(SnmpConfig::default());
            if runtime
                .block_on(transport.connect(&target, &credential))
                .is_err()
            {
                return Reply::failure("SNMP connection failed");
            }
            let mut attrs = request.attrs.into_owned();
            attrs.remove("community");
            attrs.remove("credential");
            for name in ["timeout", "retries", "max_repetitions", "max_rows"] {
                if !attrs.contains_key(name)
                    && let Some(value) = request.config.get(name)
                {
                    attrs.insert(name.to_owned(), value.clone());
                }
            }
            let block = BlockRequest {
                body: request.body.to_string(),
                attrs,
            };
            let vars: Vars = request.vars.to_mut().clone();
            match runtime.block_on(transport.execute(&block, &vars)) {
                Ok(output) => Ok(match output.structured {
                    Some(value) => {
                        pongate_adapter_sdk::v1::ReplyOutput::structured(output.raw, value)
                    }
                    None => pongate_adapter_sdk::v1::ReplyOutput::raw(output.raw),
                }),
                Err(_) => Err("SNMP operation failed"),
            }
        };
        let reply = match result {
            Ok(output) => Reply::success(output),
            Err(error) => Reply::failure(error),
        };
        if pongate_adapter_sdk::v1::encode_frame(&reply).is_err() {
            Reply::failure("SNMP response exceeds 16 MiB")
        } else {
            reply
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
    use pongate_adapter_sdk::v1::{Reply, read_frame};

    #[test]
    fn network_allowlist_requires_exact_host_port_or_wildcards() {
        assert!(network_allowed(
            &["10.0.0.5:161".into(), "*.lab.example:162".into()],
            "10.0.0.5",
            161
        ));
        assert!(network_allowed(&["10.0.0.5:*".into()], "10.0.0.5", 162));
        assert!(!network_allowed(
            &["*.lab.example:161".into()],
            "lab.example",
            161
        ));
        assert!(!network_allowed(&["10.0.0.5:161".into()], "10.0.0.6", 161));
    }

    #[test]
    fn same_session_uses_each_blocks_community() {
        use pongate_adapter_sdk::v1::encode_frame;
        use serde_json::json;
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let port = socket.local_addr().unwrap().port();
        let mut request = json!({
            "version": VERSION, "session": 1, "tag": "snmp",
            "target": {"host":"127.0.0.1", "port":port, "platform":"test"},
            "net":[format!("127.0.0.1:{port}")], "db":[], "vars":{}, "config":{},
            "attrs":{"timeout":"10ms", "retries":"0"}, "body":"1.3.6.1.2.1.1.1.0",
            "credential":{"password":"vault-first"}
        });
        let mut input = encode_frame(&request).unwrap();
        request["attrs"]["community"] = json!("inline-next");
        input.extend(encode_frame(&request).unwrap());
        serve(input.as_slice(), io::sink()).unwrap();
        for expected in [b"vault-first", b"inline-next"] {
            let mut packet = [0; 512];
            let n = socket.recv_from(&mut packet).unwrap().0;
            assert!(packet[..n].windows(expected.len()).any(|w| w == expected));
        }
    }

    #[test]
    fn invalid_request_gets_safe_reply() {
        let mut output = Vec::new();
        serve(&[0, 0, 0, 1, b'{'][..], &mut output).unwrap();
        let reply: Reply = read_frame(&mut output.as_slice()).unwrap().unwrap();
        assert_eq!(reply.error.as_deref(), Some("invalid request"));
    }
}
