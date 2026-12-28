//! 에이전트용 인터페이스. CLI 와 MCP 가 같은 [`Api`] 를 쓴다.

mod api;
pub mod mcp;

pub use api::{
    Api, BrowseArgs, DescribeArgs, FilterArg, SqlArgs, TablesArgs, envelope, parse_args,
};
