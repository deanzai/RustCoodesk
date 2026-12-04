use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;

use crate::config::AppConfig;
use crate::desktop::watcher::set_auto_start;

/// Original Coodesker single-instance named mutex verified at `0x140122ce0`.
pub const ORIGINAL_SINGLE_INSTANCE_MUTEX: &str = "Local\\{7ACB02D0-75EA-4DE0-A03B-F8D46C28BC5B}";

/// Owned handle to the single-instance Windows named mutex.
pub struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            // SAFETY: `self.0` was returned by `CreateMutexW` and is owned solely by this guard.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Acquires `Local\{7ACB02D0-75EA-4DE0-A03B-F8D46C28BC5B}` (with `bInitialOwner = TRUE`),
/// returning `None` if `GetLastError() == ERROR_ALREADY_EXISTS` (`0xb7`).
pub fn acquire_single_instance_mutex(name: &str) -> Option<SingleInstanceGuard> {
    let wide = HSTRING::from(name);
    // SAFETY: `wide` is null-terminated and valid for the duration of `CreateMutexW`.
    unsafe {
        let Ok(handle) = CreateMutexW(None, true, PCWSTR(wide.as_ptr())) else {
            return None;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return None;
        }
        Some(SingleInstanceGuard(handle))
    }
}

/// Action verb dispatched by `FUN_1401231f0` plus native Rust CLI shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliAction {
    Gui = 0,
    CreateSchedulerTask = 1,
    DeleteSchedulerTask = 2,
    InstService = 3,
    UninstService = 4,
    RunService = 5,
    StartService = 6,
    ActivateOffline = 7,
    DeactivateOffline = 8,
    SmokeCheck = 100,
    RestoreCoodesker = 101,
    ElevatedMove = 102,
    RestoreCabinet = 103,
}

/// Parsed options from `getopt_w(..., L"f::w::t::p::d::s::")` (`FUN_140123a10`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliOptions {
    pub f_flag: Option<String>,
    pub w_flag: Option<String>,
    pub t_flag: Option<String>,
    pub p_flag: Option<String>,
    pub d_flag: Option<String>,
    pub s_flag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliInvocation {
    pub action: CliAction,
    pub options: CliOptions,
    pub schedule_mode: bool,
    pub positional: Vec<String>,
}

/// Case-insensitive match of the 8 Coodesker action verbs verified at `FUN_1401231f0`.
pub fn classify_cli_verb(verb: &str) -> Option<CliAction> {
    if verb.eq_ignore_ascii_case("createSchedulerTask") {
        Some(CliAction::CreateSchedulerTask)
    } else if verb.eq_ignore_ascii_case("deleteSchedulerTask") {
        Some(CliAction::DeleteSchedulerTask)
    } else if verb.eq_ignore_ascii_case("instService") {
        Some(CliAction::InstService)
    } else if verb.eq_ignore_ascii_case("uninstService") {
        Some(CliAction::UninstService)
    } else if verb.eq_ignore_ascii_case("service") {
        Some(CliAction::RunService)
    } else if verb.eq_ignore_ascii_case("startService") {
        Some(CliAction::StartService)
    } else if verb.eq_ignore_ascii_case("activate") {
        Some(CliAction::ActivateOffline)
    } else if verb.eq_ignore_ascii_case("deactivate") {
        Some(CliAction::DeactivateOffline)
    } else {
        None
    }
}

/// Parses Windows CLI arguments matching `FUN_140123a10` (`f::w::t::p::d::s::`) and `FUN_1401231f0`.
pub fn parse_cli_args(args: &[String]) -> CliInvocation {
    let mut options = CliOptions::default();
    let mut action = CliAction::Gui;
    let mut positional = Vec::new();
    let mut i = 1usize; // skip argv[0]

    while i < args.len() {
        let arg = &args[i];
        if arg == "--smoke-check" {
            action = CliAction::SmokeCheck;
            i += 1;
            continue;
        }
        if arg == "--restore-coodesker" {
            if action == CliAction::Gui {
                action = CliAction::RestoreCoodesker;
            }
            i += 1;
            continue;
        }
        if arg == "--elevated-move" {
            action = CliAction::ElevatedMove;
            if i + 1 < args.len() {
                i += 1;
                positional.push(args[i].clone());
            }
            i += 1;
            continue;
        }
        if arg == "--restore-cabinet" {
            action = CliAction::RestoreCabinet;
            i += 1;
            continue;
        }
        if let Some(rest) = arg.strip_prefix('-') {
            if let Some(opt_char) = rest.chars().next() {
                if matches!(opt_char, 'f' | 'w' | 't' | 'p' | 'd' | 's') {
                    let inline_val = &rest[opt_char.len_utf8()..];
                    let val = if !inline_val.is_empty() {
                        inline_val.to_string()
                    } else if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                        // Only consume next token if it is not itself a known action verb
                        if classify_cli_verb(&args[i + 1]).is_none() {
                            i += 1;
                            args[i].clone()
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    match opt_char {
                        'f' => options.f_flag = Some(val),
                        'w' => options.w_flag = Some(val),
                        't' => options.t_flag = Some(val),
                        'p' => options.p_flag = Some(val),
                        'd' => options.d_flag = Some(val),
                        's' => options.s_flag = Some(val),
                        _ => {}
                    }
                    i += 1;
                    continue;
                }
            }
        }

        if let Some(verb_action) = classify_cli_verb(arg) {
            if action == CliAction::Gui {
                action = verb_action;
            }
        } else {
            positional.push(arg.clone());
        }
        i += 1;
    }

    let schedule_mode = options
        .f_flag
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("schedule"));

    CliInvocation {
        action,
        options,
        schedule_mode,
        positional,
    }
}

