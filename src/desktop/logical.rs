use super::{
    cabinet::CabinetLayout,
    shell::{item_at, read_dir_items},
};
use crate::{
    config::{AppConfig, BoxSource},
    rules::DesktopItem,
};
use std::{
    collections::{HashMap, HashSet},
    fs::OpenOptions,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};

pub const LOOSE: &str = "__unassigned_desktop__";

/// Read the user's actual visible namespace, including non-filesystem objects
/// such as the Recycle Bin. The Explorer view is never modified through COM.
pub fn virtual_items() -> windows::core::Result<Vec<DesktopItem>> {
    use windows::core::{Interface, VARIANT};
    use windows::Win32::{System::Com::*, UI::Shell::*};
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        let mut hwnd = 0;
        let desktop = windows.FindWindowSW(
            &VARIANT::from(0i32),
            &VARIANT::default(),
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
        )?;
        let browser: IShellBrowser = IUnknown_QueryService(&desktop, &SID_STopLevelBrowser)?;
        let view: IFolderView = browser.QueryActiveShellView()?.cast()?;
        let mut items = vec![];
        for i in 0..view.ItemCount(SVGIO_ALLVIEW)? {
            let Ok(pidl) = view.Item(i) else {
                continue;
            };
            let name = |kind| {
                let value = SHGetNameFromIDList(pidl, kind).ok()?;
                let text = value.to_string().ok();
                CoTaskMemFree(Some(value.0.cast()));
                text
            };
            if let Some(id) = name(SIGDN_DESKTOPABSOLUTEPARSING).filter(|s| s.starts_with("::{")) {
                let display_name = name(SIGDN_NORMALDISPLAY).unwrap_or_else(|| id.clone());
                items.push(DesktopItem {
                    name: id.clone(),
                    display_name,
                    path: id.into(),
                    is_dir: false,
                    is_hidden: false,
                    is_shortcut: false,
                    is_virtual: true,
                    size: 0,
                    modified: None,
                    item_type: "系统".into(),
                });
            }
            CoTaskMemFree(Some(pidl.cast()));
        }
        Ok(items)
    }
}

pub fn is_loose_layer(id: &str) -> bool {
    id.starts_with(LOOSE)
}

// Cell dimensions include the filename below the 48-pixel icon.
pub const DESKTOP_CELL_WIDTH: i32 = 88;
pub const DESKTOP_CELL_HEIGHT: i32 = 104;

/// Snapshot of Windows Explorer's desktop view settings and icon order (read-only).
#[derive(Debug, Clone)]
pub struct DesktopViewSpec {
    pub icon_px: i32,
    pub cell_w: i32,
    pub cell_h: i32,
    pub step_x: i32,
    pub step_y: i32,
    pub auto_arrange: bool,
    pub snap_to_grid: bool,
    pub order_fingerprint: u64,
    pub native_order: HashMap<String, usize>,
    pub native_positions: HashMap<String, [i32; 2]>,
}

impl Default for DesktopViewSpec {
    fn default() -> Self {
        Self {
            icon_px: 48,
            cell_w: DESKTOP_CELL_WIDTH,
            cell_h: DESKTOP_CELL_HEIGHT,
            step_x: DESKTOP_CELL_WIDTH + 6,
            step_y: DESKTOP_CELL_HEIGHT + 6,
            auto_arrange: false,
            snap_to_grid: true,
            order_fingerprint: 0,
            native_order: HashMap::new(),
            native_positions: HashMap::new(),
        }
    }
}

impl DesktopViewSpec {
    pub fn fingerprint(&self) -> (i32, i32, i32, bool, bool, u64) {
        (
            self.icon_px,
            self.step_x,
            self.step_y,
            self.auto_arrange,
            self.snap_to_grid,
            self.order_fingerprint,
        )
    }

    pub fn from_icon_px(icon_px: i32, auto_arrange: bool, snap_to_grid: bool) -> Self {
        let px = icon_px.clamp(16, 128);
        let cell_w = (px + 40).max(74);
        let cell_h = (px + 56).max(86);
        Self {
            icon_px: px,
            cell_w,
            cell_h,
            step_x: cell_w + 6,
            step_y: cell_h + 6,
            auto_arrange,
            snap_to_grid,
            ..Default::default()
        }
    }
}

/// Snaps `(x, y)` to the nearest desktop grid cell within `area`.
pub fn snap_to_grid(x: i32, y: i32, area: super::host::WorkArea, spec: &DesktopViewSpec) -> [i32; 2] {
    let sx = spec.step_x.max(spec.cell_w).max(32);
    let sy = spec.step_y.max(spec.cell_h).max(32);
    let max_col = ((area.width() - spec.cell_w).max(0)) / sx;
    let max_row = ((area.height() - spec.cell_h).max(0)) / sy;
    let col = (((x - area.left) as f32) / (sx as f32)).round() as i32;
    let row = (((y - area.top) as f32) / (sy as f32)).round() as i32;
    [
        area.left + col.clamp(0, max_col) * sx,
        area.top + row.clamp(0, max_row) * sy,
    ]
}

/// Reads Windows Explorer's current desktop view settings (icon size, grid spacing,
/// auto-arrange, snap-to-grid, and icon order/positions) without mutating Explorer.
pub fn read_native_desktop_view_spec() -> DesktopViewSpec {
    native_view(None)
}

pub fn position_native_icons(host: usize, positions: &HashMap<String, [i32; 2]>) {
    native_view(Some((host, positions)));
}

type NativeWrite<'a> = (usize, &'a HashMap<String, [i32; 2]>);

