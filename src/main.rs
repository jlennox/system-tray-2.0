#![windows_subsystem = "windows"]

#[macro_use]
mod logging;

mod app;
mod app_icon;
mod chevron;
mod controller;
mod flyout;
mod gdi;
mod hook_library;
mod hotkey;
mod hotkey_dialog;
mod icon_events;
mod icon_store;
mod process_info;
mod promotion;
mod rows;
mod settings;
mod snapshot;
mod startup;
mod theme;
mod tray_observer;
mod tray_protocol;
mod win;

use std::path::PathBuf;

use app::{Mode, Options};

fn main() {
    std::panic::set_hook(Box::new(|panic_info| {
        let message = format!(
            "System Tray 2.0 crashed: {panic_info}\n\n{}",
            std::backtrace::Backtrace::force_capture()
        );
        log_error!("{message}");
        win::show_error(&message);
    }));

    let options = match parse_options(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => fail(&error),
    };
    // Checked before the log starts so a second launch doesn't rotate the
    // running instance's log.
    let single_instance = match app::SingleInstance::acquire() {
        Ok(Some(instance)) => instance,
        Ok(None) => {
            if let Err(error) = controller::show_list_in_running_instance() {
                fail(&error);
            }
            return;
        }
        Err(error) => fail(&error),
    };
    logging::init();
    if let Err(error) = app::run(options) {
        fail(&error);
    }
    drop(single_instance);
    log_info!("exit: ok");
}

fn fail(message: &str) -> ! {
    log_error!("exit: fatal {message}");
    win::show_error(message);
    std::process::exit(1);
}

fn parse_options(mut arguments: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options { mode: Mode::Normal, settings_path: None };
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--snapshot" => {
                let directory = arguments.next().ok_or("--snapshot needs a directory.")?;
                options.mode = Mode::Snapshot { directory: PathBuf::from(directory) };
            }
            // Run-key entries written by earlier builds still pass this; starting quietly is now the default.
            "--background" => {}
            "--settings" => {
                let path = arguments.next().ok_or("--settings needs a file path.")?;
                options.settings_path = Some(PathBuf::from(path));
            }
            other => return Err(format!("Unknown argument: {other}")),
        }
    }
    Ok(options)
}
