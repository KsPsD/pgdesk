use crate::Connection;
use crate::ssh::{self, Ssh};
use pgdesk_core::{
    BrowseRequest, Column, ColumnType, DataSource, DbError, Limits, Link, OpContext, Page,
    RowBuffer, SqlOutcome, TableInfo, TableRef, Value, browse_sql,
};
use std::collections::HashMap;
use std::error::Error as _;
use std::pin::pin;
use std::time::{Duration, Instant};
use tokio::runtime::{Builder, Runtime};
use tokio::time::{sleep, timeout};
use tokio_postgres::tls::MakeTlsConnect;
use tokio_postgres::types::{FromSql, Kind, ToSql, Type};
use tokio_postgres::{CancelToken, Client, Row, SimpleQueryMessage, Transaction};
use tokio_postgres_rustls::MakeRustlsConnect;

/// 취소 신호를 확인하는 간격.
const POLL: Duration = Duration::from_millis(20);
/// 취소를 서버에 보낸 뒤 기다리는 시간. 넘기면 연결을 버린다.
const GRACE: Duration = Duration::from_secs(2);
/// 한 번에 받는 행 수. 한도에 닿으면 나머지는 서버에서 가져오지 않는다.
const BATCH: i32 = 50;

/// 읽을 수 있는 테이블의 컬럼과, 이어 읽기에 쓸 키.
const CATALOG: &str = "
SELECT n.nspname::text, c.relname::text, a.attname::text, a.atttypid,
       pg_catalog.format_type(a.atttypid, -1), NOT a.attnotnull, COALESCE(k.names, '{}')
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
LEFT JOIN LATERAL (
    SELECT x.names FROM (
        SELECT i.indisprimary, i.indnkeyatts, i.indexrelid,
               pg_catalog.array_agg(ka.attname::text ORDER BY p.pos) AS names,
               pg_catalog.bool_and(ka.attnotnull) AS usable
        FROM pg_catalog.pg_index i
        CROSS JOIN LATERAL pg_catalog.unnest(i.indkey::int2[]) WITH ORDINALITY AS p(num, pos)
        JOIN pg_catalog.pg_attribute ka ON ka.attrelid = i.indrelid AND ka.attnum = p.num
        WHERE i.indrelid = c.oid AND i.indisunique AND i.indisvalid AND i.indimmediate
          AND i.indpred IS NULL AND i.indexprs IS NULL AND p.pos <= i.indnkeyatts
        GROUP BY i.indisprimary, i.indnkeyatts, i.indexrelid
    ) x
    WHERE x.usable
    ORDER BY x.indisprimary DESC, x.indnkeyatts, x.indexrelid
    LIMIT 1
) k ON true
WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f')
  AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
  AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
  AND pg_catalog.has_table_privilege(c.oid, 'SELECT')
  AND ($1::text IS NULL OR (n.nspname = $1::text AND c.relname = $2::text))
ORDER BY n.nspname, c.relname, a.attnum";

/// 테이블마다 대략적인 행 수(0 은 통계가 없는 것과 구분되지 않아 뺀다)와, 조건 없는 B-tree 인덱스의 첫 컬럼.
/// 파티션 테이블은 자체 통계가 없을 수 있어 바로 아래 파티션을 더한다.
const DETAILS: &str = "
SELECT n.nspname::text, c.relname::text,
       CASE WHEN c.relkind = 'p' AND c.reltuples <= 0 THEN (
                SELECT pg_catalog.sum(p.reltuples) FILTER (WHERE p.reltuples > 0)
                FROM pg_catalog.pg_inherits h JOIN pg_catalog.pg_class p ON p.oid = h.inhrelid
                WHERE h.inhparent = c.oid)
            WHEN c.relkind IN ('r', 'p', 'm') AND c.reltuples > 0 THEN c.reltuples
       END::float8,
       ARRAY(SELECT DISTINCT a.attname::text
             FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class x ON x.oid = i.indexrelid
             JOIN pg_catalog.pg_am m ON m.oid = x.relam AND m.amname = 'btree'
             JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = i.indkey[0]
             WHERE i.indrelid = c.oid AND i.indisvalid AND i.indpred IS NULL),
       c.relispartition
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE c.relkind IN ('r', 'p', 'm')
  AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'";

