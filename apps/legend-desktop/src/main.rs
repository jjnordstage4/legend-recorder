#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::{Timer, TimerMode};

mod controller;

slint::include_modules!();

fn main() -> anyhow::Result<()> {
    let ui = MainWindow::new()?;
    let controller = Rc::new(RefCell::new(
        controller::Controller::new().map_err(anyhow::Error::msg)?,
    ));

    controller.borrow_mut().populate_ui(&ui);

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_start_requested(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow_mut().start_from_ui(&ui) {
                ui.set_recording(false);
                ui.set_error_text(error.into());
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_stop_requested(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow_mut().stop() {
                ui.set_error_text(error.into());
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_pause_requested(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow_mut().toggle_pause() {
                ui.set_error_text(error.into());
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_grant_permission(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().grant_screen_permission(&ui);
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_grant_microphone(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().grant_microphone_permission(&ui);
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_refresh_requested(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().refresh_capabilities(&ui);
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_open_folder(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow().open_output_folder() {
                ui.set_error_text(error.into());
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_display_changed(move |index| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().on_display_changed(&ui, index);
        });
    }

    let timer = Timer::default();
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().tick(&ui);
        });
    }

    ui.run()?;
    drop(timer);
    Ok(())
}
