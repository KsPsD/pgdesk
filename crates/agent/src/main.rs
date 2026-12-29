use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};
use pgdesk_agent::{Api, BrowseArgs, DescribeArgs, SqlArgs, TablesArgs, envelope, mcp};
use pgdesk_core::{Client, DbError};
use serde_json::Value as Json;
use std::io::{Read, Write};
use std::process::ExitCode;
use std::sync::Arc;

const MAX_SQL_BYTES: u64 = 1024 * 1024;

/// 읽기 전용 PostgreSQL 탐색 도구. --connection 이 없으면 모의 데이터를 읽는다.
///
/// 결과는 표준 출력에 JSON 한 줄로 나온다.
/// 종료 코드: 0 성공, 1 내부 오류, 2 잘못된 요청, 3 서버 오류, 4 시간 초과, 5 취소, 6 연결 실패나 끊김
#[derive(Parser)]
#[command(name = "pgdesk", version)]
struct Cli {
    /// ~/.config/pgdesk/connections.json 에 있는 연결 이름
    #[arg(long, global = true)]
    connection: Option<String>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 테이블 목록
    Tables {
        #[arg(long)]
        schema: Option<String>,
    },
    /// 테이블의 컬럼과 키
    Describe { schema: String, table: String },
    /// 필터로 행 읽기
    Browse {
        schema: String,
        table: String,
        /// 예: '{"column":"city","op":"eq","value":"가상시"}' (여러 번 쓰면 AND)
        #[arg(long = "filter", value_name = "JSON", value_parser = parse_json::<pgdesk_agent::FilterArg>)]
        filters: Vec<Shared<pgdesk_agent::FilterArg>>,
        /// 직전 결과의 next_after. 예: '[100]'
        #[arg(long, value_name = "JSON", value_parser = parse_json::<Vec<Json>>)]
        after: Option<Shared<Vec<Json>>>,
        /// 실행하지 않고 SQL 만 보기
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        bounds: Bounds,
    },
    /// 표준 입력에서 SQL 한 문장을 읽어 읽기 전용으로 실행
    ///
    /// 명령행 인자는 다른 프로세스와 셸 기록에 보이므로 SQL 을 인자로 받지 않는다.
    Sql {
        #[command(flatten)]
        bounds: Bounds,
    },
    /// 표준 입출력 MCP 서버
    Mcp,
}

#[derive(Args)]
struct Bounds {
    #[arg(long, default_value_t = 100)]
    max_rows: usize,
    #[arg(long, default_value_t = 65_536)]
    max_bytes: usize,
    #[arg(long, default_value_t = 4_096)]
    max_cell_bytes: usize,
    #[arg(long, default_value_t = 10_000)]
    timeout_ms: u64,
}

/// clap 은 복제할 수 있는 값만 받는다.
type Shared<T> = Arc<T>;

fn parse_json<T: serde::de::DeserializeOwned>(text: &str) -> Result<Shared<T>, &'static str> {
    serde_json::from_str(text).map(Arc::new).map_err(|_| "JSON 형식이 맞지 않습니다")
}

fn owned<T>(shared: Shared<T>) -> Result<T, DbError> {
    Arc::into_inner(shared).ok_or(DbError::Internal)
}

fn exit_code(error: &DbError) -> u8 {
    match error {
        DbError::Internal => 1,
        DbError::InvalidRequest(_) => 2,
        DbError::Server { .. } => 3,
        DbError::TimedOut => 4,
        DbError::Cancelled => 5,
        DbError::ConnectionLost | DbError::Connect(_) => 6,
    }
}

fn print(source: Option<&str>, result: &Result<Json, DbError>) -> ExitCode {
    // 받는 쪽이 먼저 닫아도 패닉하지 않는다.
    if writeln!(std::io::stdout(), "{}", envelope(source, result)).is_err() {
        return ExitCode::FAILURE;
    }
    result.as_ref().map_or_else(|e| ExitCode::from(exit_code(e)), |_| ExitCode::SUCCESS)
}

fn read_sql() -> Result<String, DbError> {
    let mut sql = String::new();
    std::io::stdin()
        .take(MAX_SQL_BYTES + 1)
        .read_to_string(&mut sql)
        .map_err(|_| DbError::InvalidRequest("SQL 을 UTF-8 로 읽지 못했습니다".into()))?;
    if sql.len() as u64 > MAX_SQL_BYTES {
        return Err(DbError::InvalidRequest("SQL 이 너무 깁니다".into()));
    }
    Ok(sql)
}

async fn run(api: &Api, command: Cmd) -> Result<Json, DbError> {
    match command {
        Cmd::Tables { schema } => api.tables(TablesArgs { schema }).await,
        Cmd::Describe { schema, table } => api.describe(DescribeArgs { schema, table }).await,
        Cmd::Browse { schema, table, filters, after, dry_run, bounds } => {
            api.browse(BrowseArgs {
                schema,
                table,
                filters: filters.into_iter().map(owned).collect::<Result<_, _>>()?,
                after: after.map(owned).transpose()?,
                max_rows: bounds.max_rows,
                max_bytes: bounds.max_bytes,
                max_cell_bytes: bounds.max_cell_bytes,
                timeout_ms: bounds.timeout_ms,
                dry_run,
            })
            .await
        }
        Cmd::Sql { bounds } => {
            api.sql(SqlArgs {
                sql: read_sql()?,
                max_rows: bounds.max_rows,
                max_bytes: bounds.max_bytes,
                max_cell_bytes: bounds.max_cell_bytes,
                timeout_ms: bounds.timeout_ms,
            })
            .await
        }
        Cmd::Mcp => Err(DbError::Internal),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            let _ = e.print();
            return ExitCode::SUCCESS;
        }
        // clap 의 오류 문구는 받은 인자를 되풀이하므로 쓰지 않는다.
        Err(_) => {
            return print(
                None,
                &Err(DbError::InvalidRequest(
                    "명령이나 인자가 맞지 않습니다. pgdesk help 를 보세요".into(),
                )),
            );
        }
    };
    let name = cli.connection.as_deref();
    let allowed = name.filter(|n| *n != "demo").map_or(Ok(()), |name| {
        pgdesk_postgres::Connection::load(name).and_then(|c| c.for_agents())
    });
    let (source, open) = match allowed.and_then(|()| pgdesk_postgres::open(name)) {
        Ok(opened) => opened,
        Err(error) => return print(cli.connection.as_deref(), &Err(error)),
    };
    let api = Arc::new(Api::new(source, Client::new(open)));
    if matches!(cli.command, Cmd::Mcp) {
        let input = tokio::io::BufReader::new(tokio::io::stdin());
        let served = mcp::serve(api, input, tokio::io::stdout()).await;
        // 표준 입력을 읽는 스레드가 남아 있어도 바로 끝낸다.
        std::process::exit(i32::from(served.is_err()));
    }
    let work = run(&api, cli.command);
    tokio::pin!(work);
    let result = tokio::select! {
        result = &mut work => result,
        _ = tokio::signal::ctrl_c() => {
            api.close();
            work.await
        }
    };
    print(Some(api.source()), &result)
}