fn native_view(write: Option<NativeWrite<'_>>) -> DesktopViewSpec {
    use windows::Win32::Foundation::POINT;
    use std::hash::{Hash, Hasher};
    use windows::core::{Interface, VARIANT};
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SendMessageTimeoutW, SMTO_ABORTIFHUNG,
    };

    const LVM_GETITEMSPACING: u32 = 0x1033;
    const LVM_GETEXTENDEDLISTVIEWSTYLE: u32 = 0x1037;
    const FWF_AUTOARRANGE_VAL: u32 = 0x0000_0001;
    const FWF_SNAPTOGRID_VAL: u32 = 0x0000_0004;
    const LVS_EX_SNAPTOGRID_VAL: u32 = 0x0008_0000;

    struct PidlGuard(*mut ITEMIDLIST);
    impl Drop for PidlGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(Some(self.0.cast())) };
            }
        }
    }

    let send_timeout = |hwnd: HWND, msg: u32| -> Option<usize> {
        let mut res: usize = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                msg,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                120,
                Some(&mut res),
            )
        };
        (ok.0 != 0).then_some(res)
    };

    let mut spec = DesktopViewSpec::default();
    let handles = super::host::find_desktop_handles(false);
    let mut lv_origin = [0i32, 0i32];
    let mut has_native_spacing = (false, false);
    if !handles.list_view.0.is_null() {
        let mut lv_rc = RECT::default();
        if unsafe { GetWindowRect(handles.list_view, &mut lv_rc).is_ok() } {
            lv_origin = [lv_rc.left, lv_rc.top];
        }
        if let Some(packed) = send_timeout(handles.list_view, LVM_GETITEMSPACING) {
            let packed = packed as u32;
            let cx = (packed & 0xFFFF) as i16 as i32;
            let cy = ((packed >> 16) & 0xFFFF) as i16 as i32;
            if (48..=256).contains(&cx) {
                spec.step_x = cx;
                has_native_spacing.0 = true;
            }
            if (48..=256).contains(&cy) {
                spec.step_y = cy;
                has_native_spacing.1 = true;
            }
        }
        if let Some(ex_style) = send_timeout(handles.list_view, LVM_GETEXTENDEDLISTVIEWSTYLE) {
            spec.snap_to_grid = (ex_style as u32 & LVS_EX_SNAPTOGRID_VAL) != 0;
        }
    }

    spec.cell_w = spec.cell_w.min(spec.step_x);
    spec.cell_h = spec.cell_h.min(spec.step_y);
    // Keep the enumerated PIDLs alive through the optional batch position call.
    let result = unsafe {
        (|| -> windows::core::Result<()> {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
            let mut hwnd = 0;
            let desktop = windows.FindWindowSW(
                &VARIANT::from(0i32),
                &VARIANT::default(),
                SWC_DESKTOP,
                &mut hwnd,
                SWFO_NEEDDISPATCH,
            )?;
            let browser: IShellBrowser = IUnknown_QueryService(&desktop, &SID_STopLevelBrowser)?;
            let view: IFolderView = browser.QueryActiveShellView()?.cast()?;

            if let Ok(view2) = view.cast::<IFolderView2>() {
                if let Ok(flags) = view2.GetCurrentFolderFlags() {
                    spec.auto_arrange = (flags & FWF_AUTOARRANGE_VAL) != 0;
                    spec.snap_to_grid = (flags & FWF_SNAPTOGRID_VAL) != 0;
                }
                let mut _vm = FOLDERVIEWMODE(0);
                let mut icon_sz = 0i32;
                if view2.GetViewModeAndIconSize(&mut _vm, &mut icon_sz).is_ok() && icon_sz > 0 {
                    spec.icon_px = icon_sz.clamp(16, 128);
                    let ideal_w = (spec.icon_px + 40).max(74);
                    let ideal_h = (spec.icon_px + 56).max(86);
                    if !has_native_spacing.0 {
                        spec.step_x = ideal_w + 6;
                    }
                    if !has_native_spacing.1 {
                        spec.step_y = ideal_h + 6;
                    }
                    spec.cell_w = ideal_w.min(spec.step_x);
                    spec.cell_h = ideal_h.min(spec.step_y);
                }
            }

            let mut pidls: Vec<PidlGuard> = Vec::new();
            if let Ok(enum_ids) =
                view.Items::<IEnumIDList>(_SVGIO(SVGIO_ALLVIEW.0 | SVGIO_FLAG_VIEWORDER.0))
            {
                let mut raw: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
                let mut fetched = 0u32;
                while enum_ids.Next(&mut raw, Some(&mut fetched)).is_ok() && fetched > 0 {
                    if !raw[0].is_null() {
                        pidls.push(PidlGuard(raw[0]));
                    }
                    raw[0] = std::ptr::null_mut();
                    fetched = 0;
                }
            } else {
                let count = view.ItemCount(SVGIO_ALLVIEW).unwrap_or(0);
                for i in 0..count {
                    if let Ok(pidl) = view.Item(i) {
                        if !pidl.is_null() {
                            pidls.push(PidlGuard(pidl));
                        }
                    }
                }
            }

            let mut ids = Vec::new();
            let mut points = Vec::new();
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for (idx, guard) in pidls.iter().enumerate() {
                let pidl = guard.0;
                let pos_opt = view
                    .GetItemPosition(pidl)
                    .ok()
                    .map(|pt| [lv_origin[0] + pt.x, lv_origin[1] + pt.y]);
                if let Ok(val) = SHGetNameFromIDList(pidl, SIGDN_DESKTOPABSOLUTEPARSING) {
                    if !val.0.is_null() {
                        if let Ok(text) = val.to_string() {
                            let k = text.to_lowercase();
                            if let Some([x, y]) = write.and_then(|(_, positions)| positions.get(&k)) {
                                ids.push(pidl.cast_const());
                                points.push(POINT { x: *x, y: *y });
                            }
                            k.hash(&mut hasher);
                            pos_opt.hash(&mut hasher);
                            spec.native_order.entry(k.clone()).or_insert(idx);
                            if let Some(pt) = pos_opt {
                                spec.native_positions.entry(k).or_insert(pt);
                            }
                        }
                        CoTaskMemFree(Some(val.0.cast()));
                    }
                }
            }
            spec.order_fingerprint = hasher.finish();
            if let Some((host, _)) = write {
                let lv = handles.list_view;
                let mut rect = RECT::default();
                if !ids.is_empty() && host != 0 && lv.0 as usize == host
                    && view.cast::<IFolderView2>()?.GetCurrentFolderFlags()? & FWF_AUTOARRANGE_VAL == 0
                    && super::host::find_desktop_handles(false).list_view == lv
                    && GetWindowRect(lv, &mut rect).is_ok()
                {
                    for point in &mut points {
                        point.x = point.x.saturating_sub(rect.left);
                        point.y = point.y.saturating_sub(rect.top);
                    }
                    view.SelectAndPositionItems(ids.len() as u32, ids.as_ptr(), Some(points.as_ptr()), SVSI_POSITIONITEM.0 as u32)?;
                }
            }
            Ok(())
        })()
    };

    if write.is_some() && result.is_err() {
        crate::log_warn!("Explorer desktop position update failed: {:?}", result);
    }
    spec
}

