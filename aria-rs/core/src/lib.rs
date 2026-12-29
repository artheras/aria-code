//! Reusable agent logic without terminal, filesystem, subprocess or HTTP dependencies.
//! Hosts execute tools and provide their outcomes; this crate does not grant permissions.
pub mod conversation;
pub mod execution;
pub mod journal;
pub mod response;
pub mod tool_loop;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: Value,
}
