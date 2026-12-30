use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};

mod controller;
mod updates;

slint::include_modules!();

/// Global hotkey actions set by the Carbon handler and collected by the UI
/// timer. Bit 0 toggles recording, bit 1 pauses or resumes.
const HOTKEY_RECORD: u32 = 1;
const HOTKEY_PAUSE: u32 = 2;
static HOTKEY_ACTIONS: AtomicU32 = AtomicU32::new(0);

/// Runs on the main thread from the Carbon hotkey handler. It must stay tiny:
/// record the action and let the UI timer perform it with the UI state.
extern "C" fn on_hotkey(action: u32) {
    let bit = match action {
        1 => HOTKEY_RECORD,
        2 => HOTKEY_PAUSE,
        _ => return,
    };
    HOTKEY_ACTIONS.fetch_or(bit, Ordering::SeqCst);
}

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
        ui.on_repair_permission(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            controller.borrow_mut().repair_screen_permission(&ui);
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_relaunch_requested(move || {
            if controller.borrow().relaunch() {
                let _ = slint::quit_event_loop();
            } else if let Some(ui) = weak.upgrade() {
                ui.set_notice_text("Could not relaunch Legend. Quit and reopen the app.".into());
            }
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
            if let Err(error) = controller.borrow_mut().open_output_folder(&ui) {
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
        ui.on_resolution_changed(move |index| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().on_resolution_changed(&ui, index);
            }
        });
    }
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_custom_resolution_changed(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().on_custom_resolution_changed(&ui);
            }
        });
    }
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_fps_value_changed(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().refresh_preflight(&ui);
            }
        });
    }
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_bitrate_changed(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().refresh_preflight(&ui);
            }
        });
    }
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_codec_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().refresh_preflight(&ui);
            }
        });
    }
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_settings_changed(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().on_settings_changed(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_live_settings_changed(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().on_live_settings_changed(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_live_test_requested(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().test_live_connection(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_live_forget_key_requested(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().forget_live_key(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_stop_live_requested(move || {
            if let Some(ui) = weak.upgrade() {
                if let Err(error) = controller.borrow_mut().stop_live(&ui) {
                    ui.set_error_text(error.into());
                }
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_performance_changed(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().on_performance_changed(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_open_last_recording(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow().open_last_recording(false) {
                ui.set_error_text(error.into());
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_reveal_last_recording(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow().open_last_recording(true) {
                ui.set_error_text(error.into());
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_copy_last_path(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow().copy_last_path(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_open_recent(move |index| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow().open_recent(&ui, index);
            }
        });
    }

    {
        let weak = ui.as_weak();
        ui.on_check_updates_requested(move || {
            if let Some(ui) = weak.upgrade() {
                updates::spawn_check(&ui, env!("CARGO_PKG_VERSION"));
            }
        });
    }

    {
        let weak = ui.as_weak();
        ui.on_download_update(move || {
            if let Some(ui) = weak.upgrade() {
                updates::spawn_download(&ui);
            }
        });
    }

    {
        let weak = ui.as_weak();
        ui.on_open_release_notes(move || {
            if let Some(ui) = weak.upgrade() {
                updates::open_release_page(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_update_auto_changed(move |enabled| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().set_auto_update_check(&ui, enabled);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_session_mode_changed(move |index| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().on_session_mode_changed(&ui, index);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_signin_requested(move |provider| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().signin_requested(&ui, provider);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_signout_requested(move |provider| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().signout_requested(&ui, provider);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_meta_target_changed(move |target| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().meta_target_changed(&ui, target);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_signin_setup_requested(move |provider| {
            if let Some(ui) = weak.upgrade() {
                controller
                    .borrow_mut()
                    .signin_setup_requested(&ui, provider);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_signin_setup_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().signin_setup_cancelled(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_signin_setup_save(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().signin_setup_saved(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_signin_setup_open_url(move |provider| {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().signin_setup_open_url(&ui, provider);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_take_screenshot_requested(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow_mut().take_screenshot(&ui) {
                ui.set_error_text(error.into());
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_reveal_screenshot_requested(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow().reveal_screenshot(&ui);
            }
        });
    }

    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        ui.on_copy_diagnostics_requested(move || {
            if let Some(ui) = weak.upgrade() {
                controller.borrow_mut().copy_diagnostics(&ui);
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
                // Keep the setup window visible while the MP4 is finalized.
                // If the encoder hangs, the user still has a window to see the
                // state and quit instead of leaving an invisible process.
                controller.mark_closing();
                return CloseRequestResponse::KeepWindowShown;
            }
            if controller.is_finalizing() {
                controller.mark_closing();
                return CloseRequestResponse::KeepWindowShown;
            }
            let _ = slint::quit_event_loop();
            CloseRequestResponse::HideWindow
        });
    }

    let timer = Timer::default();
    {
        let controller = controller.clone();
        let weak = ui.as_weak();
        let mut tick_count: u32 = 0;
        timer.start(TimerMode::Repeated, Duration::from_millis(500), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            tick_count = tick_count.wrapping_add(1);
            if tick_count.is_multiple_of(4) && !ui.get_permission_granted() {
                controller.borrow_mut().poll_screen_permission(&ui);
            }
            controller.borrow_mut().tick(&ui);

            // Global hotkeys (Option-Command-R and Option-Command-P) are
            // drained here so they use the same validated start/stop paths as
            // the buttons. The Carbon handler itself only sets a flag.
            let actions = HOTKEY_ACTIONS.swap(0, Ordering::SeqCst);
            if actions != 0 {
                let mut ctl = controller.borrow_mut();
                if actions & HOTKEY_RECORD != 0 {
                    if ctl.is_recording() {
                        if let Err(error) = ctl.stop() {
                            ui.set_error_text(error.into());
                        }
                    } else if !ctl.is_finalizing() {
                        if let Err(error) = ctl.start_from_ui(&ui) {
                            ui.set_recording(false);
                            ui.set_error_text(error.into());
                        }
                    }
                }
                if actions & HOTKEY_PAUSE != 0 && ctl.can_toggle_pause() {
                    if let Err(error) = ctl.toggle_pause() {
                        ui.set_error_text(error.into());
                    }
                }
            }

            if controller.borrow().should_exit() {
                let _ = slint::quit_event_loop();
            }
        });
    }

    // A non-blocking launch check keeps updates visible without delaying the
    // window. The Settings switch turns it off and the request carries no
    // account or recording data.
    if ui.get_check_updates() {
        updates::spawn_check(&ui, env!("CARGO_PKG_VERSION"));
    }

    // System-wide hotkeys work while another app is frontmost and need no
    // Accessibility access. Option-Command-R toggles recording;
    // Option-Command-P pauses or resumes.
    if !legend_platform_macos::register_hotkeys(on_hotkey) {
        eprintln!("legend: global hotkeys could not be registered");
    }

    ui.run()?;
    legend_platform_macos::unregister_hotkeys();
    drop(timer);
    Ok(())
}
