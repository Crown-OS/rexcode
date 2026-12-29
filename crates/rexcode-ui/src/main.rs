use std::process::ExitCode;

use crownui::prelude::*;
use rexcode_ui::{Controller, ui};

fn main() -> ExitCode {
    let config = AppConfig::new("Rexcode")
        .app_id("dev.rexcode.Desktop")
        .size(1120, 760)
        .min_size(760, 520);
    let root = if std::env::args_os().skip(1).any(|a| a == "--classic") {
        ui::root_with_preferences(Controller::from_environment, ui::Store::from_environment())
            .boxed()
    } else {
        ui::root(Controller::from_environment).boxed()
    };
    match crownui::run(root, rexcode_ui::fonts::register(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rexcode: {error}");
            ExitCode::FAILURE
        }
    }
}
