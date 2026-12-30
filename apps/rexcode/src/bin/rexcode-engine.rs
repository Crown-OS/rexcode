#![cfg_attr(windows, windows_subsystem = "windows")]

use rexcode_cli::{Engines, Launch};

fn main() -> anyhow::Result<()> {
    if let Some(result) = rexcode_mcp::cli::try_fast_path() {
        return result;
    }
    match std::env::args().nth(1).as_deref() {
        Some("--noop-browser") => Ok(()),
        Some("mcp-proxy") => rexcode_mcp::proxy::run(),
        Some("--version" | "-V") => {
            println!("rexcode-engine {}", rexcode_update::current_version());
            Ok(())
        }
        Some("--build-id") => {
            println!("{}", rexcode_engine::build_id());
            Ok(())
        }
        Some("--builtin-plugins-digest") => {
            println!("{}", rexcode_engine::builtin_plugins_digest());
            Ok(())
        }
        None => rexcode_app::background::run(),
        Some(_) => match rexcode_cli::run(rexcode_update::current_version(), Engines::InProcess) {
            Launch::Done(result) => result,
            Launch::Engine(command) => rexcode_app::run_engine_command(command),
            Launch::Window { .. } => {
                anyhow::bail!("rexcode-engine has no window: open the Rexcode app")
            }
            #[cfg(target_os = "linux")]
            Launch::Appshot => anyhow::bail!("rexcode-engine has no window: open the Rexcode app"),
        },
    }
}
