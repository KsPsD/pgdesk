//! 실제 PostgreSQL 원본. 쓰기를 막는 규칙은 `docs/design.md` 의 "안전 규칙" 을 따른다.

mod config;
mod source;
mod ssh;

pub use config::Connection;
pub use source::PgSource;

use pgdesk_core::fake::FakeSource;
use pgdesk_core::{DataSource, DbError};

/// 연결 이름을 원본으로 바꾼다. 이름이 없으면 모의 데이터다. 여기서는 접속하지 않는다.
pub fn open(
    name: Option<&str>,
) -> Result<(String, impl Fn() -> Box<dyn DataSource> + Clone + Send + Sync + 'static), DbError> {
    let connection = match name {
        None => None,
        Some("demo") => {
            return Err(DbError::InvalidRequest("demo 는 모의 데이터의 이름입니다".into()));
        }
        Some(name) => Some(Connection::load(name)?),
    };
    Ok((name.unwrap_or("demo").to_owned(), source(connection)))
}

/// 연결이 없으면 모의 데이터다.
pub fn source(
    connection: Option<Connection>,
) -> impl Fn() -> Box<dyn DataSource> + Clone + Send + Sync + 'static {
    move || match &connection {
        Some(connection) => Box::new(PgSource::new(connection.clone())),
        None => Box::new(FakeSource::default()),
    }
}
