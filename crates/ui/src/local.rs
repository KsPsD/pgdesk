//! 이 컴퓨터에서만 열리는 서버. 터미널 명령과 앱이 같이 쓴다.

use crate::{Database, History, Sources, app, new_token};
use axum::Router;
use pgdesk_core::Client;
use pgdesk_postgres::Connection;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use tokio::net::TcpListener;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub struct Server {
    /// 토큰이 든 첫 주소.
    pub url: String,
    listener: TcpListener,
    router: Router,
}

/// `port` 가 0 이면 빈 포트를 쓴다. `chosen` 은 프로덕션이 아닌 연결을 열 때마다 이름을 받는다.
pub async fn bind(
    connection: Option<&str>,
    port: u16,
    chosen: impl Fn(&str) + Send + Sync + 'static,
) -> Result<Server, Error> {
    // 이름이 틀렸으면 주소를 내기 전에 알린다.
    let (name, _) = pgdesk_postgres::open(connection)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|e| format!("{port} 포트를 열지 못했습니다: {e}"))?;
    let port = listener.local_addr()?.port();
    let token = new_token()?;
    let url = format!("http://127.0.0.1:{port}/?token={token}");
    let sources = Sources {
        names: Box::new(Connection::names),
        open: Box::new(move |name| {
            let production = name != "demo" && Connection::load(name)?.production;
            let (_, open) = pgdesk_postgres::open((name != "demo").then_some(name))?;
            if !production {
                chosen(name);
            }
            Ok(Database { browse: Client::new(open.clone()), sql: Client::new(open), production })
        }),
        history: History::open(
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".config/pgdesk/sql-history.json")),
        ),
    };
    Ok(Server { url, listener, router: app(sources, name, port, token)? })
}

impl Server {
    pub async fn run(self) -> Result<(), Error> {
        Ok(axum::serve(self.listener, self.router).await?)
    }
}
