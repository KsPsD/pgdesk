//! 에이전트용 인터페이스. CLI 와 MCP 가 같은 [`Api`] 를 쓴다.

mod api;
mod hub;
mod log;
pub mod mcp;

pub use api::{
    Api, BrowseArgs, DescribeArgs, FilterArg, SearchArgs, SortArg, SqlArgs, TablesArgs, envelope,
    parse_args,
};
pub use hub::{Hub, open};
