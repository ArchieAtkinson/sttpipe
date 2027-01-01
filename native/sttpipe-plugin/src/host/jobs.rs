use mlua::{Lua, Table};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub argv: Vec<String>,
    #[serde(default)]
    pub session: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobResult {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
    pub timed_out: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOptions {
    pub stdin: Option<String>,
    pub timeout_ms: Option<u64>,
    pub env: Option<Vec<(String, String)>>,
}

pub(super) fn result_to_lua(lua: &Lua, result: &JobResult) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("stdout", result.stdout.as_str())?;
    table.set("stderr", result.stderr.as_str())?;
    table.set("code", result.code)?;
    table.set("timed_out", result.timed_out)?;
    table.set("error", result.error.clone())?;
    Ok(table)
}

pub fn job_to_lua(lua: &Lua, job: &Job) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("id", job.id)?;
    table.set("argv", job.argv.clone())?;
    Ok(table)
}

pub fn result_to_lua_table(lua: &Lua, result: &JobResult) -> mlua::Result<Table> {
    result_to_lua(lua, result)
}