pub struct DesktopLayer {
    pub window: crate::config::DeskBox,
    pub items: Vec<DesktopItem>,
    pub positions: HashMap<PathBuf, [i32; 2]>,
    pub spec: DesktopViewSpec,
}

fn arrange_icons(
    manual: &[Option<[i32; 2]>],
    native: &[Option<[i32; 2]>],
    areas: &[super::host::WorkArea],
    boxes: &[crate::config::DeskBox],
    spec: &DesktopViewSpec,
) -> Option<Vec<(usize, [i32; 2])>> {
    use super::host::WorkArea;
    let intersects = |a: WorkArea, b: WorkArea| {
        a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
    };
    let icon_rect = |[left, top]: [i32; 2]| WorkArea {
        left,
        top,
        right: left.saturating_add(spec.cell_w),
        bottom: top.saturating_add(spec.cell_h),
    };
    let mut occupied: Vec<_> = boxes
        .iter()
        .map(|b| WorkArea {
            left: b.x,
            top: b.y,
            right: b.x.saturating_add(b.width),
            bottom: b.y.saturating_add(crate::ui::box_window::effective_height(b, false)),
        })
        .collect();
    let mut result = vec![None; manual.len()];

    let try_reserve = |raw_pos: [i32; 2],
                       occupied: &mut Vec<WorkArea>|
     -> Option<(usize, [i32; 2])> {
        let monitor = areas
            .iter()
            .position(|a| {
                raw_pos[0] >= a.left
                    && raw_pos[1] >= a.top
                    && raw_pos[0] < a.right
                    && raw_pos[1] < a.bottom
            })
            .or_else(|| (!areas.is_empty()).then_some(0))?;
        let pos = if spec.snap_to_grid {
            snap_to_grid(raw_pos[0], raw_pos[1], areas[monitor], spec)
        } else {
            raw_pos
        };
        let rect = icon_rect(pos);
        let fits_area = rect.left >= areas[monitor].left
            && rect.top >= areas[monitor].top
            && rect.right <= areas[monitor].right
            && rect.bottom <= areas[monitor].bottom;
        if fits_area && !occupied.iter().any(|&r| intersects(r, rect)) {
            occupied.push(rect);
            Some((monitor, pos))
        } else {
            None
        }
    };

    // Pass 1: Reserve explicitly saved user coordinates first so native positions never steal a user drop slot.
    if !spec.auto_arrange {
        for (index, position) in manual.iter().enumerate() {
            if let Some(raw) = *position {
                if let Some(placed) = try_reserve(raw, &mut occupied) {
                    result[index] = Some(placed);
                }
            }
        }
        // Pass 2: Reserve native Explorer positions for remaining items.
        for (index, position) in native.iter().enumerate() {
            if result[index].is_some() {
                continue;
            }
            if let Some(raw) = *position {
                if let Some(placed) = try_reserve(raw, &mut occupied) {
                    result[index] = Some(placed);
                }
            }
        }
    }

    let sx = spec.step_x.max(spec.cell_w).max(32) as usize;
    let sy = spec.step_y.max(spec.cell_h).max(32) as usize;
    let slots = areas
        .iter()
        .enumerate()
        .flat_map(|(index, a)| {
            (a.left..=a.right.saturating_sub(spec.cell_w))
                .step_by(sx)
                .flat_map(move |x| {
                    (a.top..=a.bottom.saturating_sub(spec.cell_h))
                        .step_by(sy)
                        .map(move |y| (index, [x, y]))
                })
        })
        .collect::<Vec<_>>();
    for (index, assigned) in result.iter_mut().enumerate() {
        if assigned.is_some() {
            continue;
        }
        let candidates = slots
            .iter()
            .copied()
            .filter(|&(_, pos)| !occupied.iter().any(|&r| intersects(r, icon_rect(pos))));
        let req = manual[index].or(native[index]);
        let slot = if !spec.auto_arrange {
            if let Some([x, y]) = req {
                candidates
                    .min_by_key(|&(_, [sx, sy])| x.abs_diff(sx) as u64 + y.abs_diff(sy) as u64)
            } else {
                candidates.into_iter().next()
            }
        } else {
            candidates.into_iter().next()
        }?;
        occupied.push(icon_rect(slot.1));
        *assigned = Some(slot);
    }
    result.into_iter().collect()
}