/// Executes non-GUI CLI subcommands cleanly offline (`Some(exit_code)`), or returns `None` to launch GUI.
pub fn execute_cli_action(inv: &CliInvocation) -> Option<i32> {
    match inv.action {
        CliAction::CreateSchedulerTask => {
            let ok = set_auto_start(true);
            crate::log_info!("CLI createSchedulerTask -> user-level autostart enabled={ok}");
            Some(i32::from(!ok))
        }
        CliAction::DeleteSchedulerTask => {
            let ok = set_auto_start(false);
            crate::log_info!("CLI deleteSchedulerTask -> user-level autostart disabled={ok}");
            Some(i32::from(!ok))
        }
        CliAction::InstService
        | CliAction::UninstService
        | CliAction::RunService
        | CliAction::StartService => {
            crate::log_info!(
                "CLI service command {:?} disabled in injection-free Rust build (offline parity no-op)",
                inv.action
            );
            Some(0)
        }
        CliAction::ActivateOffline => {
            let mut cfg = AppConfig::load_or_default();
            cfg.advanced.offline_activated = true;
            let res = cfg.save();
            crate::log_info!(
                "CLI activate -> offline license enabled (saved={:?})",
                res.is_ok()
            );
            Some(0)
        }
        CliAction::DeactivateOffline => {
            let mut cfg = AppConfig::load_or_default();
            cfg.advanced.offline_activated = false;
            let res = cfg.save();
            crate::log_info!(
                "CLI deactivate -> offline license disabled (saved={:?})",
                res.is_ok()
            );
            Some(0)
        }
        CliAction::ElevatedMove => {
            let Some(manifest) = inv.positional.first() else {
                return Some(1);
            };
            match crate::desktop::cabinet::execute_move_manifest_file(std::path::Path::new(
                manifest,
            )) {
                Ok(n) => {
                    crate::log_info!("Elevated move completed ({n} items)");
                    Some(0)
                }
                Err(e) => {
                    crate::log_error!("Elevated move error: {e}");
                    Some(1)
                }
            }
        }
        CliAction::RestoreCabinet => {
            let layout = crate::desktop::cabinet::CabinetLayout::live();
            let restored = crate::desktop::cabinet::restore_cabinet_items_to_desktop(
                windows::Win32::Foundation::HWND::default(),
                &layout,
                None,
                true,
            );
            crate::log_info!(
                "CLI --restore-cabinet restored {} items back to desktop",
                restored.len()
            );
            Some(0)
        }
        CliAction::Gui | CliAction::SmokeCheck | CliAction::RestoreCoodesker => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parser_matches_coodesker_verbs_and_getopt_flags() {
        let args = vec![
            "coodesker-x64.exe".to_string(),
            "-fschedule".to_string(),
            "-tlimited".to_string(),
            "-sAlice".to_string(),
        ];
        let inv = parse_cli_args(&args);
        assert_eq!(inv.action, CliAction::Gui);
        assert!(inv.schedule_mode);
        assert_eq!(inv.options.f_flag.as_deref(), Some("schedule"));
        assert_eq!(inv.options.t_flag.as_deref(), Some("limited"));
        assert_eq!(inv.options.s_flag.as_deref(), Some("Alice"));

        for (verb, expected) in [
            ("CREATESCHEDULERTASK", CliAction::CreateSchedulerTask),
            ("deleteSchedulerTask", CliAction::DeleteSchedulerTask),
            ("instService", CliAction::InstService),
            ("uninstService", CliAction::UninstService),
            ("service", CliAction::RunService),
            ("startService", CliAction::StartService),
            ("Activate", CliAction::ActivateOffline),
            ("DEACTIVATE", CliAction::DeactivateOffline),
        ] {
            let parsed = parse_cli_args(&["app.exe".to_string(), verb.to_string()]);
            assert_eq!(parsed.action, expected);
        }
    }
}
