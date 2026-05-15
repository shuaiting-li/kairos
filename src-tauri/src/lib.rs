mod ai;
mod calendar;
mod commands;
mod db;
pub mod debug_cli;
mod email;
mod extractor;
mod models;
mod oauth;
mod scheduler;
mod state;

use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Manager,
};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            commands::load_dashboard,
            commands::analyze_email,
            commands::approve_action,
            commands::decline_action,
            commands::reset_demo_data,
            commands::list_accounts,
            commands::connect_google_account,
            commands::disconnect_google_account,
            commands::sync_gmail_account,
            commands::analyze_gmail_account,
            commands::sync_google_calendars,
            commands::check_calendar_conflicts,
        ])
        .setup(|app| {
            let pool = tauri::async_runtime::block_on(db::connect(app.handle()))
                .map_err(std::io::Error::other)?;
            app.manage(state::AppState::new(pool.clone()));

            oauth::init();
            email::init();
            calendar::init();
            ai::init();
            scheduler::init(pool);

            let show = MenuItem::with_id(app, "show", "Show Window", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;

            TrayIconBuilder::new()
                .tooltip("Kairos")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