/// Computes the exact non-overlapping drop placement on the desktop for each item,
/// shared between live drag preview and `MoveItemsToDesktop` persistence.
/// Returns empty when `spec.auto_arrange` is active (items pack automatically) or omits items
/// if no free slot exists without colliding.
pub fn resolve_desktop_drop_placements(
    placements: &[(String, [i32; 2])],
    areas: &[super::host::WorkArea],
    box_rects: &[super::host::WorkArea],
    existing_positions: &HashMap<String, [i32; 2]>,
    spec: &DesktopViewSpec,
) -> Vec<(String, [i32; 2])> {
    use super::host::WorkArea;
    if areas.is_empty() || spec.auto_arrange {
        return Vec::new();
    }
    let intersects = |a: WorkArea, b: WorkArea| {
        a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
    };
    let icon_rect = |[left, top]: [i32; 2]| WorkArea {
        left,
        top,
        right: left.saturating_add(spec.cell_w),
        bottom: top.saturating_add(spec.cell_h),
    };
    let moving_keys: HashSet<String> = placements
        .iter()
        .map(|(p, _)| key(Path::new(p)))
        .collect();
    let mut occupied: Vec<WorkArea> = box_rects.to_vec();
    for (k, &pos) in existing_positions {
        if !moving_keys.contains(k) {
            occupied.push(icon_rect(pos));
        }
    }

    let sx = spec.step_x.max(spec.cell_w).max(32) as usize;
    let sy = spec.step_y.max(spec.cell_h).max(32) as usize;

    let mut resolved = Vec::with_capacity(placements.len());
    for (path, [x, y]) in placements {
        let (x, y) = (*x, *y);
        let Some(area) = areas
            .iter()
            .filter(|a| a.width() >= spec.cell_w && a.height() >= spec.cell_h)
            .min_by_key(|a| {
                x.abs_diff(x.clamp(a.left, a.right - 1)) as u64
                    + y.abs_diff(y.clamp(a.top, a.bottom - 1)) as u64
            })
        else {
            continue;
        };

        let candidate = if spec.snap_to_grid {
            snap_to_grid(x, y, *area, spec)
        } else {
            [
                x.clamp(area.left, area.right - spec.cell_w),
                y.clamp(area.top, area.bottom - spec.cell_h),
            ]
        };
        let rect = icon_rect(candidate);
        let chosen = if !occupied.iter().any(|&r| intersects(r, rect)) {
            Some(candidate)
        } else {
            // Find nearest free slot on target monitor first, then any monitor
            let find_free = |target_areas: &[WorkArea]| {
                target_areas
                    .iter()
                    .flat_map(|a| {
                        (a.left..=a.right.saturating_sub(spec.cell_w))
                            .step_by(sx)
                            .flat_map(move |gx| {
                                (a.top..=a.bottom.saturating_sub(spec.cell_h))
                                    .step_by(sy)
                                    .map(move |gy| [gx, gy])
                            })
                    })
                    .filter(|&pos| !occupied.iter().any(|&r| intersects(r, icon_rect(pos))))
                    .min_by_key(|&[gx, gy]| {
                        candidate[0].abs_diff(gx) as u64 + candidate[1].abs_diff(gy) as u64
                    })
            };
            find_free(std::slice::from_ref(area)).or_else(|| find_free(areas))
        };
        if let Some(pos) = chosen {
            occupied.push(icon_rect(pos));
            resolved.push((path.clone(), pos));
        }
    }
    resolved
}

