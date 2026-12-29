//! 화면(UI)과 에이전트 인터페이스가 함께 쓰는 백엔드.
//!
//! 지금은 모의 데이터([`fake`])만 있다. 실제 PostgreSQL 어댑터는 [`DataSource`]를 구현해 붙인다.

mod client;
pub mod fake;
mod model;
mod query;
mod session;
mod source;

pub use client::{CancelHandle, Client, Pending};
pub use model::{
    Column, ColumnType, Link, Page, RowBuffer, SqlOutcome, Stop, TableInfo, TableRef, Value,
};
pub use query::{
    BrowseRequest, Filter, FilterOp, Sort, SqlQuery, browse_sql, parse_value, slow_reason,
};
pub use session::{Command, Event, Output, RequestId, Session};
pub use source::{DataSource, DbError, Limits, OpContext};
