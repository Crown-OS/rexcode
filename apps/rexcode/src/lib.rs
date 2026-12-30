#[cfg(target_os = "macos")]
pub mod allocator;
pub mod auth_cli;
pub mod background;
pub mod crash;
pub mod engine_commands;
pub mod ipc_cli;
pub mod mcp_cli;
pub mod plugin_cli;

pub use engine_commands::run_engine_command;
pub use rexcode_cli::{
    DEFAULT_EDGE_URL, DEFAULT_WORKOS_CLIENT_ID, edge_url_from_env, init_logging,
    long_running_setup, open_log_file, paths, workos_client_id_from_env,
};

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: allocator::Allocator = allocator::Allocator;

pub fn engine_config_from_env() -> rexcode_engine::EngineConfig {
    #[cfg(target_os = "macos")]
    rexcode_engine::heap::set_trim(allocator::trim);
    let edge_token = std::env::var("REXCODE_EDGE_TOKEN").ok();
    rexcode_engine::EngineConfig {
        data_dir: paths::data_dir(),
        edge_url: edge_url_from_env(),
        ipc_port: rexcode_cli::ipc_port_from_env(),
        default_harness: harness_from_env(),
        org_id: std::env::var("REXCODE_ORG_ID").ok(),
        workos_client_id: workos_client_id_from_env(&edge_token),
        edge_token,
    }
}

pub fn harness_from_env() -> rexcode_engine::HarnessId {
    match std::env::var("REXCODE_HARNESS").as_deref().map(str::trim) {
        Ok("mock") => rexcode_engine::HarnessId::Mock,
        Ok("codex") => rexcode_engine::HarnessId::Codex,
        Ok("cursor") => rexcode_engine::HarnessId::Cursor,
        Ok("devin") => rexcode_engine::HarnessId::Devin,
        Ok("grok") => rexcode_engine::HarnessId::Grok,
        Ok("hermes") => rexcode_engine::HarnessId::Hermes,
        Ok("pi") => rexcode_engine::HarnessId::Pi,
        Ok("omp") => rexcode_engine::HarnessId::Omp,
        Ok("antigravity") => rexcode_engine::HarnessId::Antigravity,
        Ok("muse") => rexcode_engine::HarnessId::Muse,
        _ => rexcode_engine::HarnessId::ClaudeCode,
    }
}

pub fn run_mcp() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut config = rexcode_mcp::McpConfig::from_env();
    config.data_dir.get_or_insert_with(paths::data_dir);
    runtime.block_on(rexcode_mcp::run(config))
}