pub fn loose_layers(
    cfg: &AppConfig,
    mut items: Vec<DesktopItem>,
    spec: &DesktopViewSpec,
) -> Option<Vec<DesktopLayer>> {
    if items.is_empty() {
        return Some(Vec::new());
    }
    if !spec.native_order.is_empty() {
        items.sort_by_key(|it| {
            spec.native_order
                .get(&key(&it.path))
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
    let primary = super::host::current_display_environment().primary_work;
    let mut areas = super::host::all_work_areas();
    areas.sort_by_key(|a| (*a != primary, a.left, a.top));
    let manual: Vec<_> = items
        .iter()
        .map(|item| cfg.desktop_icon_positions.get(&key(&item.path)).copied())
        .collect();
    let native: Vec<_> = items
        .iter()
        .map(|item| spec.native_positions.get(&key(&item.path)).copied())
        .collect();
    let positions = arrange_icons(&manual, &native, &areas, &cfg.boxes, spec)?;
    let mut by_monitor = vec![Vec::new(); areas.len()];
    for (item, (monitor, position)) in items.into_iter().zip(positions) {
        by_monitor[monitor].push((item, position));
    }
    let mut layers = Vec::new();
    for (index, entries) in by_monitor.into_iter().enumerate() {
        let Some(x) = entries.iter().map(|(_, [x, _])| *x).min() else {
            continue;
        };
        let y = entries.iter().map(|(_, [_, y])| *y).min()?;
        let right = entries.iter().map(|(_, [x, _])| x + spec.cell_w).max()?;
        let max_bottom = entries.iter().map(|(_, [_, y])| y + spec.cell_h).max()?;
        let bottom = (max_bottom + 240)
            .min(areas[index].bottom)
            .max(max_bottom);
        let mut window = crate::config::DeskBox::new_organizer(
            format!("{LOOSE}{index}"),
            "未分组",
            None,
            x,
            y,
            right - x,
            bottom - y,
        );
        window.locked = true;
        window.icon_size = crate::config::IconSize::from_pixels(spec.icon_px);
        let mut theme = cfg.theme.clone();
        theme.show_border = false;
        theme.show_caption = false;
        theme.bk_image.clear();
        window.theme_override = Some(theme);
        let mut positions = HashMap::new();
        let mut items = Vec::new();
        for (item, [left, top]) in entries {
            positions.insert(item.path.clone(), [left - x, top - y]);
            items.push(item);
        }
        layers.push(DesktopLayer {
            window,
            items,
            positions,
            spec: spec.clone(),
        });
    }
    Some(layers)
}

/// A durable plan keeps collision names stable across a failed or interrupted migration.
pub fn migrate(
    layout: &CabinetLayout,
    cfg: &mut AppConfig,
    config: &Path,
    owner: windows::Win32::Foundation::HWND,
) -> std::io::Result<()> {
    use super::cabinet::{run_elevated_move_batch, CabinetScope, MovePair};
    use std::{fs, io::Error};
    use windows::core::HSTRING;
    let journal = config.with_extension("restore.json");
    let plan: Vec<MovePair> = if journal.exists() {
        serde_json::from_slice(&fs::read(&journal)?)?
    } else {
        let mut plan = Vec::new();
        let mut reserved = HashSet::new();
        for scope in [CabinetScope::User, CabinetScope::Public] {
            let dir = layout.cabinet_dir_for(scope);
            if !dir.try_exists()? {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let src = entry?.path();
                let desktop = layout
                    .desktop_dir_for(scope)
                    .ok_or_else(|| Error::other("无法定位桌面"))?;
                let mut dst = desktop.join(src.file_name().unwrap());
                let mut i = 1;
                while dst.try_exists()? || !reserved.insert(key(&dst)) {
                    i += 1;
                    let mut n = src.file_stem().unwrap().to_os_string();
                    n.push(format!(" ({i})"));
                    if let Some(ext) = src.extension() {
                        n.push(".");
                        n.push(ext);
                    }
                    dst = desktop.join(n);
                }
                plan.push(MovePair { src, dst });
            }
        }
        if plan.is_empty() {
            return Ok(());
        }
        let backup = config
            .parent()
            .unwrap()
            .join("migration")
            .join(chrono::Local::now().format("%Y%m%d-%H%M%S-%f").to_string());
        fs::create_dir_all(&backup)?;
        if config.exists() {
            fs::copy(config, backup.join("config.json"))?;
        }
        let data = serde_json::to_vec_pretty(&plan)?;
        fs::write(backup.join("restore.json"), &data)?;
        let tmp = journal.with_extension("tmp");
        fs::write(&tmp, data)?;
        fs::rename(tmp, &journal)?;
        plan
    };
    let mut elevated = Vec::new();
    let mut names: HashMap<String, Vec<String>> = HashMap::new();
    for pair in &plan {
        let scope = [CabinetScope::User, CabinetScope::Public]
            .into_iter()
            .find(|&s| {
                pair.src.parent() == Some(layout.cabinet_dir_for(s))
                    && pair.dst.parent() == layout.desktop_dir_for(s).map(PathBuf::as_path)
            })
            .ok_or_else(|| Error::other("归位清单路径无效"))?;
        names
            .entry(
                pair.src
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_lowercase(),
            )
            .or_default()
            .push(pair.dst.to_string_lossy().into_owned());
        if !pair.src.try_exists()? {
            continue;
        }
        if pair.dst.try_exists()? {
            return Err(Error::other("归位目标已被占用，未覆盖文件"));
        }
        // MoveFileW never replaces an existing target.
        if let Err(e) = unsafe {
            MoveFileW(
                &HSTRING::from(pair.src.as_os_str()),
                &HSTRING::from(pair.dst.as_os_str()),
            )
        } {
            if scope == CabinetScope::Public
                && e.code() == windows::Win32::Foundation::E_ACCESSDENIED
            {
                elevated.push(MovePair {
                    src: pair.src.clone(),
                    dst: pair.dst.clone(),
                });
            } else {
                return Err(Error::other(e));
            }
        }
    }
    if !elevated.is_empty() {
        run_elevated_move_batch(owner, &elevated);
    }
    for pair in &plan {
        if pair.src.try_exists()? || !pair.dst.try_exists()? {
            return Err(Error::other("归位未完成，请检查桌面权限后重试"));
        }
    }
    rewrite(cfg, |s| {
        names
            .get(&s.to_lowercase())
            .cloned()
            .unwrap_or_else(|| vec![s.into()])
    });
    cfg.save_to_path(config).map_err(Error::other)?;
    fs::remove_file(journal)?;
    Ok(())
}

pub fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn identity(path: &Path) -> Option<String> {
    let f = OpenOptions::new()
        .access_mode(0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
        .ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: f owns the handle until the call completes.
    unsafe {
        GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info).ok()?;
    }
    let index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
    (index != 0).then(|| {
        format!(
            "{}:{index}:{}:{}",
            info.dwVolumeSerialNumber,
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime
        )
    })
}

pub fn rewrite(cfg: &mut AppConfig, mut resolve: impl FnMut(&str) -> Vec<String>) -> bool {
    let mut changed = false;
    let mut update = |items: &mut Vec<String>| {
        let mut seen = HashSet::new();
        let next: Vec<_> = items
            .iter()
            .flat_map(|s| resolve(s))
            .filter(|s| seen.insert(s.to_lowercase()))
            .collect();
        if *items != next {
            *items = next;
            changed = true;
        }
    };
    for b in &mut cfg.boxes {
        for t in &mut b.tabs {
            if let BoxSource::Organizer { items, .. } = &mut t.source {
                update(items);
            }
        }
    }
    update(&mut cfg.desktop_pinned_items);
    changed
}

pub fn members(cfg: &AppConfig) -> HashSet<String> {
    cfg.boxes
        .iter()
        .flat_map(|b| &b.tabs)
        .filter_map(|t| match &t.source {
            BoxSource::Organizer { items, .. } => Some(items),
            _ => None,
        })
        .flatten()
        .map(|s| s.to_lowercase())
        .collect()
}

/// Keep both physical sources in the index. Only the visible rows merge duplicate links.
pub fn scan(layout: &CabinetLayout, cfg: &mut AppConfig) -> (Vec<DesktopItem>, bool) {
    let mut items = Vec::new();
    let mut names: HashMap<String, Vec<String>> = HashMap::new();
    let mut ids = HashMap::new();
    let mut renamed = HashMap::new();
    for dir in [&layout.user_desktop, &layout.public_desktop]
        .into_iter()
        .flatten()
    {
        for item in read_dir_items(dir, false) {
            let path = item.path.to_string_lossy().into_owned();
            names
                .entry(item.name.to_lowercase())
                .or_default()
                .push(path.clone());
            if let Some(id) = identity(&item.path) {
                renamed
                    .entry(id.clone())
                    .or_insert_with(Vec::new)
                    .push(path);
                ids.insert(key(&item.path), id);
            }
            items.push(item);
        }
    }
    let old = std::mem::take(&mut cfg.desktop_file_ids);
    let changed = rewrite(cfg, |s| {
        if s.starts_with("::{") {
            return vec![s.into()];
        }
        if !Path::new(s).is_absolute() {
            if let Some(paths) = names.get(&s.to_lowercase()) {
                return paths.clone();
            }
            if Path::new(s).file_name() == Some(s.as_ref()) {
                if let Some(user) = &layout.user_desktop {
                    return vec![user.join(s).to_string_lossy().into_owned()];
                }
            }
        }
        let k = s.to_lowercase();
        if !ids.contains_key(&k) {
            if let Some(paths) = old.get(&k).and_then(|id| renamed.get(id)) {
                if paths.len() == 1 {
                    return paths.clone();
                }
            }
        }
        vec![s.to_owned()]
    });
    let changed = changed || ids != old || cfg.version < 6;
    cfg.version = cfg.version.max(6);
    cfg.desktop_file_ids = ids;
    (items, changed)
}

pub fn rows(
    names: &[String],
    index: &HashMap<String, DesktopItem>,
    layout: &CabinetLayout,
) -> Vec<DesktopItem> {
    let mut result: Vec<_> = names
        .iter()
        .filter_map(|s| {
            index.get(&s.to_lowercase()).cloned().or_else(|| {
                let path = PathBuf::from(s);
                if path.is_absolute() {
                    item_at(path)
                } else {
                    None
                }
            })
        })
        .collect();
    merge_shortcuts(&mut result, layout);
    result
}

pub fn merge_shortcuts(items: &mut Vec<DesktopItem>, layout: &CabinetLayout) {
    let mut links = HashSet::new();
    items.retain(|item| {
        !item.is_shortcut
            || !is_desktop(layout, &item.path)
            || links.insert(item.name.to_lowercase())
    });
}

pub fn is_desktop(layout: &CabinetLayout, path: &Path) -> bool {
    [&layout.user_desktop, &layout.public_desktop]
        .into_iter()
        .flatten()
        .any(|dir| path.parent().is_some_and(|p| key(p) == key(dir)))
}

pub fn expand_links(layout: &CabinetLayout, paths: &[String]) -> Vec<String> {
    let mut expanded = Vec::new();
    for s in paths {
        let path = Path::new(s);
        if is_desktop(layout, path)
            && path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url")
            })
        {
            for dir in [&layout.user_desktop, &layout.public_desktop]
                .into_iter()
                .flatten()
            {
                let other = dir.join(path.file_name().unwrap_or_default());
                if other.is_file() {
                    expanded.push(other.to_string_lossy().into_owned());
                }
            }
        }
        expanded.push(s.clone());
    }
    let mut seen = HashSet::new();
    expanded.retain(|s| seen.insert(s.to_lowercase()));
    expanded
}

pub fn desktop_drop_paths(
    placements: &[(String, [i32; 2])],
    resolved: &[(String, [i32; 2])],
    auto_arrange: bool,
) -> Vec<String> {
    let accepted = if auto_arrange { placements } else { resolved };
    accepted.iter().map(|(path, _)| path.clone()).collect()
}

pub fn ungroup_to_desktop(cfg: &mut AppConfig, layout: &CabinetLayout, names: &[String]) {
    for path in expand_links(layout, names) {
        for tab in cfg.boxes.iter_mut().flat_map(|b| &mut b.tabs) {
            if let BoxSource::Organizer { items, .. } = &mut tab.source {
                items.retain(|n| !n.eq_ignore_ascii_case(&path));
            }
        }
        if is_desktop(layout, Path::new(&path)) {
            cfg.add_desktop_pinned(&path);
        }
    }
}

pub fn assign(cfg: &mut AppConfig, layout: &CabinetLayout, id: &str, paths: &[String]) -> bool {
    if !cfg.boxes.iter().any(|b| {
        b.id == id
            && b.active_tab_ref()
                .is_some_and(|t| matches!(t.source, BoxSource::Organizer { .. }))
    }) {
        return false;
    }
    let paths = expand_links(layout, paths);
    let keys: HashSet<_> = paths.iter().map(|s| s.to_lowercase()).collect();
    for k in &keys {
        cfg.desktop_icon_positions.remove(k);
    }
    rewrite(cfg, |s| {
        if keys.contains(&s.to_lowercase()) {
            vec![]
        } else {
            vec![s.into()]
        }
    });
    if let Some(t) = cfg
        .boxes
        .iter_mut()
        .find(|b| b.id == id)
        .and_then(|b| b.active_tab_mut())
    {
        if let BoxSource::Organizer { items, .. } = &mut t.source {
            items.extend(paths);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DeskBox;
    use std::fs;
    use windows::Win32::Foundation::HWND;
    fn run(test: impl FnOnce(&CabinetLayout, &mut AppConfig, &Path)) {
        let dir = std::env::temp_dir().join(format!(
            "logical-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap().replace(':', "_")
        ));
        fs::create_dir(&dir).unwrap();
        let layout = CabinetLayout {
            user_desktop: Some(dir.join("User")),
            public_desktop: Some(dir.join("Public")),
            cabinet_user: dir.join("old/User"),
            cabinet_public: dir.join("old/Public"),
        };
        for path in [
            layout.user_desktop.as_ref().unwrap(),
            layout.public_desktop.as_ref().unwrap(),
            &layout.cabinet_user,
            &layout.cabinet_public,
        ] {
            fs::create_dir_all(path).unwrap();
        }
        let mut cfg = AppConfig::default();
        for id in ["a", "b"] {
            cfg.boxes
                .push(DeskBox::new_organizer(id, id, None, 0, 0, 280, 300));
        }
        test(&layout, &mut cfg, &dir);
        fs::remove_dir_all(dir).unwrap();
    }
    fn names(cfg: &AppConfig, i: usize) -> &Vec<String> {
        let BoxSource::Organizer { items, .. } = &cfg.boxes[i].tabs[0].source else {
            panic!()
        };
        items
    }
    #[test]
    fn migration_keeps_collision_and_is_idempotent() {
        run(|l, c, dir| {
            let user = l.user_desktop.as_ref().unwrap();
            fs::write(user.join("a.txt"), "new").unwrap();
            fs::write(l.cabinet_user.join("a.txt"), "old").unwrap();
            fs::write(l.cabinet_public.join("p.lnk"), "public").unwrap();
            let cfg = dir.join("config.json");
            assign(c, l, "a", &["a.txt".into(), "p.lnk".into()]);
            c.save_to_path(&cfg).unwrap();
            for _ in 0..2 {
                migrate(l, c, &cfg, HWND::default()).unwrap();
            }
            assert_eq!(fs::read(user.join("a.txt")).unwrap(), b"new");
            assert_eq!(fs::read(user.join("a (2).txt")).unwrap(), b"old");
            assert_eq!(names(c, 0)[0], user.join("a (2).txt").to_string_lossy());
            assert!(l.public_desktop.as_ref().unwrap().join("p.lnk").exists());
            assert!(!cfg.with_extension("restore.json").exists());
        });
    }
    #[test]
    fn interrupted_plan_retries_without_clobbering() {
        run(|l, c, dir| {
            let cfg = dir.join("config.json");
            let src = l.cabinet_user.join("x");
            let dst = l.user_desktop.as_ref().unwrap().join("x");
            fs::write(&src, "old").unwrap();
            fs::write(&dst, "new").unwrap();
            fs::write(
                cfg.with_extension("restore.json"),
                serde_json::to_vec(&[super::super::cabinet::MovePair {
                    src: src.clone(),
                    dst: dst.clone(),
                }])
                .unwrap(),
            )
            .unwrap();
            assert!(migrate(l, c, &cfg, HWND::default()).is_err());
            assert_eq!(fs::read(&dst).unwrap(), b"new");
            fs::rename(&dst, dir.join("new")).unwrap();
            migrate(l, c, &cfg, HWND::default()).unwrap();
            assert_eq!(fs::read(&dst).unwrap(), b"old");
        });
    }
    #[test]
    fn duplicate_shortcut_sources_move_as_references_only() {
        run(|l, c, _| {
            let user = l.user_desktop.as_ref().unwrap().join("same.lnk");
            let public = l.public_desktop.as_ref().unwrap().join("same.lnk");
            fs::write(&user, "one").unwrap();
            fs::write(&public, "two").unwrap();
            let before = [identity(&user), identity(&public)];
            for id in ["a", "b", "b"] {
                assert!(assign(c, l, id, &[public.to_string_lossy().into_owned()]));
            }
            assert_eq!(names(c, 1).len(), 2);
            assert!(names(c, 0).is_empty());
            let (desktop, _) = scan(l, c);
            let index = desktop.into_iter().map(|it| (key(&it.path), it)).collect();
            let displayed = rows(names(c, 1), &index, l);
            assert_eq!(displayed.len(), 1);
            assert_eq!(displayed[0].path, user);
            c.boxes.clear();
            assert_eq!(before, [identity(&user), identity(&public)]);
            assert!(l.cabinet_user.read_dir().unwrap().next().is_none());
        });
    }
    #[test]
    fn external_file_reference_and_desktop_rename() {
        run(|l, c, dir| {
            let desk = l.user_desktop.as_ref().unwrap().join("file.txt");
            let external = dir.join("file.txt");
            fs::write(&desk, "desktop").unwrap();
            fs::write(&external, "external").unwrap();
            assign(
                c,
                l,
                "a",
                &["file.txt".into(), external.to_string_lossy().into_owned()],
            );
            scan(l, c);
            let renamed = desk.with_file_name("renamed.txt");
            fs::rename(desk, &renamed).unwrap();
            scan(l, c);
            assert_eq!(
                names(c, 0),
                &[renamed.to_string_lossy(), external.to_string_lossy()]
            );
            assert_eq!(fs::read(external).unwrap(), b"external");
            assert!(!assign(
                c,
                l,
                "absent",
                &[renamed.to_string_lossy().into_owned()]
            ));
            assert_eq!(names(c, 0).len(), 2);
        });
    }
    #[test]
    fn launcher_is_excluded() {
        assert!(super::super::cabinet::protects_launcher(
            Path::new("RUST-COODESK.EXE"),
            None
        ));
    }

    #[test]
    fn desktop_drop_full_auto_and_config_roundtrip() {
        run(|layout, cfg, dir| {
            let file = layout.user_desktop.as_ref().unwrap().join("drop.txt");
            fs::write(&file, "test").unwrap();
            let name = file.to_string_lossy().into_owned();
            assert!(assign(cfg, layout, "a", std::slice::from_ref(&name)));
            let mut spec = DesktopViewSpec::default();
            let area = super::super::host::WorkArea {
                left: 0, top: 0, right: spec.cell_w, bottom: spec.cell_h,
            };
            let drops = vec![(name.clone(), [0, 0])];
            let full = resolve_desktop_drop_placements(&drops, &[area], &[area], &HashMap::new(), &spec);
            assert!(full.is_empty());
            assert!(desktop_drop_paths(&drops, &full, false).is_empty());
            assert!(members(cfg).contains(&key(&file)));
            spec.auto_arrange = true;
            let auto = resolve_desktop_drop_placements(&drops, &[area], &[], &HashMap::new(), &spec);
            assert!(auto.is_empty());
            ungroup_to_desktop(cfg, layout, &desktop_drop_paths(&drops, &auto, spec.auto_arrange));
            assert!(!members(cfg).contains(&key(&file)));
            assert!(cfg.is_desktop_pinned(&name));
            assert!(!cfg.desktop_icon_positions.contains_key(&key(&file)));
            cfg.desktop_icon_positions.insert(key(&file), [-320, 80]);
            let path = dir.join("config.json");
            cfg.save_to_path(&path).unwrap();
            let loaded = AppConfig::load_from_path(&path);
            assert_eq!(loaded.desktop_icon_positions[&key(&file)], [-320, 80]);
            assert!(loaded.is_desktop_pinned(&name));
        });
    }

    #[test]
    fn desktop_icon_manual_positions_persist_and_avoid_boxes() {
        use super::super::host::WorkArea;
        let area = WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let spec = DesktopViewSpec::default();
        let b = DeskBox::new_organizer("b1", "Work", None, 400, 100, 320, 300);
        // Item 0 placed near (850, 210) -> snaps to grid (846, 220); Item 1 inside box -> dodges to free grid
        let req = [Some([850, 210]), Some([420, 120]), None];
        let none_native = [None, None, None];
        let arranged = arrange_icons(&req, &none_native, &[area], std::slice::from_ref(&b), &spec)
            .expect("arrange succeeds");
        assert_eq!(arranged[0], (0, snap_to_grid(850, 210, area, &spec)));
        let [x1, y1] = arranged[1].1;
        // Must not overlap box [400..720, 100..400]
        let overlaps_box =
            x1 < 720 && x1 + spec.cell_w > 400 && y1 < 400 && y1 + spec.cell_h > 100;
        assert!(!overlaps_box, "dodged icon ({x1},{y1}) still overlaps box");
        assert_ne!(arranged[2].1, arranged[0].1);

        // User manual slot beats native slot when both request the same cell
        let user_req = [None, Some([0, 0])];
        let native_req = [Some([0, 0]), None];
        let prio = arrange_icons(&user_req, &native_req, &[area], std::slice::from_ref(&b), &spec)
            .expect("priority arrange succeeds");
        assert_eq!(prio[1], (0, [0, 0]));
        assert_ne!(prio[0], (0, [0, 0]));

        // resolve_desktop_drop_placements avoids occupied icons and boxes and returns actual snapped drop slot
        let mut existing = HashMap::new();
        existing.insert("c:\\desktop\\stay.lnk".to_string(), [0, 0]);
        let box_wa = WorkArea {
            left: b.x,
            top: b.y,
            right: b.x + b.width,
            bottom: b.y + b.height,
        };
        let dropped = resolve_desktop_drop_placements(
            &[("C:\\Desktop\\Moved.lnk".to_string(), [4, 5])],
            &[area],
            std::slice::from_ref(&box_wa),
            &existing,
            &spec,
        );
        assert_ne!(dropped[0].1, [0, 0]);
        assert_eq!(
            dropped[0].1,
            snap_to_grid(dropped[0].1[0], dropped[0].1[1], area, &spec)
        );
        // Auto-arrange mode suppresses manual drop persistence
        let auto_spec = DesktopViewSpec::from_icon_px(48, true, true);
        assert!(resolve_desktop_drop_placements(
            &[("C:\\Desktop\\Moved.lnk".to_string(), [4, 5])],
            &[area],
            std::slice::from_ref(&box_wa),
            &existing,
            &auto_spec,
        )
        .is_empty());

        // When auto_arrange is enabled, manual positions are ignored and icons pack from top-left
        let auto_spec = DesktopViewSpec::from_icon_px(48, true, true);
        let auto_arranged =
            arrange_icons(&req, &none_native, &[area], &[b], &auto_spec).expect("auto arrange");
        assert_eq!(auto_arranged[0], (0, [0, 0]));
        assert_eq!(auto_arranged[1], (0, [0, auto_spec.step_y]));

        // Assigning an item into a box clears its stale free-desktop position
        run(|l, c, _| {
            let desk = l.user_desktop.as_ref().unwrap().join("note.txt");
            fs::write(&desk, "hi").unwrap();
            let k = key(&desk);
            c.desktop_icon_positions.insert(k.clone(), [888, 333]);
            assert!(assign(c, l, "a", &[desk.to_string_lossy().into_owned()]));
            assert!(!c.desktop_icon_positions.contains_key(&k));
        });
    }
}
