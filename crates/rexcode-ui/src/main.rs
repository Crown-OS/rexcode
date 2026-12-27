use std::process::ExitCode;

use crownui::prelude::AppConfig;
use rexcode_ui::{Controller, ui};

fn main() -> ExitCode {
    let config = AppConfig::new("Rexcode")
        .app_id("dev.rexcode.Desktop")
        .size(1120, 760)
        .min_size(760, 520);
    match crownui::run(ui::root(Controller::from_environment), config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rexcode: {error}");
            ExitCode::FAILURE
        }
    }
}
