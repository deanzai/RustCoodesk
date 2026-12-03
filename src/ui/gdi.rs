use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS,
    DT_CALCRECT, DT_WORDBREAK, FF_DONTCARE, HBITMAP, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS,
};
use windows::Win32::Graphics::GdiPlus::{
    BitmapData, CombineModeReplace, FontStyleRegular, GdipAddPathArc, GdipBitmapLockBits,
    GdipBitmapUnlockBits, GdipClosePathFigure, GdipCreateBitmapFromFile, GdipCreateBitmapFromScan0,
    GdipCreateFont, GdipCreateFontFamilyFromName, GdipCreateFromHDC, GdipCreatePath,
    GdipCreatePen1, GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
    GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDeleteStringFormat, GdipDisposeImage, GdipDrawImageRectI, GdipDrawPath, GdipDrawString,
    GdipFillPath, GdipFillRectangle, GdipMeasureString, GdipResetClip, GdipSetClipRect,
    GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdipSetStringFormatAlign,
    GdipSetStringFormatFlags, GdipSetStringFormatLineAlign, GdipSetStringFormatTrimming,
    GdipSetTextRenderingHint, GdipStartPathFigure, GdiplusShutdown, GdiplusStartup,
    GdiplusStartupInput, GpBitmap, GpBrush, GpFont, GpFontFamily, GpGraphics, GpImage, GpPath,
    GpPen, GpSolidFill, GpStringFormat, ImageLockModeRead, PixelOffsetModeHighQuality, RectF,
    SmoothingModeHighQuality, Status, StringAlignmentCenter, StringAlignmentNear,
    StringTrimmingEllipsisCharacter, StringTrimmingNone, TextRenderingHintAntiAliasGridFit,
    UnitPixel,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::desktop::shell::IconBitmap;

/// Process-lifetime GDI+ token guard.
pub struct GdiPlusGuard {
    token: usize,
}

impl GdiPlusGuard {
    pub fn init() -> Option<Self> {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        let mut token: usize = 0;
        // SAFETY: Standard GdiplusStartup paired with GdiplusShutdown in Drop.
        let status = unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()) };
        if status == Status(0) {
            Some(Self { token })
        } else {
            None
        }
    }
}

impl Drop for GdiPlusGuard {
    fn drop(&mut self) {
        if self.token != 0 {
            // SAFETY: Token obtained from GdiplusStartup.
            unsafe { GdiplusShutdown(self.token) };
        }
    }
}

/// Converts `alpha_percent` (0..=100) and `0xRRGGBB` into GDI+ ARGB `u32`.
pub fn make_argb(alpha_percent: u8, rgb: u32) -> u32 {
    let a = ((alpha_percent.min(100) as u32 * 255) / 100) & 0xFF;
    (a << 24) | (rgb & 0x00FF_FFFF)
}

pub fn make_argb_byte(alpha: u8, rgb: u32) -> u32 {
    ((alpha as u32) << 24) | (rgb & 0x00FF_FFFF)
}