/// 외래 키. 파티션마다 되풀이되는 것은 뺀다.
const LINKS: &str = "
SELECT n.nspname::text, c.relname::text, tn.nspname::text, t.relname::text,
       ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(k.conkey) WITH ORDINALITY AS p(num, pos)
             JOIN pg_catalog.pg_attribute a ON a.attrelid = k.conrelid AND a.attnum = p.num
             ORDER BY p.pos),
       ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(k.confkey) WITH ORDINALITY AS p(num, pos)
             JOIN pg_catalog.pg_attribute a ON a.attrelid = k.confrelid AND a.attnum = p.num
             ORDER BY p.pos)
FROM pg_catalog.pg_constraint k
JOIN pg_catalog.pg_class c ON c.oid = k.conrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_class t ON t.oid = k.confrelid
JOIN pg_catalog.pg_namespace tn ON tn.oid = t.relnamespace
WHERE k.contype = 'f' AND k.conparentid = 0
ORDER BY k.conname";

/// 읽기 전용 트랜잭션으로도 막지 못하는 권한. `COPY … TO PROGRAM` 이 대표적이다.
const TOO_POWERFUL: &str = "
SELECT EXISTS (
    SELECT FROM pg_catalog.pg_roles r
    WHERE pg_catalog.pg_has_role(session_user, r.oid, 'MEMBER')
      AND (r.rolsuper OR r.rolname IN ('pg_execute_server_program', 'pg_write_server_files'))
)";

/// 프로덕션과 에이전트에서 거부할 계정. 읽기 전용 트랜잭션에만 기대지 않는다.
/// 확장이 모두에게 열어 둔 테이블(`pg_cron` 등)은 세지 않는다.
const CAN_WRITE: &str = "
SELECT EXISTS (
    SELECT FROM pg_catalog.pg_roles r
    WHERE pg_catalog.pg_has_role(session_user, r.oid, 'MEMBER')
      AND (r.rolcreaterole OR r.rolcreatedb
           OR r.rolname IN ('rds_superuser', 'pg_write_all_data', 'pg_signal_backend'))
) OR EXISTS (
    SELECT FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'p', 'v', 'f')
      AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
      AND (pg_catalog.has_table_privilege(session_user, c.oid, 'INSERT, UPDATE, DELETE, TRUNCATE')
           OR pg_catalog.has_any_column_privilege(session_user, c.oid, 'INSERT, UPDATE'))
      AND NOT EXISTS (
          SELECT FROM pg_catalog.pg_depend d
          WHERE d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e'
      )
)";

/// 프로덕션 한도.
const PRODUCTION_TIMEOUT: Duration = Duration::from_secs(30);
const PRODUCTION_ROWS: usize = 500;

/// SSH 너머의 터널은 쉬다가 끊기고, 첫 접속에 깨진 뒤 10초쯤 지나 다시 뜬다. 그동안 다시 시도한다.
const TUNNEL_WAIT: Duration = Duration::from_secs(20);
const TUNNEL_RETRY: Duration = Duration::from_secs(1);
/// 쉬던 연결이 답하기를 기다리는 시간. 넘기면 새로 접속한다.
const PING: Duration = Duration::from_secs(3);

struct Live {
    client: Client,
    tls: MakeRustlsConnect,
    /// 버리면 SSH 도 끝난다.
    _ssh: Option<Ssh>,
}

/// 연결 하나. 처음 쓸 때 접속하고, 취소했거나 끊긴 연결은 다음 요청에서 새로 연다.
pub struct PgSource {
    connection: Connection,
    runtime: Option<Runtime>,
    live: Option<Live>,
}

impl PgSource {
    pub fn new(connection: Connection) -> Self {
        Self { connection, runtime: None, live: None }
    }

    fn check_rows(&self, limits: Limits) -> Result<(), DbError> {
        if self.connection.production && limits.max_rows > PRODUCTION_ROWS {
            return Err(DbError::InvalidRequest("프로덕션에서는 500행까지만 읽습니다".into()));
        }
        Ok(())
    }

