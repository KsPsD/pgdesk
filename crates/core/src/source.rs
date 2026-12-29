use crate::{BrowseRequest, Page, SqlOutcome, TableInfo};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_rows: usize,
    pub max_bytes: usize,
}

impl Limits {
    pub const HARD_MAX_ROWS: usize = 1_000;
    pub const HARD_MAX_BYTES: usize = 8 * 1024 * 1024;

    /// 한 요청이 쓸 수 있는 가장 긴 실행 시간.
    pub const HARD_MAX_TIMEOUT: Duration = Duration::from_secs(60);

    pub fn validate(self) -> Result<(), DbError> {
        if (1..=Self::HARD_MAX_ROWS).contains(&self.max_rows)
            && (1..=Self::HARD_MAX_BYTES).contains(&self.max_bytes)
        {
            Ok(())
        } else {
            Err(DbError::InvalidRequest("행 또는 바이트 한도가 허용 범위를 벗어났습니다".into()))
        }
    }
}

/// 오류 문구에는 SQL 본문, 필터 값, 접속 정보를 넣지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbError {
    Cancelled,
    TimedOut,
    ConnectionLost,
    /// 처음부터 연결하지 못했다. 이유는 정해진 문구만 쓴다.
    Connect(&'static str),
    Server {
        sqlstate: String,
        message: String,
    },
    InvalidRequest(String),
    Internal,
}

impl DbError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timeout",
            Self::ConnectionLost => "connection_lost",
            Self::Connect(_) => "connect_failed",
            Self::Server { .. } => "server_error",
            Self::InvalidRequest(_) => "invalid_request",
            Self::Internal => "internal",
        }
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("취소했습니다"),
            Self::TimedOut => f.write_str("제한 시간을 넘겨 중단했습니다"),
            Self::ConnectionLost => {
                f.write_str("연결이 끊겼습니다. 자동으로 다시 실행하지 않습니다")
            }
            Self::Connect(reason) => f.write_str(reason),
            Self::Server { sqlstate, message } => write!(f, "서버 오류 {sqlstate}: {message}"),
            Self::InvalidRequest(message) => f.write_str(message),
            Self::Internal => f.write_str("내부 오류로 작업을 끝내지 못했습니다"),
        }
    }
}

impl std::error::Error for DbError {}

/// 실행 중인 작업에 전달하는 취소 신호와 마감.
#[derive(Debug, Clone)]
pub struct OpContext {
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) deadline: Instant,
}

impl OpContext {
    /// 취소는 그대로 따르고 마감만 미룬 것. 실행 전 접속을 기다린 시간을 돌려줄 때 쓴다.
    pub fn extended(&self, by: Duration) -> Self {
        Self { cancel: self.cancel.clone(), deadline: self.deadline + by }
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub fn check(&self) -> Result<(), DbError> {
        if self.cancel.load(Ordering::SeqCst) {
            Err(DbError::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(DbError::TimedOut)
        } else {
            Ok(())
        }
    }
}

/// 데이터 원본. UI와 에이전트는 이 뒤에 무엇이 있는지 모른다.
pub trait DataSource: Send + 'static {
    fn tables(&mut self, ctx: &OpContext) -> Result<Vec<TableInfo>, DbError>;
    fn browse(&mut self, request: &BrowseRequest, ctx: &OpContext) -> Result<Page, DbError>;
    /// 읽기 전용 트랜잭션에서 한 문장을 실행한다. 쓰기 실행은 아직 인터페이스에 없다.
    fn run_read_only(
        &mut self,
        sql: &str,
        limits: Limits,
        ctx: &OpContext,
    ) -> Result<SqlOutcome, DbError>;
    /// 계정에 쓰기나 관리 권한이 있는지. 화면의 경고에 쓴다.
    fn can_write(&mut self, ctx: &OpContext) -> Result<bool, DbError>;
}

impl DataSource for Box<dyn DataSource> {
    fn tables(&mut self, ctx: &OpContext) -> Result<Vec<TableInfo>, DbError> {
        (**self).tables(ctx)
    }
    fn browse(&mut self, request: &BrowseRequest, ctx: &OpContext) -> Result<Page, DbError> {
        (**self).browse(request, ctx)
    }
    fn run_read_only(
        &mut self,
        sql: &str,
        limits: Limits,
        ctx: &OpContext,
    ) -> Result<SqlOutcome, DbError> {
        (**self).run_read_only(sql, limits, ctx)
    }
    fn can_write(&mut self, ctx: &OpContext) -> Result<bool, DbError> {
        (**self).can_write(ctx)
    }
}
