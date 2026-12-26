//! `rust-jarvis`（洛洛音乐）核心库入口：初始化启动诊断与异常捕获、导出子模块并装配 Tauri 运行时。

pub mod alarm;
pub mod config;
pub mod diag;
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
    diag::init();
    diag::log_step("加载配置文件与初始化共享状态...");
    let shared_state = Arc::new(AppState::default());

    diag::log_step("初始化 Tauri Builder 与主窗口事件...");
    let builder = tauri::Builder::default()
        .manage(shared_state.clone())
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            diag::log_step("进入 Tauri setup：构建托盘菜单与启动后台工作线程...");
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
            diag::log_step("Tauri setup 完成，后台监控与计时线程已启动");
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
            commands::set_key_timer_hotkey,
            commands::set_hotkey_recording,
            commands::set_key_timer_running,
        ]);

    diag::log_step("启动 Tauri WebView2 事件循环...");
    if let Err(err) = builder.run(tauri::generate_context!()) {
        let msg = format!(
            "程序初始化或 WebView2 界面加载失败，请确认：\n\
             1. 系统已安装 64 位 (x64) Microsoft Edge WebView2 Runtime\n\
             2. 压缩包全部文件与 DLL 已完整解压到同一目录\n\n\
             错误详情: {err}\n\n\
             诊断日志位置:\n{}\n{}",
            diag::startup_log_path_display(),
            diag::crash_log_path_display()
        );
        diag::log_error(&msg);
        diag::show_fatal_dialog("洛洛音乐 - 启动失败", &msg);
    }
}