    fn run<T>(
        &mut self,
        ctx: &OpContext,
        work: impl AsyncFnOnce(&Transaction<'_>) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        if self.connection.production && ctx.remaining() > PRODUCTION_TIMEOUT {
            return Err(DbError::InvalidRequest("프로덕션에서는 30초까지만 쓸 수 있습니다".into()));
        }
        if self.runtime.is_none() {
            let runtime = Builder::new_current_thread().enable_all().build();
            self.runtime = Some(runtime.map_err(|_| DbError::Internal)?);
        }
        let runtime = self.runtime.as_ref().ok_or(DbError::Internal)?;
        runtime.block_on(async {
            // SSH 접속을 기다린 시간은 실행 시간에서 빼지 않는다.
            let ssh = self.connection.ssh.is_some();
            let started = Instant::now();
            let connecting = ctx.extended(if ssh { TUNNEL_WAIT } else { Duration::ZERO });
            let kept = self.live.take();
            let mut live = tokio::select! {
                live = ready(&self.connection, kept) => live?,
                stopped = expired(&connecting) => return Err(stopped),
            };
            let ctx = &ctx.extended(if ssh { started.elapsed() } else { Duration::ZERO });
            let cancel = live.client.cancel_token();
            let (result, clean) = {
                let mut task = pin!(read_only(&mut live.client, ctx, work));
                tokio::select! {
                    result = &mut task => (result, true),
                    stopped = expired(ctx) => {
                        let _ = timeout(GRACE, stop(&self.connection, &cancel, &live.tls)).await;
                        let result = match timeout(GRACE, &mut task).await {
                            // 취소보다 먼저 끝났으면 실제 결과를 알린다.
                            Ok(Ok(value)) => Ok(value),
                            Ok(Err(DbError::Server { sqlstate, .. })) if sqlstate == "57014" => {
                                Err(stopped)
                            }
                            Ok(Err(error)) => Err(error),
                            Err(_) => Err(stopped),
                        };
                        // 늦게 도착한 취소가 다음 쿼리를 멈추지 않게 이 연결은 버린다.
                        (result, false)
                    }
                }
            };
            if clean && !live.client.is_closed() {
                self.live = Some(live);
            }
            result
        })
    }
}

async fn expired(ctx: &OpContext) -> DbError {
    loop {
        if let Err(stopped) = ctx.check() {
            return stopped;
        }
        sleep(POLL).await;
    }
}

/// SSH 너머의 인증서를 확인할 TLS. 형식은 연결과 취소가 같다.
fn tls_over_ssh(
    connection: &Connection,
    tls: &MakeRustlsConnect,
) -> Result<<MakeRustlsConnect as MakeTlsConnect<ssh::Stream>>::TlsConnect, DbError> {
    let name = connection.tls_name.as_ref().unwrap_or(&connection.host);
    MakeTlsConnect::<ssh::Stream>::make_tls_connect(&mut tls.clone(), name)
        .map_err(|_| DbError::Internal)
}

/// 서버에 취소를 요청한다. 결과는 원래 쿼리 쪽에서 확인한다.
async fn stop(
    connection: &Connection,
    cancel: &CancelToken,
    tls: &MakeRustlsConnect,
) -> Result<(), DbError> {
    match &connection.ssh {
        None => cancel.cancel_query(tls.clone()).await.map_err(failed),
        Some(destination) => {
            let tls = tls_over_ssh(connection, tls)?;
            let (mut ssh, stream) = ssh::open(destination, connection)?;
            cancel.cancel_query_raw(stream, tls).await.map_err(failed)?;
            // 바로 버리면 취소 요청이 서버에 닿기 전에 SSH 가 죽는다.
            ssh.finished().await;
            Ok(())
        }
    }
}

