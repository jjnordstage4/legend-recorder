#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};

mod controller;

slint::include_modules!();

fn main() -> anyhow::Result<()> {
    let ui = MainWindow::new()?;
    let hud = HudWindow::new()?;
    hud.hide()?;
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
        ui.on_repair_permission(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().repair_screen_permission(&ui);
        });
    }

    {
        let controller = controller.clone();
        ui.on_relaunch_requested(move || {
            controller.borrow().relaunch();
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

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_source_mode_changed(move |mode| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().on_source_mode_changed(&ui, mode);
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_window_changed(move |index| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().on_window_changed(&ui, index);
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_area_changed(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().on_area_changed(&ui);
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_resolution_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow().refresh_preflight(&ui);
            }
        });
    }
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_fps_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow().refresh_preflight(&ui);
            }
        });
    }
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_codec_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow().refresh_preflight(&ui);
            }
        });
    }
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_hardware_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow().refresh_preflight(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        hud.on_stop_requested(move || {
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
        hud.on_pause_requested(move || {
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
        ui.window().on_close_requested(move || {
            let mut controller = controller.borrow_mut();
            if controller.is_recording() {
                if let Err(error) = controller.stop() {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_error_text(error.into());
                    }
                    return CloseRequestResponse::KeepWindowShown;
                }
            }
            CloseRequestResponse::HideWindow
        });
    }

    let timer = Timer::default();
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        let hud_weak = hud.as_weak();
        let mut tick_count: u32 = 0;
        timer.start(TimerMode::Repeated, Duration::from_millis(500), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let Some(hud) = hud_weak.upgrade() else {
                return;
            };
            tick_count = tick_count.wrapping_add(1);
            if tick_count.is_multiple_of(4) && !ui.get_permission_granted() {
                controller.borrow_mut().poll_screen_permission(&ui);
            }
            controller.borrow_mut().tick(&ui, &hud);
        });
    }

    ui.run()?;
    drop(timer);
    Ok(())
}
