use std::process::Command;
use std::thread;

use slint::ComponentHandle;

use crate::MainWindow;

/// Start a background check and reflect the result in the Settings panel.
/// Network work never blocks the UI thread.
pub fn spawn_check(ui: &MainWindow, current: &'static str) {
    ui.set_update_busy(true);
    ui.set_update_status("Checking for updates…".into());
    let weak = ui.as_weak();

    thread::spawn(move || {
        let result = legend_update::check(current);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                apply_check(&ui, current, result);
            }
        });
    });
}

fn apply_check(
    ui: &MainWindow,
    current: &str,
    result: Result<Option<legend_update::AvailableUpdate>, legend_update::UpdateError>,
) {
    ui.set_update_busy(false);
    match result {
        Ok(Some(update)) => {
            ui.set_update_available(true);
            ui.set_update_version(format!("v{}", update.version).into());
            ui.set_update_status(format!("Legend {} is available.", update.version).into());
            ui.set_update_notes(update.notes.into());
            ui.set_update_release_url(update.page_url.into());
            ui.set_update_dmg_url(update.dmg_url.into());
            ui.set_update_checksum_url(update.checksum_url.into());
            ui.set_update_dmg_name(update.dmg_name.into());
            if ui.get_notice_text().is_empty() {
                ui.set_notice_text(
                    format!(
                        "Legend {} is available. Open Settings → Updates to get it.",
                        update.version
                    )
                    .into(),
                );
            }
        }
        Ok(None) => {
            clear_update(ui);
            ui.set_update_status(format!("Legend {current} is the latest version.").into());
        }
        Err(error) => {
            clear_update(ui);
            ui.set_update_status(error.to_string().into());
        }
    }
}

fn clear_update(ui: &MainWindow) {
    ui.set_update_available(false);
    ui.set_update_version("".into());
    ui.set_update_notes("".into());
    ui.set_update_release_url("".into());
    ui.set_update_dmg_url("".into());
    ui.set_update_checksum_url("".into());
    ui.set_update_dmg_name("".into());
}

/// Download and verify the update, then open the DMG so the user can install
/// it. Runs off the UI thread.
pub fn spawn_download(ui: &MainWindow) {
    let dmg_url = ui.get_update_dmg_url().to_string();
    let checksum_url = ui.get_update_checksum_url().to_string();
    let dmg_name = ui.get_update_dmg_name().to_string();
    if dmg_url.is_empty() || checksum_url.is_empty() || dmg_name.is_empty() {
        ui.set_update_status("Run the update check again before downloading.".into());
        return;
    }

    ui.set_update_busy(true);
    ui.set_update_status("Downloading update…".into());
    let weak = ui.as_weak();

    thread::spawn(move || {
        let result = legend_update::download(&dmg_url, &checksum_url, &dmg_name);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_update_busy(false);
                match result {
                    Ok(path) => {
                        ui.set_update_status(
                            "Update downloaded and verified. Opening the installer…".into(),
                        );
                        if Command::new("open").arg(&path).spawn().is_err() {
                            ui.set_update_status(
                                "Update downloaded and verified. Open it from the Downloads folder."
                                    .into(),
                            );
                        }
                    }
                    Err(error) => {
                        ui.set_update_status(error.to_string().into());
                    }
                }
            }
        });
    });
}

/// Open the public release page in the default browser.
pub fn open_release_page(ui: &MainWindow) {
    let url = ui.get_update_release_url();
    if url.starts_with("https://") {
        let _ = Command::new("open").arg(url.as_str()).spawn();
    }
}
