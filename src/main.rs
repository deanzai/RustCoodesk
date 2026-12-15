#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--watch-icons") {
        if let (Some(pid), Some(visible)) = (
            args.next().and_then(|s| s.parse().ok()),
            args.next().and_then(|s| s.parse().ok()),
        ) {
            rust_coodesk::desktop::visibility::watch(pid, visible);
        }
        return;
    }
    rust_coodesk::logging::init();

    let args: Vec<String> = std::env::args().collect();
    let inv = rust_coodesk::lifecycle::parse_cli_args(&args);

    if let Some(exit_code) = rust_coodesk::lifecycle::execute_cli_action(&inv) {
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
        return;
    }

    if inv.action == rust_coodesk::lifecycle::CliAction::SmokeCheck {
        let cfg = rust_coodesk::config::AppConfig::load_or_default();
        let desktop = rust_coodesk::desktop::shell::enumerate_desktop_items(true);
        let handles = rust_coodesk::desktop::host::find_desktop_handles(false);
        println!(
            "smoke-ok: desktop_items={} categories={} boxes={} progman_valid={} defview_valid={}",
            desktop.len(),
            cfg.categories.len(),
            cfg.boxes.len(),
            !handles.progman.0.is_null(),
            !handles.def_view.0.is_null(),
        );
        return;
    }

    let mut skip_startup_organize = false;
    if inv.action == rust_coodesk::lifecycle::CliAction::RestoreCoodesker {
        let mut cfg = rust_coodesk::config::AppConfig::load_or_default();
        let backups = rust_coodesk::config::coodesker_import::discover_coodesker_backups();
        if let Some((title, path)) = backups.into_iter().next() {
            let _ = cfg.create_layout_backup(true);
            let legacy_rules = rust_coodesk::desktop::watcher::import_legacy_coodesker_rules();
            if !legacy_rules.is_empty() {
                cfg.categories = legacy_rules;
            }
            cfg.general.hide_desktop_icons = false;
            cfg.general.show_boxes = true;
            match cfg.apply_layout(&path) {
                Ok(()) => {
                    skip_startup_organize = true;
                    rust_coodesk::log_info!(
                        "CLI restored Coodesker backup '{title}' ({} boxes)",
                        cfg.boxes.len()
                    );
                }
                Err(e) => rust_coodesk::log_error!("CLI restore failed: {e}"),
            }
        }
    }

    rust_coodesk::app::run_app_ex(skip_startup_organize);
}