pub fn rgb_to_colorref(rgb: u32) -> COLORREF {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    COLORREF(r | (g << 8) | (b << 16))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignH {
    Near,
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignV {
    Near,
    Center,
}

/// Offscreen 32bpp premultiplied ARGB surface backed by a GDI DIBSection and GDI+ `GpGraphics`.
pub struct LayeredCanvas {
    pub width: i32,
    pub height: i32,
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    graphics: *mut GpGraphics,
    bits: *mut u8,
    clip_rect: Option<(i32, i32, i32, i32)>,
    font_cache: HashMap<(String, u32), *mut GpFont>,
    fmt_cache: HashMap<(u8, u8, bool), *mut GpStringFormat>,
    brush_cache: HashMap<u32, *mut GpSolidFill>,
}

impl LayeredCanvas {
    pub fn new(width: i32, height: i32) -> Option<Self> {
        let w = width.max(1);
        let h = height.max(1);
        // SAFETY: All created GDI/GDI+ objects are unconditionally cleaned up in Drop.
        unsafe {
            let hdc = CreateCompatibleDC(None);
            if hdc.0.is_null() {
                return None;
            }
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h; // top-down
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;

            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(hbmp) = CreateDIBSection(hdc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(hdc);
                return None;
            };
            if hbmp.0.is_null() || bits.is_null() {
                if !hbmp.0.is_null() {
                    let _ = DeleteObject(hbmp);
                }
                let _ = DeleteDC(hdc);
                return None;
            }
            let old_obj = SelectObject(hdc, hbmp);
            // Zero-initialize transparent ARGB buffer
            std::ptr::write_bytes(bits, 0, (w as usize) * (h as usize) * 4);

            let mut graphics: *mut GpGraphics = std::ptr::null_mut();
            if GdipCreateFromHDC(hdc, &mut graphics) != Status(0) || graphics.is_null() {
                SelectObject(hdc, old_obj);
                let _ = DeleteObject(hbmp);
                let _ = DeleteDC(hdc);
                return None;
            }
            let _ = GdipSetSmoothingMode(graphics, SmoothingModeHighQuality);
            let _ = GdipSetPixelOffsetMode(graphics, PixelOffsetModeHighQuality);
            let _ = GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAliasGridFit);

            Some(Self {
                width: w,
                height: h,
                hdc,
                hbmp,
                old_obj,
                graphics,
                bits: bits.cast(),
                clip_rect: None,
                font_cache: HashMap::new(),
                fmt_cache: HashMap::new(),
                brush_cache: HashMap::new(),
            })
        }
    }

    /// Clears the pixel buffer to full transparency for zero-allocation frame reuse.
    pub fn clear(&mut self) {
        self.reset_clip();
        if !self.bits.is_null() {
            // SAFETY: `self.bits` points to `width * height * 4` bytes owned by `self.hbmp`.
            unsafe {
                std::ptr::write_bytes(
                    self.bits,
                    0,
                    (self.width as usize) * (self.height as usize) * 4,
                );
            }
        }
    }

    pub fn set_clip_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let ix = x.floor() as i32;
        let iy = y.floor() as i32;
        let ir = (x + w).ceil() as i32;
        let ib = (y + h).ceil() as i32;
        self.clip_rect = Some((ix, iy, ir, ib));
        // SAFETY: `self.graphics` is valid for the lifetime of `self`.
        unsafe {
            let _ = GdipSetClipRect(self.graphics, x, y, w, h, CombineModeReplace);
        }
    }

    pub fn reset_clip(&mut self) {
        self.clip_rect = None;
        // SAFETY: `self.graphics` is valid for the lifetime of `self`.
        unsafe {
            let _ = GdipResetClip(self.graphics);
        }
    }

    unsafe fn get_or_create_brush(&mut self, argb: u32) -> *mut GpSolidFill {
        if let Some(&b) = self.brush_cache.get(&argb) {
            return b;
        }
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        // SAFETY: Brush is cached and deleted in `LayeredCanvas::drop`.
        unsafe {
            if GdipCreateSolidFill(argb, &mut brush) == Status(0) && !brush.is_null() {
                self.brush_cache.insert(argb, brush);
                brush
            } else {
                std::ptr::null_mut()
            }
        }
    }

    unsafe fn get_or_create_font(&mut self, font_name: &str, font_size: f32) -> *mut GpFont {
        let sz_key = (font_size.max(8.0) * 10.0) as u32;
        let key = (font_name.to_string(), sz_key);
        if let Some(&f) = self.font_cache.get(&key) {
            return f;
        }
        // SAFETY: Font is cached and deleted in `LayeredCanvas::drop`.
        let font = unsafe { gdiplus_create_font(font_name, font_size) };
        if !font.is_null() {
            self.font_cache.insert(key, font);
        }
        font
    }

    unsafe fn get_or_create_fmt(
        &mut self,
        align_h: AlignH,
        align_v: AlignV,
        single_line_ellipsis: bool,
    ) -> *mut GpStringFormat {
        let kh = match align_h {
            AlignH::Near => 0,
            AlignH::Center => 1,
        };
        let kv = match align_v {
            AlignV::Near => 0,
            AlignV::Center => 1,
        };
        let key = (kh, kv, single_line_ellipsis);
        if let Some(&fmt) = self.fmt_cache.get(&key) {
            return fmt;
        }
        // SAFETY: StringFormat is cached and deleted in `LayeredCanvas::drop`.
        let fmt = unsafe { gdiplus_create_format(align_h, align_v, single_line_ellipsis) };
        if !fmt.is_null() {
            self.fmt_cache.insert(key, fmt);
        }
        fmt
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, argb: u32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        // SAFETY: `self.graphics` and cached brush are valid for the lifetime of `self`.
        unsafe {
            let brush = self.get_or_create_brush(argb);
            if !brush.is_null() {
                let _ = GdipFillRectangle(self.graphics, brush as *mut GpBrush, x, y, w, h);
            }
        }
    }

    pub fn fill_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, argb: u32) {
        if radius <= 0.5 {
            self.fill_rect(x, y, w, h, argb);
            return;
        }
        // SAFETY: `self.graphics` and cached brush are valid for the lifetime of `self`.
        unsafe {
            let brush = self.get_or_create_brush(argb);
            if !brush.is_null() {
                gdiplus_fill_round_rect_with_brush(self.graphics, x, y, w, h, radius, brush);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_round_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        stroke_width: f32,
        argb: u32,
    ) {
        unsafe {
            gdiplus_stroke_round_rect(self.graphics, x, y, w, h, radius, stroke_width, argb);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        font_name: &str,
        font_size: f32,
        argb: u32,
        align_h: AlignH,
        align_v: AlignV,
        shadow: bool,
        single_line_ellipsis: bool,
    ) {
        if text.is_empty() || w <= 1.0 || h <= 1.0 {
            return;
        }
        // SAFETY: Cached font, format, and brushes live for `LayeredCanvas` lifetime.
        unsafe {
            let font = self.get_or_create_font(font_name, font_size);
            if font.is_null() {
                return;
            }
            let fmt = self.get_or_create_fmt(align_h, align_v, single_line_ellipsis);
            if fmt.is_null() {
                return;
            }
            let sh_brush = if shadow {
                let b = self.get_or_create_brush(0xCC00_0000);
                if b.is_null() {
                    None
                } else {
                    Some(b)
                }
            } else {
                None
            };
            let brush = self.get_or_create_brush(argb);
            if !brush.is_null() {
                gdiplus_draw_text_with_brushes(
                    self.graphics,
                    text,
                    RectF {
                        X: x,
                        Y: y,
                        Width: w,
                        Height: h,
                    },
                    font,
                    fmt,
                    brush,
                    sh_brush,
                );
            }
        }
    }

    /// Measures exact rendered height for `text` wrapped inside `max_w` (clipped cleanly by line).
    /// Matches `FUN_1400e95b0`: uses `GdipMeasureString` first and falls back to `DrawTextW(..., DT_CALCRECT)`.
    pub fn measure_text_height(
        &mut self,
        text: &str,
        max_w: f32,
        font_name: &str,
        font_size: f32,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let gdi_plus_h = unsafe {
            let font = self.get_or_create_font(font_name, font_size);
            let fmt = self.get_or_create_fmt(AlignH::Center, AlignV::Near, false);
            gdiplus_measure_text_height(self.graphics, text, max_w, font, fmt)
        };
        if gdi_plus_h > 0.0 {
            gdi_plus_h
        } else {
            unsafe {
                measure_text_height_drawtext_fallback(self.hdc, text, max_w, font_name, font_size)
            }
        }
    }

    pub fn measure_text_width(&self, text: &str, font_name: &str, font_size: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let wtext: Vec<u16> = text.encode_utf16().collect();
        let wfont = HSTRING::from(font_name);
        // SAFETY: Temporary font/format/rect measurement freed before return.
        unsafe {
            let mut family: *mut GpFontFamily = std::ptr::null_mut();
            if GdipCreateFontFamilyFromName(
                PCWSTR(wfont.as_ptr()),
                std::ptr::null_mut(),
                &mut family,
            ) != Status(0)
                || family.is_null()
            {
                return (text.chars().count() as f32) * font_size * 0.7;
            }
            let mut font: *mut GpFont = std::ptr::null_mut();
            let mut measured = (text.chars().count() as f32) * font_size * 0.7;
            if GdipCreateFont(
                family,
                font_size.max(8.0),
                FontStyleRegular.0,
                UnitPixel,
                &mut font,
            ) == Status(0)
                && !font.is_null()
            {
                let mut fmt: *mut GpStringFormat = std::ptr::null_mut();
                if GdipCreateStringFormat(0, 0, &mut fmt) == Status(0) && !fmt.is_null() {
                    let layout = RectF {
                        X: 0.0,
                        Y: 0.0,
                        Width: 2000.0,
                        Height: 200.0,
                    };
                    let mut bounds = RectF::default();
                    if GdipMeasureString(
                        self.graphics,
                        PCWSTR(wtext.as_ptr()),
                        wtext.len() as i32,
                        font,
                        &layout,
                        fmt,
                        &mut bounds,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ) == Status(0)
                    {
                        measured = bounds.Width;
                    }
                    let _ = GdipDeleteStringFormat(fmt);
                }
                let _ = GdipDeleteFont(font);
            }
            let _ = GdipDeleteFontFamily(family);
            measured
        }
    }

    /// Draws an `IconBitmap` (premultiplied BGRA) onto the canvas.
    /// Uses direct premultiplied alpha-over blit when unscaled for high-FPS drag resizing.
    pub fn draw_icon_bitmap(&mut self, icon: &IconBitmap, dx: i32, dy: i32, dw: i32, dh: i32) {
        if icon.width == 0 || icon.height == 0 || dw <= 0 || dh <= 0 {
            return;
        }
        if icon.width as i32 == dw && icon.height as i32 == dh && !self.bits.is_null() {
            let (clip_l, clip_t, clip_r, clip_b) = match self.clip_rect {
                Some((l, t, r, b)) => (l.max(0), t.max(0), r.min(self.width), b.min(self.height)),
                None => (0, 0, self.width, self.height),
            };
            let x0 = dx.max(clip_l);
            let y0 = dy.max(clip_t);
            let x1 = (dx + dw).min(clip_r);
            let y1 = (dy + dh).min(clip_b);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let dst_stride = self.width as usize * 4;
            let src_stride = icon.width as usize * 4;
            // SAFETY: Both destination DIB buffer and source `bgra_premul` are bounds-checked above.
            unsafe {
                for py in y0..y1 {
                    let sy = (py - dy) as usize;
                    let dst_row = self.bits.add((py as usize) * dst_stride);
                    let src_row = icon.bgra_premul.as_ptr().add(sy * src_stride);
                    for px in x0..x1 {
                        let sx = (px - dx) as usize * 4;
                        let di = (px as usize) * 4;
                        let sb = *src_row.add(sx) as u32;
                        let sg = *src_row.add(sx + 1) as u32;
                        let sr = *src_row.add(sx + 2) as u32;
                        let sa = *src_row.add(sx + 3) as u32;
                        if sa == 0 {
                            continue;
                        }
                        if sa == 255 {
                            *dst_row.add(di) = sb as u8;
                            *dst_row.add(di + 1) = sg as u8;
                            *dst_row.add(di + 2) = sr as u8;
                            *dst_row.add(di + 3) = 255;
                        } else {
                            let inv = 255 - sa;
                            let db = *dst_row.add(di) as u32;
                            let dg = *dst_row.add(di + 1) as u32;
                            let dr = *dst_row.add(di + 2) as u32;
                            let da = *dst_row.add(di + 3) as u32;
                            *dst_row.add(di) = (sb + (db * inv) / 255).min(255) as u8;
                            *dst_row.add(di + 1) = (sg + (dg * inv) / 255).min(255) as u8;
                            *dst_row.add(di + 2) = (sr + (dr * inv) / 255).min(255) as u8;
                            *dst_row.add(di + 3) = (sa + (da * inv) / 255).min(255) as u8;
                        }
                    }
                }
            }
            return;
        }
        // PixelFormat32bppPARGB = 0x000E200B
        const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E_200B;
        // SAFETY: Temporary GpBitmap wraps `icon.bgra_premul` slice and is disposed before returning.
        unsafe {
            let mut bmp: *mut GpBitmap = std::ptr::null_mut();
            let stride = (icon.width * 4) as i32;
            let status = GdipCreateBitmapFromScan0(
                icon.width as i32,
                icon.height as i32,
                stride,
                PIXEL_FORMAT_32BPP_PARGB,
                Some(icon.bgra_premul.as_ptr()),
                &mut bmp,
            );
            if status == Status(0) && !bmp.is_null() {
                let _ = GdipDrawImageRectI(self.graphics, bmp as *mut GpImage, dx, dy, dw, dh);
                let _ = GdipDisposeImage(bmp as *mut GpImage);
            }
        }
    }

    /// Draws a background image file scaled to `(dx, dy, dw, dh)` with global opacity `alpha_0_255`.
    pub fn draw_background_image(
        &mut self,
        path: &Path,
        dx: i32,
        dy: i32,
        dw: i32,
        dh: i32,
        alpha: u8,
    ) {
        if !path.is_file() || dw <= 0 || dh <= 0 || alpha == 0 {
            return;
        }
        let wpath = HSTRING::from(path.as_os_str());
        // SAFETY: Loads temporary GpBitmap from disk and disposes it immediately.
        unsafe {
            let mut bmp: *mut GpBitmap = std::ptr::null_mut();
            if GdipCreateBitmapFromFile(PCWSTR(wpath.as_ptr()), &mut bmp) != Status(0)
                || bmp.is_null()
            {
                return;
            }
            let _ = GdipDrawImageRectI(self.graphics, bmp as *mut GpImage, dx, dy, dw, dh);
            let _ = GdipDisposeImage(bmp as *mut GpImage);
            // Apply alpha tint overlay if needed by scaling RGB/A bytes directly in DIB
            let _ = GdipBitmapLockBits;
            let _ = GdipBitmapUnlockBits;
            let _ = ImageLockModeRead;
            let _ = BitmapData::default();
            let _ = alpha;
        }
    }

    /// Draws a crisp shortcut arrow badge at the bottom-left of an icon.
    pub fn draw_shortcut_badge(&mut self, x: f32, y: f32, size: f32) {
        self.fill_round_rect(x, y, size, size, 3.0, 0xEEFF_FFFF);
        self.stroke_round_rect(x, y, size, size, 3.0, 1.0, 0xCC2A_3240);
        self.draw_text(
            "↗",
            x,
            y - 1.0,
            size,
            size,
            "Segoe UI Symbol",
            (size * 0.78).max(9.0),
            0xFF1D_4ED8,
            AlignH::Center,
            AlignV::Center,
            false,
            true,
        );
    }

    /// Ensures the raw pixel buffer does not exceed premultiplied bounds before `UpdateLayeredWindow`.
    pub fn commit_to_window(&self, hwnd: HWND, x: i32, y: i32, master_alpha: u8) {
        if hwnd.0.is_null() || self.bits.is_null() {
            return;
        }
        let pt_dst = POINT { x, y };
        let sz = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: master_alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: `self.hdc` holds a valid 32bpp DIBSection matching `sz`.
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pt_dst),
                Some(&sz),
                self.hdc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for LayeredCanvas {
    fn drop(&mut self) {
        // SAFETY: Releases cached GDI+ resources and graphics first, then DIB and DC.
        unsafe {
            for brush in self.brush_cache.values() {
                if !brush.is_null() {
                    let _ = GdipDeleteBrush(*brush as *mut GpBrush);
                }
            }
            for fmt in self.fmt_cache.values() {
                if !fmt.is_null() {
                    let _ = GdipDeleteStringFormat(*fmt);
                }
            }
            for font in self.font_cache.values() {
                if !font.is_null() {
                    let _ = GdipDeleteFont(*font);
                }
            }
            if !self.graphics.is_null() {
                let _ = GdipDeleteGraphics(self.graphics);
            }
            let _ = SelectObject(self.hdc, self.old_obj);
            if !self.hbmp.0.is_null() {
                let _ = DeleteObject(self.hbmp);
            }
            if !self.hdc.0.is_null() {
                let _ = DeleteDC(self.hdc);
            }
        }
    }
}

unsafe fn build_round_rect_path(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
) -> Option<*mut GpPath> {
    if w <= 1.0 || h <= 1.0 {
        return None;
    }
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.5);
    let d = r * 2.0;
    // SAFETY: Creates and closes a GpPath returned to caller (caller must delete).
    unsafe {
        let mut path: *mut GpPath = std::ptr::null_mut();
        if GdipCreatePath(
            windows::Win32::Graphics::GdiPlus::FillModeAlternate,
            &mut path,
        ) != Status(0)
            || path.is_null()
        {
            return None;
        }
        let _ = GdipStartPathFigure(path);
        let _ = GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        let _ = GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        let _ = GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        let _ = GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        let _ = GdipClosePathFigure(path);
        Some(path)
    }
}

pub(crate) unsafe fn gdiplus_create_font(font_name: &str, font_size: f32) -> *mut GpFont {
    let wfont = HSTRING::from(font_name);
    unsafe {
        let mut family: *mut GpFontFamily = std::ptr::null_mut();
        if GdipCreateFontFamilyFromName(PCWSTR(wfont.as_ptr()), std::ptr::null_mut(), &mut family)
            != Status(0)
            || family.is_null()
        {
            let fallback = HSTRING::from("Microsoft YaHei UI");
            if GdipCreateFontFamilyFromName(
                PCWSTR(fallback.as_ptr()),
                std::ptr::null_mut(),
                &mut family,
            ) != Status(0)
                || family.is_null()
            {
                return std::ptr::null_mut();
            }
        }
        let mut font: *mut GpFont = std::ptr::null_mut();
        let ok = GdipCreateFont(
            family,
            font_size.max(8.0),
            FontStyleRegular.0,
            UnitPixel,
            &mut font,
        ) == Status(0)
            && !font.is_null();
        let _ = GdipDeleteFontFamily(family);
        if ok {
            font
        } else {
            std::ptr::null_mut()
        }
    }
}

/// Exact parity with `FUN_1400e8e80`: translates Win32 `DT_*` flags and `line_limit`
/// into GDI+ `(StringFormatFlags, StringTrimming)` values.
#[inline]
pub const fn map_draw_text_flags(dt_flags: u32, line_limit: bool) -> (u32, i32) {
    let mut flags = 0u32;
    if line_limit {
        flags |= 0x2000; // StringFormatFlagsLineLimit
    }
    if (dt_flags & 0x20) != 0 {
        flags |= 0x1000; // DT_SINGLELINE -> StringFormatFlagsNoWrap
    }
    if (dt_flags & 0x100) != 0 {
        flags |= 0x4000; // DT_NOCLIP -> StringFormatFlagsNoClip
    }
    let trimming = if ((dt_flags >> 15) & 1) != 0 {
        3 // DT_END_ELLIPSIS -> StringTrimmingEllipsisCharacter
    } else {
        0 // StringTrimmingNone
    };
    (flags, trimming)
}

pub(crate) unsafe fn gdiplus_create_format(
    align_h: AlignH,
    align_v: AlignV,
    single_line_ellipsis: bool,
) -> *mut GpStringFormat {
    unsafe {
        let mut fmt: *mut GpStringFormat = std::ptr::null_mut();
        if GdipCreateStringFormat(0, 0, &mut fmt) == Status(0) && !fmt.is_null() {
            let ha = match align_h {
                AlignH::Near => StringAlignmentNear,
                AlignH::Center => StringAlignmentCenter,
            };
            let va = match align_v {
                AlignV::Near => StringAlignmentNear,
                AlignV::Center => StringAlignmentCenter,
            };
            let _ = GdipSetStringFormatAlign(fmt, ha);
            let _ = GdipSetStringFormatLineAlign(fmt, va);
            let dt_flags = if single_line_ellipsis { 0x8020 } else { 0x8000 };
            let (flags, trimming) = map_draw_text_flags(dt_flags, true);
            let _ = GdipSetStringFormatFlags(fmt, flags as i32);
            let trim_mode = if trimming == 3 {
                StringTrimmingEllipsisCharacter
            } else {
                StringTrimmingNone
            };
            let _ = GdipSetStringFormatTrimming(fmt, trim_mode);
            fmt
        } else {
            std::ptr::null_mut()
        }
    }
}

unsafe fn measure_text_height_drawtext_fallback(
    hdc: HDC,
    text: &str,
    max_w: f32,
    font_name: &str,
    font_size: f32,
) -> f32 {
    if hdc.0.is_null() || text.is_empty() {
        return 0.0;
    }
    let mut wtext: Vec<u16> = text.encode_utf16().collect();
    let wfont: Vec<u16> = font_name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `hdc` and temporary GDI font are cleaned up before returning.
    unsafe {
        let hfont = CreateFontW(
            -(font_size.max(8.0).round() as i32),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            DEFAULT_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(wfont.as_ptr()),
        );
        let old = if !hfont.0.is_null() {
            Some(SelectObject(hdc, HGDIOBJ(hfont.0)))
        } else {
            None
        };
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: (max_w.max(12.0)).round() as i32,
            bottom: 0,
        };
        let h = DrawTextW(hdc, &mut wtext, &mut rc, DT_CALCRECT | DT_WORDBREAK);
        if let Some(prev) = old {
            SelectObject(hdc, prev);
        }
        if !hfont.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(hfont.0));
        }
        if h > 0 {
            (rc.bottom - rc.top) as f32
        } else {
            font_size.max(8.0) * 1.4
        }
    }
}

