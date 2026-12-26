//! `rust-jarvis`（洛洛音乐）核心库入口：导出子模块并装配 Tauri 窗口、系统托盘与后台工作线程。

pub mod alarm;
pub mod config;
pub mod key_timer;
pub mod models;
pub mod ocr;
pub mod parser;
pub mod win32;

mod commands;
mod state;
mod workers;

use std::sync::Arc;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};

use crate::key_timer::Win32KeySender;
use crate::state::{lock_unpoisoned, update_and_emit_snapshot, AppState};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let shared_state = Arc::new(AppState::default());

    tauri::Builder::default()
        .manage(shared_state.clone())
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            let show_item = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
            let stop_alarm_item =
                MenuItem::with_id(app, "stop_alarm", "停止响铃", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出程序", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&show_item, &stop_alarm_item, &quit_item])?;

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .tooltip("洛洛音乐")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.unminimize();
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "stop_alarm" => {
                        let st = app.state::<Arc<AppState>>().inner().clone();
                        st.alarm.stop();
                        update_and_emit_snapshot(app, &st, |snap| {
                            snap.alarm_ringing = false;
                            snap.alarm_kind = None;
                        });
                    }
                    "quit" => {
                        let st = app.state::<Arc<AppState>>();
                        st.alarm.stop();
                        {
                            let mut kt = lock_unpoisoned(&st.key_timer);
                            let mut sender = Win32KeySender;
                            kt.stop(&mut sender, None);
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            if window.is_visible().unwrap_or(false) {
                                let _ = window.hide();
                            } else {
                                let _ = window.unminimize();
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            tray_builder.build(app)?;

            let handle = app.handle().clone();
            let worker_state = app.state::<Arc<AppState>>().inner().clone();
            workers::spawn_monitor_worker(handle.clone(), worker_state.clone());
            workers::spawn_key_timer_worker(handle, worker_state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::list_windows,
            commands::bind_window,
            commands::unbind_window,
            commands::set_roi,
            commands::set_chat_roi,
            commands::set_preview_enabled,
            commands::set_preview_target,
            commands::set_capture_mode,
            commands::set_ocr_device,
            commands::set_sound_enabled,
            commands::set_chat_sound_enabled,
            commands::stop_alarm,
            commands::start_window_pick,
            commands::get_key_timer_state,
            commands::save_key_timer_rules,
            commands::set_key_timer_send_mode,
            commands::set_key_timer_running,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
