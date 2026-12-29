use pgdesk_core::DbError;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio_postgres::config::SslMode;
use tokio_postgres_rustls::MakeRustlsConnect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tls {
    /// 인증서와 호스트 이름을 모두 확인한다.
    #[default]
    Verify,
    /// 이 컴퓨터 안의 연결에만 허용한다.
    Disable,
}

/// 비밀번호를 적는 자리는 일부러 없다. 비밀번호를 출력하는 명령만 적는다.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub dbname: String,
    pub user: String,
    #[serde(default)]
    pub tls: Tls,
    /// 시스템 인증서 대신 믿을 CA (PEM).
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
    /// 이 SSH 서버를 거친다. `host` 와 `port` 는 그 서버에서 본 주소다.
    #[serde(default)]
    pub ssh: Option<String>,
    /// 인증서에서 확인할 이름. SSH 너머의 `host` 가 `localhost` 일 때 쓴다.
    #[serde(default)]
    pub tls_name: Option<String>,
    /// 프로덕션. 쓰기 권한이 있는 계정을 거부하고 한도를 줄인다.
    #[serde(default)]
    pub production: bool,
    /// 프로덕션이거나 쓰기 권한이 있는 계정이어도 CLI 와 MCP 에 연다. 읽은 데이터가 모델로 넘어갈 수 있다.
    #[serde(default)]
    pub agents: bool,
    /// 연결하지 못했을 때 화면에 덧붙일 말. 무엇을 켜야 하는지 적어 둔다.
    #[serde(default)]
    pub hint: Option<String>,
    /// 쓰기 권한이 있는 계정을 거부한다. 설정이 아니라 여는 쪽이 정한다.
    #[serde(skip)]
    pub reader_only: bool,
    /// 셸을 거치지 않고 실행한다.
    #[serde(default)]
    pub password_command: Option<Vec<String>>,
}

fn default_port() -> u16 {
    5432
}

fn invalid(message: impl Into<String>) -> DbError {
    DbError::InvalidRequest(message.into())
}

impl Connection {
    /// `PGDESK_CONFIG` 또는 `~/.config/pgdesk/connections.json` 에서 읽는다.
    pub fn load(name: &str) -> Result<Self, DbError> {
        Self::parse(&Self::read()?, name)
    }

    /// 고를 수 있는 이름과 프로덕션 여부. 설정이 없거나 잘못됐으면 비어 있다.
    pub fn names() -> Vec<(String, bool)> {
        #[derive(Deserialize)]
        struct Flag {
            #[serde(default)]
            production: bool,
        }
        let all: BTreeMap<String, Flag> =
            Self::read().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        all.into_iter().map(|(name, flag)| (name, flag.production)).collect()
    }

    /// CLI 와 MCP 가 쓸 연결.
    pub fn for_agents(mut self) -> Result<Self, DbError> {
        if self.production && !self.agents {
            return Err(invalid("프로덕션 연결은 CLI 와 MCP 에서 막혀 있습니다. 화면에서 여세요"));
        }
        self.reader_only = !self.agents;
        Ok(self)
    }

