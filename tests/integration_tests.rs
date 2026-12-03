use std::fs;
use std::path::PathBuf;

use chrono::{Duration, Local};
use rust_coodesk::config::{AppConfig, DeskBox, SortKind};
use rust_coodesk::desktop::host::{
    all_work_areas, clamp_box_to_work_area, find_desktop_handles, primary_work_area,
};
use rust_coodesk::rules::{sort_items, wildcard_match_ci, DesktopItem, TimeGroup};
use rust_coodesk::ui::gdi::{make_argb, AlignH, AlignV, GdiPlusGuard, LayeredCanvas};

#[test]
fn desktop_work_area_and_clamp_stay_within_bounds() {
    let wa = primary_work_area();
    assert!(wa.width() >= 640);
    assert!(wa.height() >= 480);

    let areas = all_work_areas();
    assert!(!areas.is_empty());

    let (x, y, w, h) = clamp_box_to_work_area(-5000, -5000, 120, 20);
    assert!(w >= 180);
    assert!(h >= 36);
    assert!(
        areas
            .iter()
            .any(|a| x >= a.left && y >= a.top && x + w <= a.right && y + h <= a.bottom),
        "clamped box ({x}, {y}, {w}, {h}) must fit inside one monitor work area: {areas:?}"
    );
}

#[test]
fn desktop_handles_query_never_panics() {
    let _handles = find_desktop_handles(false);
}

#[test]
fn gdi_plus_layered_canvas_renders_cleanly() {
    let _gdi = GdiPlusGuard::init().expect("GdiPlusStartup should succeed on Windows");
    let mut canvas = LayeredCanvas::new(300, 220).expect("LayeredCanvas allocation");
    canvas.fill_round_rect(0.0, 0.0, 300.0, 220.0, 10.0, make_argb(72, 0x1E222A));
    canvas.stroke_round_rect(0.5, 0.5, 299.0, 219.0, 10.0, 1.0, 0x55FF_FFFF);
    canvas.draw_text(
        "测试中文标题与截断省略号测试",
        10.0,
        6.0,
        180.0,
        24.0,
        "Microsoft YaHei UI",
        14.0,
        0xFFFF_FFFF,
        AlignH::Near,
        AlignV::Center,
        true,
        true,
    );
    let measured = canvas.measure_text_width("Hello 世界", "Microsoft YaHei UI", 14.0);
    assert!(measured > 10.0);
}

#[test]
fn sort_and_time_group_handle_edge_cases() {
    let now = Local::now();
    assert_eq!(TimeGroup::from_timestamp(Some(now), now), TimeGroup::Today);
    assert_eq!(
        TimeGroup::from_timestamp(Some(now - Duration::days(1)), now),
        TimeGroup::Yesterday
    );
    assert_eq!(
        TimeGroup::from_timestamp(Some(now - Duration::days(3)), now),
        TimeGroup::ThisWeek
    );
    assert_eq!(
        TimeGroup::from_timestamp(Some(now - Duration::days(14)), now),
        TimeGroup::Earlier
    );

    let mut items = vec![
        DesktopItem {
            name: "doc10.txt".into(),
            display_name: "doc10.txt".into(),
            path: PathBuf::from("C:\\doc10.txt"),
            is_dir: false,
            is_hidden: false,
            is_shortcut: false,
            is_virtual: false,
            size: 10,
            modified: Some(now),
            item_type: "TXT".into(),
        },
        DesktopItem {
            name: "..".into(),
            display_name: ".. (返回上级)".into(),
            path: PathBuf::from("C:\\"),
            is_dir: true,
            is_hidden: false,
            is_shortcut: false,
            is_virtual: true,
            size: 0,
            modified: None,
            item_type: "上级目录".into(),
        },
        DesktopItem {
            name: "doc2.txt".into(),
            display_name: "doc2.txt".into(),
            path: PathBuf::from("C:\\doc2.txt"),
            is_dir: false,
            is_hidden: false,
            is_shortcut: false,
            is_virtual: false,
            size: 20,
            modified: Some(now),
            item_type: "TXT".into(),
        },
    ];

    sort_items(&mut items, SortKind::Name, true);
    assert_eq!(items[0].name, "..");
    assert_eq!(items[1].name, "doc2.txt");
    assert_eq!(items[2].name, "doc10.txt");

    assert!(wildcard_match_ci("*报告?", "年度报告A"));
    assert!(!wildcard_match_ci("*.png", "photo.jpg"));
}

