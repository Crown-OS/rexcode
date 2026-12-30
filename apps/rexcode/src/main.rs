use rexcode_cli::{Engines, Launch};

fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--builtin-plugins-digest") {
        println!("{}", rexcode_engine::builtin_plugins_digest());
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("mcp-proxy") {
        return rexcode_mcp::proxy::run();
    }
    if let Some(result) = rexcode_mcp::cli::try_fast_path() {
        return result;
    }
    match rexcode_cli::run(rexcode_update::current_version(), Engines::InProcess) {
        Launch::Done(result) => result,
        Launch::Engine(command) => rexcode_app::run_engine_command(command),
        #[cfg(target_os = "linux")]
        Launch::Appshot => anyhow::bail!("Appshots are the desktop app's: open Rexcode and use its shortcut"),
        Launch::Window { .. } => anyhow::bail!(
            "this `rexcode` has no window: open the Rexcode app, or run `rexcode headless` for the engine alone"
        ),
    }
}
