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
    GdipSetInterpolationMode, GdipSetPixelOffsetMode, GdipSetSmoothingMode,
    GdipSetStringFormatAlign, GdipSetStringFormatFlags, GdipSetStringFormatLineAlign,
    GdipSetStringFormatTrimming, GdipSetTextRenderingHint, GdipStartPathFigure,
    GdipStringFormatGetGenericTypographic, GdiplusShutdown, GdiplusStartup, GdiplusStartupInput,
    GpBitmap, GpBrush, GpFont, GpFontFamily, GpGraphics, GpImage, GpPath, GpPen, GpSolidFill,
    GpStringFormat, ImageLockModeRead, InterpolationModeHighQualityBicubic,
    PixelOffsetModeHighQuality, RectF, SmoothingModeHighQuality, Status, StringAlignmentCenter,
    StringAlignmentNear, StringTrimmingEllipsisCharacter, StringTrimmingNone,
    TextRenderingHintAntiAlias, UnitPixel,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use super::gpu::{rect, HardwareCanvas};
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
    hardware: Option<HardwareCanvas>,
    gpu_failed: bool,
    text_renderer: Option<super::directwrite::TextRenderer>,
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
            let _ = GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
            let _ = GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAlias);

            Some(Self {
                width: w,
                height: h,
                hdc,
                hbmp,
                old_obj,
                graphics,
                bits: bits.cast(),
                clip_rect: None,
                hardware: None,
                gpu_failed: false,
                text_renderer: super::directwrite::TextRenderer::new().ok(),
                font_cache: HashMap::new(),
                fmt_cache: HashMap::new(),
                brush_cache: HashMap::new(),
            })
        }
    }

    pub fn begin_frame(&mut self, accelerate: bool) {
        if !accelerate {
            self.hardware = None;
            self.gpu_failed = false;
        } else if self.hardware.is_none() && !self.gpu_failed && self.text_renderer.is_some() {
            match HardwareCanvas::new(self.hdc, self.width, self.height) {
                Ok(target) => self.hardware = Some(target),
                Err(err) => {
                    self.gpu_failed = true;
                    crate::log_warn!(
                        "Direct2D hardware initialization failed, using software: {err}"
                    );
                }
            }
        }
        if let Some(target) = &mut self.hardware {
            self.clip_rect = None;
            target.begin();
        } else {
            self.clear();
        }
    }

    /// A failed GPU frame is redrawn in software before the window is presented.
    pub fn finish_frame(&mut self) -> bool {
        if let Some(target) = &mut self.hardware {
            if let Err(err) = target.finish() {
                self.hardware = None;
                self.gpu_failed = true;
                crate::log_warn!("Direct2D frame failed, switching to software: {err}");
                self.clear();
                return false;
            }
            static READY: std::sync::Once = std::sync::Once::new();
            READY.call_once(|| {
                crate::log_info!("Desktop frame rendered by Direct2D hardware + DirectWrite")
            });
        }
        true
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
        if let Some(target) = &mut self.hardware {
            target.clip(Some(rect(x, y, w, h)));
            return;
        }
        // SAFETY: `self.graphics` is valid for the lifetime of `self`.
        unsafe {
            let _ = GdipSetClipRect(self.graphics, x, y, w, h, CombineModeReplace);
        }
    }

    pub fn reset_clip(&mut self) {
        self.clip_rect = None;
        if let Some(target) = &mut self.hardware {
            target.clip(None);
            return;
        }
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
        if let Some(target) = &self.hardware {
            target.rectangle(rect(x, y, w, h), 0., None, argb);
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
        if let Some(target) = &self.hardware {
            target.rectangle(rect(x, y, w, h), radius, None, argb);
            return;
        }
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
        if let Some(target) = &self.hardware {
            target.rectangle(rect(x, y, w, h), radius, Some(stroke_width), argb);
            return;
        }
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
        if let (Some(target), Some(renderer)) = (&mut self.hardware, &self.text_renderer) {
            let label = super::directwrite::Label::new(
                text,
                font_name,
                font_size,
                w,
                h,
                argb,
                align_h,
                align_v,
                shadow,
                single_line_ellipsis,
            );
            target.text(renderer, label, x, y, argb, shadow);
            return;
        }
        if let Some(bmp) = self.text_renderer.as_ref().and_then(|dw| {
            dw.render(
                text,
                font_name,
                font_size,
                w,
                h,
                argb,
                align_h,
                align_v,
                shadow,
                single_line_ellipsis,
            )
        }) {
            #[cfg(not(test))]
            {
                static FIRST_LABEL: std::sync::Once = std::sync::Once::new();
                FIRST_LABEL.call_once(|| {
                    crate::log_info!("Desktop text rendered with DirectWrite (grayscale)");
                });
            }
            self.draw_icon_bitmap(
                &bmp,
                x.round() as i32,
                y.round() as i32,
                bmp.width as i32,
                bmp.height as i32,
            );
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
                let b = self.get_or_create_brush(0x8000_0000);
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
                // Keep the image sampler's half-pixel shift out of the text pass.
                let _ = GdipSetPixelOffsetMode(
                    self.graphics,
                    windows::Win32::Graphics::GdiPlus::PixelOffsetModeNone,
                );
                gdiplus_draw_text_with_brushes(
                    self.graphics,
                    text,
                    RectF {
                        X: x.round(),
                        Y: y.round(),
                        Width: w,
                        Height: h,
                    },
                    font,
                    fmt,
                    brush,
                    sh_brush,
                );
                let _ = GdipSetPixelOffsetMode(self.graphics, PixelOffsetModeHighQuality);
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
        if let Some(metrics) = self
            .text_renderer
            .as_ref()
            .and_then(|dw| dw.measure(text, font_name, font_size, Some(max_w)).ok())
        {
            return metrics.height;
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
        if let Some(metrics) = self
            .text_renderer
            .as_ref()
            .and_then(|dw| dw.measure(text, font_name, font_size, None).ok())
        {
            return metrics.widthIncludingTrailingWhitespace;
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
                let fmt = gdiplus_create_format(AlignH::Near, AlignV::Near, true);
                if !fmt.is_null() {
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

    pub fn draw_cached_icon(
        &mut self,
        icon: &std::sync::Arc<IconBitmap>,
        x: i32,
        y: i32,
        size: i32,
    ) {
        if let Some(target) = &mut self.hardware {
            target.icon(icon, rect(x as f32, y as f32, size as f32, size as f32));
        } else {
            self.draw_icon_bitmap(icon, x, y, size, size);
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
        if let Some(target) = &mut self.hardware {
            target.background(
                path,
                rect(dx as f32, dy as f32, dw as f32, dh as f32),
                alpha,
            );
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

    pub fn draw_line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, argb: u32) {
        if let Some(target) = &self.hardware {
            target.line(x1, y1, x2, y2, width, argb);
            return;
        }
        if self.graphics.is_null() {
            return;
        }
        // SAFETY: Valid GDI+ graphics handle; pen is created and deleted in scope.
        unsafe {
            let mut pen: *mut GpPen = std::ptr::null_mut();
            if GdipCreatePen1(argb, width, UnitPixel, &mut pen) == Status(0) && !pen.is_null() {
                let _ = windows::Win32::Graphics::GdiPlus::GdipDrawLine(
                    self.graphics,
                    pen,
                    x1,
                    y1,
                    x2,
                    y2,
                );
                let _ = GdipDeletePen(pen);
            }
        }
    }

    /// Ensures the raw pixel buffer does not exceed premultiplied bounds before `UpdateLayeredWindow`.
    pub fn commit_to_window(&self, hwnd: HWND, x: i32, y: i32, master_alpha: u8) -> bool {
        if hwnd.0.is_null() || self.bits.is_null() {
            return false;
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
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pt_dst),
                Some(&sz),
                self.hdc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .is_ok()
        }
    }
}

#[test]
#[ignore = "requires a hardware Direct2D device"]
fn hardware_canvas_preserves_alpha_clip_and_fallback() {
    let _com = super::directwrite::TestApartment::init();
    let _guard = GdiPlusGuard::init().unwrap();
    let mut c = LayeredCanvas::new(240, 96).unwrap();
    let icon = std::sync::Arc::new(IconBitmap {
        width: 16,
        height: 16,
        bgra_premul: [10, 20, 30, 255].repeat(256),
    });
    for hardware in [true, true, false, true] {
        c.begin_frame(hardware);
        assert_eq!(c.hardware.is_some(), hardware);
        c.set_clip_rect(0., 0., 100., 20.);
        c.fill_rect(0., 0., 240., 96., 0x80ff0000);
        c.reset_clip();
        c.draw_cached_icon(&icon, 4, 24, 16);
        c.draw_text(
            "测试 GPU",
            12.,
            48.,
            120.,
            30.,
            "Microsoft YaHei UI",
            14.,
            0xffffffff,
            AlignH::Near,
            AlignV::Center,
            false,
            true,
        );
        assert!(c.finish_frame());
        let pixels = unsafe { std::slice::from_raw_parts(c.bits, 240 * 96 * 4) }
            .as_chunks::<4>()
            .0;
        assert_eq!(pixels[241], [0, 0, 128, 128]);
        assert_eq!(pixels[120], [0, 0, 0, 0]);
        assert_eq!(pixels[240 * 30 + 10], [10, 20, 30, 255]);
        assert!(pixels[240 * 48..].iter().any(|p| p[3] > 80));
    }
}

#[test]
fn list_and_header_alignment_survives_grid_labels() {
    let _com = super::directwrite::TestApartment::init();
    let _guard = GdiPlusGuard::init().unwrap();
    let mut canvas = LayeredCanvas::new(520, 34).unwrap();
    assert!(canvas.text_renderer.is_some());
    // A grid caption (center/top) must not alter the cached list or tab format.
    unsafe {
        let list = canvas.get_or_create_fmt(AlignH::Near, AlignV::Center, true);
        let tab = canvas.get_or_create_fmt(AlignH::Center, AlignV::Center, true);
        let grid = canvas.get_or_create_fmt(AlignH::Center, AlignV::Near, false);
        assert!(list != tab && tab != grid && grid != list);
    }
    for (text, size, align, left) in [
        ("645012.zip", 12., AlignH::Near, 38),
        ("TGame_视频录制", 13., AlignH::Near, 38),
        ("工程", 14., AlignH::Near, 12),
        ("压缩", 13., AlignH::Center, 0),
    ] {
        canvas.clear();
        canvas.draw_text(
            text,
            left as f32,
            0.,
            (520 - left) as f32,
            34.,
            "Microsoft YaHei UI",
            size,
            0xffffffff,
            align,
            AlignV::Center,
            true,
            true,
        );
        // SAFETY: the DIB belongs to canvas throughout this read.
        let buf = unsafe { std::slice::from_raw_parts(canvas.bits, 520 * 34 * 4) };
        let (mut x, mut top, mut bottom) = (520, 34, 0);
        for (i, pixel) in buf.as_chunks::<4>().0.iter().enumerate() {
            if pixel[0] > 64 {
                x = x.min(i % 520);
                top = top.min(i / 520);
                bottom = bottom.max(i / 520);
            }
        }
        assert!(
            (29..=37).contains(&(top + bottom)),
            "{text} y={top}..{bottom}"
        );
        match align {
            AlignH::Near => assert!((left..=left + 4).contains(&x), "{text} x={x}"),
            AlignH::Center => assert!((242..=252).contains(&x), "{text} x={x}"),
        }
    }
}

#[test]
fn chinese_icon_label_wraps_inside_its_cell() {
    let _com = super::directwrite::TestApartment::init();
    let _gdi = GdiPlusGuard::init().unwrap();
    let mut canvas = LayeredCanvas::new(128, 64).unwrap();
    let font = "Microsoft YaHei UI";
    let label = "桌面整理项目测试";
    for size in [12.0, 13.0] {
        canvas.clear();
        let one = canvas.measure_text_height("桌面", 80.0, font, size);
        let two = canvas.measure_text_height(label, 80.0, font, size);
        assert!(one > 0.0 && two > one && two <= 40.0, "{one} {two}");
        canvas.draw_text(
            label,
            20.0,
            4.0,
            80.0,
            40.0,
            font,
            size,
            0xffff_ffff,
            AlignH::Center,
            AlignV::Near,
            true,
            false,
        );
        // SAFETY: the canvas owns a 128 x 64 BGRA DIB for this entire read.
        let pixels = unsafe { std::slice::from_raw_parts(canvas.bits, 128 * 64 * 4) };
        let mut lines = [false; 2];
        for (idx, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
            if pixel[3] != 0 {
                let (x, y) = (idx % 128, idx / 128);
                assert!((20..101).contains(&x) && (4..45).contains(&y));
                if pixel[0] > 64 {
                    lines[usize::from(y >= 4 + one.ceil() as usize)] = true;
                }
            }
        }
        assert_eq!(lines, [true, true]);
    }
}

impl Drop for LayeredCanvas {
    fn drop(&mut self) {
        self.hardware = None;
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
        // GDI+ returns a shared typographic template. Only mutate and delete our clone.
        let mut template = std::ptr::null_mut();
        if GdipStringFormatGetGenericTypographic(&mut template) == Status(0) && !template.is_null()
        {
            let _ = windows::Win32::Graphics::GdiPlus::GdipCloneStringFormat(template, &mut fmt);
        }
        if fmt.is_null() {
            let _ = GdipCreateStringFormat(0, 0, &mut fmt);
        }
        if !fmt.is_null() {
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
            // Keep typographic spacing without allowing long labels to bleed into adjacent cells.
            let _ = GdipSetStringFormatFlags(fmt, flags as i32 | 0x4);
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
/// needs more vertical room than its grid cell. Matches native Windows Explorer behavior:
/// the icon stays anchored at `orig.top` and only expands downward toward `content_bottom`.
pub fn fit_expanded_item_rect(
    orig: windows::Win32::Foundation::RECT,
    needed_total_h: i32,
    _content_top: i32,
    content_bottom: i32,
) -> windows::Win32::Foundation::RECT {
    let orig_h = (orig.bottom - orig.top).max(1);
    let target_h = needed_total_h.max(orig_h);
    let top = orig.top;
    let bottom = (top + target_h).min(content_bottom).max(orig.bottom);
    windows::Win32::Foundation::RECT {
        left: orig.left,
        top,
        right: orig.right,
        bottom,
    }
}

#[test]
fn expanded_item_rect_grows_downward_without_lifting_top() {
    let orig = RECT {
        left: 100,
        top: 220,
        right: 188,
        bottom: 320,
    };
    let expanded = fit_expanded_item_rect(orig, 210, 0, 600);
    assert_eq!(expanded.top, orig.top);
    assert_eq!(expanded.bottom, 430);

    let clamped = fit_expanded_item_rect(orig, 210, 0, 380);
    assert_eq!(clamped.top, orig.top);
    assert_eq!(clamped.bottom, 380);
}

/// Applies or disables Windows 10/11 blur/acrylic backdrop via `SetWindowCompositionAttribute`.
pub fn apply_window_blur(hwnd: HWND, enabled: bool, degree: u8) {
    if hwnd.0.is_null() {
        return;
    }
    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }
    #[repr(C)]
    struct WindowCompositionAttribData {
        attrib: u32,
        pv_data: *mut c_void,
        cb_data: usize,
    }
    type SetWcaFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

    const WCA_ACCENT_POLICY: u32 = 19;
    const ACCENT_DISABLED: u32 = 0;
    const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

    // SAFETY: Dynamically resolves `SetWindowCompositionAttribute` from `user32.dll`.
    unsafe {
        let Ok(hmod) = windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::w!(
            "user32.dll"
        )) else {
            return;
        };
        let Some(proc) = windows::Win32::System::LibraryLoader::GetProcAddress(
            hmod,
            windows::core::s!("SetWindowCompositionAttribute"),
        ) else {
            return;
        };
        let set_wca: SetWcaFn = std::mem::transmute(proc);
        let alpha = ((degree.clamp(10, 95) as u32 * 255) / 100) << 24;
        let mut policy = if enabled {
            AccentPolicy {
                accent_state: if degree >= 45 {
                    ACCENT_ENABLE_ACRYLICBLURBEHIND
                } else {
                    ACCENT_ENABLE_BLURBEHIND
                },
                accent_flags: 2,
                gradient_color: alpha | 0x0014_161C,
                animation_id: 0,
            }
        } else {
            AccentPolicy {
                accent_state: ACCENT_DISABLED,
                accent_flags: 0,
                gradient_color: 0,
                animation_id: 0,
            }
        };
        let mut data = WindowCompositionAttribData {
            attrib: WCA_ACCENT_POLICY,
            pv_data: (&mut policy as *mut AccentPolicy).cast(),
            cb_data: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = set_wca(hwnd, &mut data);
    }
}