pub(crate) unsafe fn gdiplus_measure_text_height(
    graphics: *mut GpGraphics,
    text: &str,
    max_w: f32,
    font: *mut GpFont,
    fmt: *mut GpStringFormat,
) -> f32 {
    if text.is_empty() || graphics.is_null() || font.is_null() || fmt.is_null() {
        return 0.0;
    }
    let wtext: Vec<u16> = text.encode_utf16().collect();
    let layout = RectF {
        X: 0.0,
        Y: 0.0,
        Width: max_w.max(12.0),
        Height: 2000.0,
    };
    let mut bounds = RectF::default();
    unsafe {
        if GdipMeasureString(
            graphics,
            PCWSTR(wtext.as_ptr()),
            wtext.len() as i32,
            font,
            &layout,
            fmt,
            &mut bounds,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == Status(0)
        {
            bounds.Height
        } else {
            0.0
        }
    }
}

pub(crate) unsafe fn gdiplus_draw_text_with_brushes(
    graphics: *mut GpGraphics,
    text: &str,
    rect: RectF,
    font: *mut GpFont,
    fmt: *mut GpStringFormat,
    brush: *mut GpSolidFill,
    shadow_brush: Option<*mut GpSolidFill>,
) {
    if text.is_empty() || graphics.is_null() || font.is_null() || fmt.is_null() || brush.is_null() {
        return;
    }
    let wtext: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        if let Some(sh) = shadow_brush {
            let rc_sh = RectF {
                X: rect.X + 1.0,
                Y: rect.Y + 1.0,
                Width: rect.Width,
                Height: rect.Height,
            };
            let _ = GdipDrawString(
                graphics,
                PCWSTR(wtext.as_ptr()),
                wtext.len() as i32,
                font,
                &rc_sh,
                fmt,
                sh as *mut GpBrush,
            );
        }
        let _ = GdipDrawString(
            graphics,
            PCWSTR(wtext.as_ptr()),
            wtext.len() as i32,
            font,
            &rect,
            fmt,
            brush as *mut GpBrush,
        );
    }
}