    /// 설정과 기록을 두는 폴더.
    pub fn folder() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("HOME")?).join(".config/pgdesk"))
    }

    fn read() -> Result<String, DbError> {
        let path = std::env::var_os("PGDESK_CONFIG")
            .map(PathBuf::from)
            .or_else(|| Some(Self::folder()?.join("connections.json")))
            .ok_or_else(|| invalid("HOME 이 없어 연결 설정을 찾지 못했습니다"))?;
        std::fs::read_to_string(path)
            .map_err(|_| invalid("연결 설정 ~/.config/pgdesk/connections.json 을 읽지 못했습니다"))
    }

    pub fn parse(text: &str, name: &str) -> Result<Self, DbError> {
        // 원래 오류 문구는 설정 값을 담을 수 있어 줄 번호만 쓴다.
        let mut all: BTreeMap<String, Self> = serde_json::from_str(text).map_err(|e| {
            invalid(format!(
                "연결 설정 {}번째 줄이 잘못됐습니다. 비밀번호는 적을 수 없고 password_command 를 씁니다",
                e.line()
            ))
        })?;
        let found = all.remove(name).ok_or_else(|| invalid("그 이름의 연결 설정이 없습니다"))?;
        let local = found.host.starts_with('/')
            || matches!(found.host.as_str(), "localhost" | "127.0.0.1" | "::1");
        if found.tls == Tls::Disable && !local {
            return Err(invalid("TLS 는 이 컴퓨터 안의 연결에서만 끌 수 있습니다"));
        }
        if let Some(ssh) = &found.ssh {
            if ssh.is_empty() || ssh.starts_with('-') || found.host.starts_with('/') {
                return Err(invalid(
                    "ssh 에는 user@host 를, host 에는 그 서버에서 본 주소를 적으세요",
                ));
            }
        } else if found.tls_name.is_some() {
            return Err(invalid("tls_name 은 ssh 와 함께만 쓸 수 있습니다"));
        }
        Ok(found)
    }

    pub(crate) fn tls_connector(&self) -> Result<MakeRustlsConnect, DbError> {
        const FAILED: DbError = DbError::Connect("TLS 인증서를 준비하지 못했습니다");
        let mut roots = RootCertStore::empty();
        if self.tls == Tls::Verify {
            if let Some(path) = &self.ca_file {
                for cert in CertificateDer::pem_file_iter(path).map_err(|_| FAILED)? {
                    roots.add(cert.map_err(|_| FAILED)?).map_err(|_| FAILED)?;
                }
            } else {
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            }
            if roots.is_empty() {
                return Err(FAILED);
            }
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| FAILED)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(MakeRustlsConnect::new(config))
    }

    pub(crate) async fn driver_config(&self) -> Result<tokio_postgres::Config, DbError> {
        let mut config = tokio_postgres::Config::new();
        config
            .host(&self.host)
            .port(self.port)
            .dbname(&self.dbname)
            .user(&self.user)
            .application_name("pgdesk")
            .ssl_mode(match self.tls {
                Tls::Verify => SslMode::Require,
                Tls::Disable => SslMode::Disable,
            });
        if let Some(command) = &self.password_command {
            config.password(password(command).await?);
        }
        Ok(config)
    }
}

async fn password(command: &[String]) -> Result<Vec<u8>, DbError> {
    const FAILED: DbError = DbError::Connect("password_command 가 비밀번호를 주지 못했습니다");
    let (program, args) = command.split_first().ok_or(FAILED)?;
    let output = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| FAILED)?;
    let mut secret = output.stdout;
    while secret.last().is_some_and(|b| matches!(b, b'\n' | b'\r')) {
        secret.pop();
    }
    if output.status.success() && !secret.is_empty() { Ok(secret) } else { Err(FAILED) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str) -> Result<Connection, DbError> {
        Connection::parse(&format!(r#"{{"x":{{{body}}}}}"#), "x")
    }

    #[test]
    fn passwords_in_the_file_are_refused_without_echoing_them() {
        let error =
            parse(r#""host":"h","dbname":"d","user":"u","password":"hunter2""#).unwrap_err();
        assert!(!error.to_string().contains("hunter2"));
    }

    #[test]
    fn tls_can_only_be_disabled_locally() {
        let with =
            |host| parse(&format!(r#""host":"{host}","dbname":"d","user":"u","tls":"disable""#));
        assert!(with("127.0.0.1").is_ok());
        assert!(with("/tmp").is_ok());
        assert!(with("db.example.com").is_err());
        let plain = parse(r#""host":"db.example.com","dbname":"d","user":"u""#).unwrap();
        assert_eq!(plain.tls, Tls::Verify);
    }

    #[test]
    fn ssh_takes_a_destination_not_an_option() {
        let with = |ssh, rest| parse(&format!(r#""dbname":"d","user":"u","ssh":"{ssh}",{rest}"#));
        assert!(with("me@box", r#""host":"localhost","tls_name":"db.example.com""#).is_ok());
        assert!(with("-oProxyCommand=x", r#""host":"localhost""#).is_err());
        assert!(with("me@box", r#""host":"/tmp""#).is_err());
        // SSH 서버에서 DB 까지도 평문이면 안 된다.
        assert!(with("me@box", r#""host":"db.example.com","tls":"disable""#).is_err());
        assert!(parse(r#""host":"h","dbname":"d","user":"u","tls_name":"n""#).is_err());
    }

    #[test]
    fn production_is_closed_to_agents_unless_opened() {
        let with = |rest| {
            parse(&format!(r#""host":"h","dbname":"d","user":"u"{rest}"#)).unwrap().for_agents()
        };
        assert!(with("").unwrap().reader_only);
        assert!(with(r#","production":true"#).is_err());
        assert!(!with(r#","production":true,"agents":true"#).unwrap().reader_only);
    }

    #[tokio::test]
    async fn password_comes_from_a_command() {
        let run = |args: &[&str]| args.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(password(&run(&["printf", "a b\n"])).await.unwrap(), b"a b");
        assert!(password(&run(&["false"])).await.is_err());
        assert!(password(&run(&["/no/such/program"])).await.is_err());
        assert!(password(&[]).await.is_err());
    }
}