/// 살아 있는 연결. 요청을 보내기 전이라 다시 시도해도 두 번 실행되는 것은 없다.
/// SSH 가 왜 실패했는지는 알 수 없어 모두 다시 시도한다. DB 인증과 인증서 오류는 바로 알린다.
async fn ready(connection: &Connection, kept: Option<Live>) -> Result<Live, DbError> {
    // 쉬는 동안 끊긴 연결은 말을 걸어 봐야 드러난다.
    if let Some(live) = kept
        && matches!(timeout(PING, live.client.check_connection()).await, Ok(Ok(())))
    {
        return Ok(live);
    }
    let started = Instant::now();
    loop {
        let result = connect(connection).await;
        let waiting =
            matches!(&result, Err(error) if *error == ssh::FAILED || *error == TUNNEL_DOWN);
        if !waiting || started.elapsed() + TUNNEL_RETRY > TUNNEL_WAIT {
            return result;
        }
        sleep(TUNNEL_RETRY).await;
    }
}

async fn connect(connection: &Connection) -> Result<Live, DbError> {
    let tls = connection.tls_connector()?;
    let config = connection.driver_config().await?;
    let (client, ssh) = match &connection.ssh {
        None => {
            let (client, driver) = config.connect(tls.clone()).await.map_err(refused)?;
            tokio::spawn(driver);
            (client, None)
        }
        Some(destination) => {
            let over = tls_over_ssh(connection, &tls)?;
            let (mut ssh, stream) = ssh::open(destination, connection)?;
            match config.connect_raw(stream, over).await {
                Ok((client, driver)) => {
                    tokio::spawn(driver);
                    (client, Some(ssh))
                }
                Err(e) if e.code().is_none() => {
                    let hung_up = hung_up(&e);
                    return Err(match ssh.failure().await {
                        Some(error) => error,
                        None if hung_up => TUNNEL_DOWN,
                        None => refused(e),
                    });
                }
                Err(e) => return Err(refused(e)),
            }
        }
    };
    client
        .batch_execute(
            "SET default_transaction_read_only = on; SET DateStyle = 'ISO, YMD'; \
             SET IntervalStyle = 'postgres'; SET bytea_output = 'hex'; SET lock_timeout = '5s'; \
             SET idle_in_transaction_session_timeout = '70s'",
        )
        .await
        .map_err(failed)?;
    let too_powerful: bool =
        client.query_one(TOO_POWERFUL, &[]).await.map_err(failed)?.try_get(0).map_err(failed)?;
    if too_powerful {
        return Err(DbError::Connect(
            "슈퍼유저나 서버 파일·프로그램 권한이 있는 계정은 쓸 수 없습니다. 읽기 전용 계정을 만드세요",
        ));
    }
    if connection.production || connection.reader_only {
        let can_write: bool =
            client.query_one(CAN_WRITE, &[]).await.map_err(failed)?.try_get(0).map_err(failed)?;
        if can_write {
            return Err(DbError::Connect(if connection.production {
                "프로덕션에는 쓰기나 관리 권한이 없는 계정만 쓸 수 있습니다"
            } else {
                "CLI 와 MCP 에는 쓰기나 관리 권한이 없는 계정만 쓸 수 있습니다. 그래도 열려면 설정에 agents 를 켜세요"
            }));
        }
    }
    Ok(Live { client, tls, _ssh: ssh })
}

const TUNNEL_DOWN: DbError = DbError::Connect(
    "SSH 너머의 DB 가 답 없이 연결을 끊었습니다. 터널을 쓴다면 켜져 있는지 확인하세요",
);

/// 상대가 답 없이 끊었다. 인증서 오류는 여기에 들지 않는다.
fn hung_up(error: &tokio_postgres::Error) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};
    error.is_closed()
        || error
            .source()
            .and_then(|s| s.downcast_ref::<std::io::Error>())
            .is_some_and(|io| matches!(io.kind(), BrokenPipe | ConnectionReset | UnexpectedEof))
}

/// 원래 문구에는 사용자나 호스트 이름이 들어 있다.
#[allow(clippy::needless_pass_by_value)]
fn refused(error: tokio_postgres::Error) -> DbError {
    DbError::Connect(match error.code().map(|c| c.code()) {
        Some(code) if code.starts_with("28") => "인증에 실패했습니다",
        Some("3D000") => "데이터베이스가 없습니다",
        Some(_) => "서버가 연결을 거절했습니다",
        None => "서버에 연결하지 못했습니다. 주소와 TLS 설정을 확인하세요",
    })
}

