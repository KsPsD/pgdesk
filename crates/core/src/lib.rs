//! 화면(UI)과 에이전트 인터페이스가 함께 쓰는 백엔드.
//!
//! 원본은 [`DataSource`] 뒤에 있다. 여기에는 모의 데이터([`fake`])만 있다.

mod client;
mod compare;
pub mod cost;
pub mod fake;
mod model;
mod privacy;
mod query;
mod relations;
mod session;
mod source;

pub use client::{CancelHandle, Client, Pending};
pub use compare::{Change, Side, TableDiff, compare, lacks_details};
pub use model::{
    Column, ColumnType, Link, Page, RowBuffer, SqlOutcome, Stop, TableInfo, TableRef, Value,
};
pub use privacy::is_private;
pub use query::{
    BrowseRequest, Filter, FilterOp, Sort, SqlQuery, browse_sql, parse_value, slow_reason,
};
pub use relations::{Relation, relations};
pub use session::{Command, Event, Output, RequestId, Session};
pub use source::{DataSource, DbError, Limits, OpContext};