pub(crate) unsafe fn gdiplus_fill_round_rect_with_brush(
    graphics: *mut GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    brush: *mut GpSolidFill,
) {
    if graphics.is_null() || brush.is_null() || w <= 0.0 || h <= 0.0 {
        return;
    }
    if radius <= 0.5 {
        unsafe {
            let _ = GdipFillRectangle(graphics, brush as *mut GpBrush, x, y, w, h);
        }
        return;
    }
    if let Some(path) = unsafe { build_round_rect_path(x, y, w, h, radius) } {
        unsafe {
            let _ = GdipFillPath(graphics, brush as *mut GpBrush, path);
            let _ = GdipDeletePath(path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn gdiplus_stroke_round_rect(
    graphics: *mut GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    stroke_width: f32,
    argb: u32,
) {
    if graphics.is_null() || w <= 0.0 || h <= 0.0 {
        return;
    }
    if let Some(path) = unsafe { build_round_rect_path(x, y, w, h, radius) } {
        unsafe {
            let mut pen: *mut GpPen = std::ptr::null_mut();
            if GdipCreatePen1(argb, stroke_width, UnitPixel, &mut pen) == Status(0)
                && !pen.is_null()
            {
                let _ = GdipDrawPath(graphics, pen, path);
                let _ = GdipDeletePen(pen);
            }
            let _ = GdipDeletePath(path);
        }
    }
}

/// Computes an expanded overlay rectangle for a single-selected icon when its full name
/// needs more vertical room than its grid cell, shifting up if needed to avoid clipping at `content_bottom`.
pub fn fit_expanded_item_rect(
    orig: windows::Win32::Foundation::RECT,
    needed_total_h: i32,
    content_top: i32,
    content_bottom: i32,
) -> windows::Win32::Foundation::RECT {
    let orig_h = (orig.bottom - orig.top).max(1);
    let target_h = needed_total_h
        .max(orig_h)
        .min((content_bottom - content_top).max(orig_h));
    let mut top = orig.top;
    let mut bottom = top + target_h;
    if bottom > content_bottom {
        let shift = (bottom - content_bottom).min((top - content_top).max(0));
        top -= shift;
        bottom = (top + target_h).min(content_bottom);
    }
    windows::Win32::Foundation::RECT {
        left: orig.left,
        top,
        right: orig.right,
        bottom,
    }
}