async fn read_only<T>(
    client: &mut Client,
    ctx: &OpContext,
    work: impl AsyncFnOnce(&Transaction<'_>) -> Result<T, DbError>,
) -> Result<T, DbError> {
    let tx = client.build_transaction().read_only(true).start().await.map_err(failed)?;
    // 이 프로그램이 죽어도 서버의 쿼리는 끝난다. 평소에는 `expired` 가 먼저 멈춘다.
    let backstop = ctx.remaining().as_millis() + 1_000;
    // 나눠 받는 조회는 어차피 병렬로 돌지 않는다. 실행 계획의 비용도 그대로 나오게 한다.
    let limits = format!(
        "SET LOCAL statement_timeout = {backstop}; SET LOCAL max_parallel_workers_per_gather = 0"
    );
    tx.batch_execute(&limits).await.map_err(failed)?;
    let value = work(&tx).await?;
    tx.rollback().await.map_err(failed)?;
    Ok(value)
}

fn failed(error: tokio_postgres::Error) -> DbError {
    if let Some(db) = error.as_db_error() {
        let code = db.code().code();
        // 관리자가 끊었거나 서버가 내려갔다.
        if code.starts_with("08") || matches!(code, "57P01" | "57P02" | "57P03" | "57P05" | "25P03")
        {
            return DbError::ConnectionLost;
        }
        // DETAIL 과 HINT 는 데이터 값을 담을 수 있어 버린다.
        return DbError::Server { sqlstate: code.into(), message: db.message().into() };
    }
    let io = error.source().is_some_and(|s| s.is::<std::io::Error>());
    if error.is_closed() || io { DbError::ConnectionLost } else { DbError::Internal }
}

fn kind(ty: &Type) -> ColumnType {
    match *ty {
        Type::BOOL => ColumnType::Bool,
        Type::INT2 | Type::INT4 | Type::INT8 => ColumnType::Int8,
        Type::TEXT | Type::VARCHAR | Type::NAME => ColumnType::Text,
        _ => ColumnType::Other,
    }
}

/// 이진 형식을 직접 읽을 수 있는 형식.
fn native(ty: &Type) -> bool {
    kind(ty) != ColumnType::Other
        || matches!(*ty, Type::BPCHAR | Type::JSON | Type::UNKNOWN)
        || matches!(ty.kind(), Kind::Enum(_))
}

struct Cell(Value);

impl<'a> FromSql<'a> for Cell {
    fn from_sql(
        ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(match *ty {
            Type::BOOL => Value::Bool(bool::from_sql(ty, raw)?),
            Type::INT2 => Value::Int(i16::from_sql(ty, raw)?.into()),
            Type::INT4 => Value::Int(i32::from_sql(ty, raw)?.into()),
            Type::INT8 => Value::Int(i64::from_sql(ty, raw)?),
            _ => Value::Text(std::str::from_utf8(raw)?.into()),
        }))
    }

    fn accepts(ty: &Type) -> bool {
        native(ty)
    }
}

async fn catalog(tx: &Transaction<'_>, only: Option<&TableRef>) -> Result<Vec<TableInfo>, DbError> {
    let (schema, name) = (only.map(|t| &t.schema), only.map(|t| &t.name));
    let mut tables: Vec<TableInfo> = Vec::new();
    for row in tx.query(CATALOG, &[&schema, &name]).await.map_err(failed)? {
        let table = TableRef {
            schema: row.try_get(0).map_err(failed)?,
            name: row.try_get(1).map_err(failed)?,
        };
        let oid: u32 = row.try_get(3).map_err(failed)?;
        let column = Column {
            name: row.try_get(2).map_err(failed)?,
            ty: Type::from_oid(oid).map_or(ColumnType::Other, |ty| kind(&ty)),
            type_name: row.try_get(4).map_err(failed)?,
            nullable: row.try_get(5).map_err(failed)?,
        };
        match tables.last_mut() {
            Some(last) if last.table == table => last.columns.push(column),
            _ => tables.push(TableInfo {
                table,
                columns: vec![column],
                key: row.try_get(6).map_err(failed)?,
                rows: None,
                indexed: Vec::new(),
                links: Vec::new(),
                partition: false,
            }),
        }
    }
    Ok(tables)
}