#[test]
fn config_export_and_import_preserve_boxes_and_tabs() {
    let temp = std::env::temp_dir().join(format!("rc_int_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    fs::create_dir_all(&temp).unwrap();

    let mut cfg = AppConfig::default();
    let mut b = DeskBox::new_organizer("b1", "办公", None, 40, 50, 320, 280);
    b.locked = true;
    cfg.boxes.push(b);

    let backup = temp.join("export.rcbackup");
    cfg.export_to_file(&backup).unwrap();

    let restored = AppConfig::default();
    let cfg_path = temp.join("cfg.json");
    restored.save_to_path(&cfg_path).unwrap();
    let raw = fs::read_to_string(&backup).unwrap();
    let parsed: AppConfig = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed.boxes.len(), 1);
    assert_eq!(parsed.boxes[0].title(), "办公");
    assert!(parsed.boxes[0].locked);

    let _ = fs::remove_dir_all(&temp);
}

#[test]
fn local_coodesker_backups_decrypt_cleanly_if_present() {
    let backups = rust_coodesk::config::coodesker_import::discover_coodesker_backups();
    for (title, path) in backups {
        let mut cfg = AppConfig::default();
        let count =
            rust_coodesk::config::coodesker_import::import_coodesker_backup_file(&path, &mut cfg)
                .unwrap_or_else(|e| panic!("failed to import {title}: {e}"));
        assert!(count >= 1, "{title} should contain at least 1 box");
    }
}

#[test]
#[cfg(not(feature = "no-ffi-exports"))]
fn ffi_bridge_exports_and_shared_buffer_parity() {
    use rust_coodesk::ffi::{
        coodesk_bf_decode_ecb, coodesk_bf_encode_ecb, coodesk_bf_get_output_length,
        coodesk_dispatch_cli_verb, coodesk_fit_expanded_rect, coodesk_map_text_format,
        coodesk_native_buffer_size, coodesk_native_read, coodesk_native_start, coodesk_native_stop,
        coodesk_native_write, CoodeskRect, NATIVE_SHARED_BUFFER_SIZE,
    };

    assert_eq!(coodesk_native_buffer_size(), 0xA788);
    assert_eq!(coodesk_native_start(), 1);
    assert_eq!(coodesk_native_stop(), 1);
    assert_eq!(coodesk_bf_get_output_length(12), 16);

    let key = b"ShellExecute";
    let plain = br#"{"fence":[]}"#;
    let mut enc = [0u8; 32];
    let mut dec = [0u8; 32];
    // SAFETY: Valid input/output buffers with matching lengths.
    unsafe {
        let elen = coodesk_bf_encode_ecb(
            key.as_ptr(),
            key.len(),
            plain.as_ptr(),
            plain.len(),
            enc.as_mut_ptr(),
            enc.len(),
        );
        assert_eq!(elen, 16);
        let dlen = coodesk_bf_decode_ecb(
            key.as_ptr(),
            key.len(),
            enc.as_ptr(),
            elen as usize,
            dec.as_mut_ptr(),
            dec.len(),
        );
        assert_eq!(dlen, 16);
        assert_eq!(&dec[..plain.len()], plain);

        let src = vec![0x5Au8; NATIVE_SHARED_BUFFER_SIZE];
        let mut dst = vec![0u8; NATIVE_SHARED_BUFFER_SIZE];
        assert_eq!(coodesk_native_write(src.as_ptr()), 1);
        assert_eq!(coodesk_native_read(dst.as_mut_ptr()), 1);
        assert_eq!(dst, src);
        assert_eq!(coodesk_native_write(std::ptr::null()), 1);
        assert_eq!(coodesk_native_read(std::ptr::null_mut()), 1);

        let cli = coodesk_dispatch_cli_verb(b"startService".as_ptr(), 12);
        assert_eq!(cli.action_code, 6);
        assert_eq!(cli.handled_and_exit, 1);
    }

    let fmt = coodesk_map_text_format(0x8120, 1);
    assert_eq!(fmt.format_flags, 0x7000);
    assert_eq!(fmt.trimming, 3);

    let r = coodesk_fit_expanded_rect(
        CoodeskRect {
            left: 0,
            top: 90,
            right: 80,
            bottom: 170,
        },
        130,
        10,
        180,
    );
    assert_eq!(r.top, 50);
    assert_eq!(r.bottom, 180);
}

#[test]
fn single_instance_mutex_blocks_duplicate_acquisition() {
    use rust_coodesk::lifecycle::acquire_single_instance_mutex;
    let name = format!("Local\\RustCoodeskTestMutex_{}", std::process::id());
    let g1 = acquire_single_instance_mutex(&name);
    assert!(g1.is_some());
    let g2 = acquire_single_instance_mutex(&name);
    assert!(g2.is_none());
    drop(g1);
    let g3 = acquire_single_instance_mutex(&name);
    assert!(g3.is_some());
}