/// 목록 화면에 쓰는 나머지 정보. 한 테이블을 읽을 때는 필요 없다.
async fn details(tx: &Transaction<'_>, tables: &mut [TableInfo]) -> Result<(), DbError> {
    let mut found: HashMap<TableRef, &mut TableInfo> =
        tables.iter_mut().map(|info| (info.table.clone(), info)).collect();
    let named = |row: &Row, at: usize| -> Result<TableRef, DbError> {
        Ok(TableRef {
            schema: row.try_get(at).map_err(failed)?,
            name: row.try_get(at + 1).map_err(failed)?,
        })
    };
    // 둘 다 읽은 뒤에 채운다. 하나만 있으면 없는 것과 못 읽은 것을 구분할 수 없다.
    let details = tx.query(DETAILS, &[]).await.map_err(failed)?;
    let links = tx.query(LINKS, &[]).await.map_err(failed)?;
    for row in details {
        if let Some(info) = found.get_mut(&named(&row, 0)?) {
            let rows: Option<f64> = row.try_get(2).map_err(failed)?;
            info.rows = rows.map(|n| n as i64);
            info.indexed = row.try_get(3).map_err(failed)?;
            info.partition = row.try_get(4).map_err(failed)?;
        }
    }
    for row in links {
        if let Some(info) = found.get_mut(&named(&row, 0)?) {
            info.links.push(Link {
                to: named(&row, 2)?,
                columns: row.try_get(4).map_err(failed)?,
                to_columns: row.try_get(5).map_err(failed)?,
            });
        }
    }
    Ok(())
}

type Rows = (Vec<Vec<Value>>, Option<pgdesk_core::Stop>);

/// 서버가 형식에 맞는 값을 이진으로 주는 문장.
async fn read_portal(
    tx: &Transaction<'_>,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
    limits: Limits,
) -> Result<Rows, DbError> {
    let statement = tx.prepare(sql).await.map_err(failed)?;
    let portal = tx.bind(&statement, params).await.map_err(failed)?;
    let mut buffer = RowBuffer::new(limits);
    loop {
        let rows = tx.query_portal(&portal, BATCH).await.map_err(failed)?;
        let last = rows.len() < BATCH as usize;
        for row in rows {
            let cells = (0..row.len())
                .map(|i| {
                    let cell: Option<Cell> = row.try_get(i).map_err(failed)?;
                    Ok(cell.map_or(Value::Null, |c| c.0))
                })
                .collect::<Result<_, DbError>>()?;
            if !buffer.push(cells) {
                return Ok(buffer.finish());
            }
        }
        if last {
            return Ok(buffer.finish());
        }
    }
}

/// 그 밖의 형식이 섞인 조회. 커서에서 글자로 읽는다.
async fn read_cursor(
    tx: &Transaction<'_>,
    sql: &str,
    kinds: &[ColumnType],
    limits: Limits,
) -> Result<Rows, DbError> {
    // `execute` 도 한 문장만 받으므로 뒤에 다른 문장을 붙일 수 없다.
    let declare = format!("DECLARE pgdesk_cursor NO SCROLL CURSOR FOR {sql}");
    tx.execute(&declare, &[]).await.map_err(failed)?;
    let fetch = format!("FETCH FORWARD {BATCH} FROM pgdesk_cursor");
    let mut buffer = RowBuffer::new(limits);
    loop {
        let mut count = 0;
        for message in tx.simple_query(&fetch).await.map_err(failed)? {
            let SimpleQueryMessage::Row(row) = message else { continue };
            count += 1;
            let cells = kinds
                .iter()
                .enumerate()
                .map(|(i, kind)| {
                    let Some(text) = row.try_get(i).map_err(failed)? else {
                        return Ok(Value::Null);
                    };
                    match kind {
                        ColumnType::Bool => Ok(Value::Bool(text == "t")),
                        ColumnType::Int8 => {
                            text.parse().map(Value::Int).map_err(|_| DbError::Internal)
                        }
                        ColumnType::Text | ColumnType::Other => Ok(Value::Text(text.into())),
                    }
                })
                .collect::<Result<_, DbError>>()?;
            if !buffer.push(cells) {
                return Ok(buffer.finish());
            }
        }
        if count < BATCH {
            return Ok(buffer.finish());
        }
    }
}

impl DataSource for PgSource {
    fn tables(&mut self, ctx: &OpContext) -> Result<Vec<TableInfo>, DbError> {
        self.run(ctx, async |tx| {
            let mut tables = catalog(tx, None).await?;
            match details(tx, &mut tables).await {
                // 부가 정보라서 서버가 거절해도 목록은 보여 준다.
                Ok(()) | Err(DbError::Server { .. }) => Ok(tables),
                Err(error) => Err(error),
            }
        })
    }

    fn browse(&mut self, request: &BrowseRequest, ctx: &OpContext) -> Result<Page, DbError> {
        self.check_rows(request.limits)?;
        self.run(ctx, async |tx| {
            let info = catalog(tx, Some(&request.table)).await?.pop().ok_or_else(|| {
                DbError::InvalidRequest("테이블이 없거나 읽을 권한이 없습니다".into())
            })?;
            let query = browse_sql(&info, request)?;
            let params: Vec<&(dyn ToSql + Sync)> = query
                .params
                .iter()
                .map(|value| match value {
                    Value::Null => &None::<&str> as &(dyn ToSql + Sync),
                    Value::Bool(b) => b,
                    Value::Int(i) => i,
                    Value::Text(s) => s,
                })
                .collect();
            let (rows, stop) = read_portal(tx, &query.text, &params, request.limits).await?;
            let position = |name: &str| info.columns.iter().position(|c| c.name == name);
            let order = request.order(&info).into_iter().filter_map(position).collect();
            Ok(Page { key: info.key_positions(), order, columns: info.columns, rows, stop })
        })
    }

    fn run_read_only(
        &mut self,
        sql: &str,
        limits: Limits,
        ctx: &OpContext,
    ) -> Result<SqlOutcome, DbError> {
        self.check_rows(limits)?;
        let invalid = |m: &str| Err(DbError::InvalidRequest(m.into()));
        if sql.contains('\0') {
            return invalid("SQL 에 쓸 수 없는 문자가 있습니다");
        }
        if sql.trim_start().get(..4).is_some_and(|word| word.eq_ignore_ascii_case("copy")) {
            return invalid("COPY 는 지원하지 않습니다");
        }
        self.run(ctx, async |tx| {
            // 확장 프로토콜은 한 문장만 받는다. 여기서는 실행하지 않고 형식만 알아낸다.
            let statement = tx.prepare(sql).await.map_err(failed)?;
            if !statement.params().is_empty() {
                return invalid("$1 같은 파라미터는 쓸 수 없습니다. 값을 직접 적으세요");
            }
            let types: Vec<_> = statement.columns().iter().map(|c| c.type_().clone()).collect();
            let columns = statement
                .columns()
                .iter()
                .map(|c| Column {
                    name: c.name().into(),
                    ty: kind(c.type_()),
                    type_name: c.type_().name().into(),
                    nullable: true,
                })
                .collect();
            let (rows, stop) = if types.iter().all(native) {
                read_portal(tx, sql, &[], limits).await?
            } else {
                let kinds: Vec<_> = types.iter().map(kind).collect();
                read_cursor(tx, sql, &kinds, limits).await?
            };
            Ok(SqlOutcome { columns, rows, stop })
        })
    }

    fn can_write(&mut self, ctx: &OpContext) -> Result<bool, DbError> {
        self.run(ctx, async |tx| {
            tx.query_one(CAN_WRITE, &[]).await.map_err(failed)?.try_get(0).map_err(failed)
        })
    }
}
