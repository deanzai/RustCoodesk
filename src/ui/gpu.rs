use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::SystemTime;
use windows::core::{Result, HSTRING};
use windows::Win32::Foundation::{GENERIC_READ, RECT};
use windows::Win32::Graphics::{
    Direct2D::{Common::*, *},
    DirectWrite::IDWriteTextLayout,
    Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    Gdi::HDC,
    Imaging::*,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

use super::directwrite::{Label, TextRenderer};
use crate::desktop::shell::IconBitmap;

pub(super) fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

const FORMAT: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT {
    format: DXGI_FORMAT_B8G8R8A8_UNORM,
    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
};

/// A DC target keeps per-pixel hit testing and the existing layered-window host.
/// The explicit HARDWARE type makes device creation failure observable.
pub(super) struct HardwareCanvas {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    icons: HashMap<usize, (Weak<IconBitmap>, ID2D1Bitmap)>,
    layouts: HashMap<Label, IDWriteTextLayout>,
    background: Option<(PathBuf, Option<SystemTime>, ID2D1Bitmap)>,
    clipped: bool,
    error: Option<windows::core::Error>,
}

impl HardwareCanvas {
    pub fn new(dc: HDC, width: i32, height: i32) -> Result<Self> {
        // SAFETY: the owning LayeredCanvas keeps the selected DIB and DC alive
        // until this target is released, all on the window thread.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_HARDWARE,
                pixelFormat: FORMAT,
                dpiX: 96.,
                dpiY: 96.,
                usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
                ..Default::default()
            })?;
            target.BindDC(
                dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
            )?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            Ok(Self {
                target,
                brush,
                icons: HashMap::new(),
                layouts: HashMap::new(),
                background: None,
                clipped: false,
                error: None,
            })
        }
    }

    pub fn begin(&mut self) {
        self.icons
            .retain(|_, (source, _)| source.strong_count() > 0);
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(Some(&D2D1_COLOR_F::default()));
        }
    }

    pub fn finish(&mut self) -> Result<()> {
        self.clip(None);
        unsafe {
            self.target.EndDraw(None, None)?;
        }
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        Ok(())
    }

    pub fn clip(&mut self, area: Option<D2D_RECT_F>) {
        unsafe {
            if self.clipped {
                self.target.PopAxisAlignedClip();
            }
            if let Some(area) = area {
                self.target
                    .PushAxisAlignedClip(&area, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            self.clipped = area.is_some();
        }
    }

    fn ink(&self, color: u32) -> &ID2D1SolidColorBrush {
        let [a, r, g, b] = color.to_be_bytes().map(|v| v as f32 / 255.);
        unsafe {
            self.brush.SetColor(&D2D1_COLOR_F { r, g, b, a });
        }
        &self.brush
    }

    pub fn rectangle(&self, area: D2D_RECT_F, radius: f32, stroke: Option<f32>, color: u32) {
        let shape = D2D1_ROUNDED_RECT {
            rect: area,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            if let Some(width) = stroke {
                self.target
                    .DrawRoundedRectangle(&shape, self.ink(color), width, None);
            } else if radius <= 0.5 {
                self.target.FillRectangle(&area, self.ink(color));
            } else {
                self.target.FillRoundedRectangle(&shape, self.ink(color));
            }
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: u32) {
        unsafe {
            self.target.DrawLine(
                D2D_POINT_2F { x: x1, y: y1 },
                D2D_POINT_2F { x: x2, y: y2 },
                self.ink(color),
                width,
                None,
            );
        }
    }

    pub fn text(
        &mut self,
        renderer: &TextRenderer,
        label: Label,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) {
        if self.layouts.len() >= 512 {
            self.layouts.clear();
        }
        let layout = match self.layouts.entry(label) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                match renderer.prepare_layout(e.key()) {
                    Ok(layout) => e.insert(layout),
                    Err(err) => {
                        self.error = Some(err);
                        return;
                    }
                }
            }
        }
        .clone();
        let origin = D2D_POINT_2F {
            x: x.round(),
            y: y.round(),
        };
        unsafe {
            if shadow {
                let alpha = ((color >> 24) as f32 * 0.45).round() as u32;
                self.target.DrawTextLayout(
                    D2D_POINT_2F {
                        x: origin.x + 1.,
                        y: origin.y + 1.,
                    },
                    &layout,
                    self.ink(alpha << 24),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
            self.target.DrawTextLayout(
                origin,
                &layout,
                self.ink(color),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    pub fn icon(&mut self, source: &Arc<IconBitmap>, area: D2D_RECT_F) {
        let id = Arc::as_ptr(source) as usize;
        // The weak reference prevents pointer reuse for a different image.
        if let std::collections::hash_map::Entry::Vacant(entry) = self.icons.entry(id) {
            let (width, height) = (source.width, source.height);
            if width == 0
                || height == 0
                || source.bgra_premul.len() as u64 != width as u64 * height as u64 * 4
            {
                return;
            }
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: FORMAT,
                dpiX: 96.,
                dpiY: 96.,
            };
            // SAFETY: CreateBitmap copies the checked, contiguous premultiplied buffer.
            let result = unsafe {
                self.target.CreateBitmap(
                    D2D_SIZE_U { width, height },
                    Some(source.bgra_premul.as_ptr().cast()),
                    width * 4,
                    &props,
                )
            };
            match result {
                Ok(bitmap) => {
                    entry.insert((Arc::downgrade(source), bitmap));
                }
                Err(err) => {
                    self.error = Some(err);
                    return;
                }
            }
        }
        unsafe {
            self.target.DrawBitmap(
                &self.icons[&id].1,
                Some(&area),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    pub fn background(&mut self, path: &Path, area: D2D_RECT_F, alpha: u8) {
        let modified = path.metadata().and_then(|m| m.modified()).ok();
        if !self
            .background
            .as_ref()
            .is_some_and(|(p, t, _)| p == path && *t == modified)
        {
            match self.load_background(path) {
                Ok(image) => self.background = Some((path.to_owned(), modified, image)),
                Err(err) => {
                    self.error = Some(err);
                    return;
                }
            }
        }
        if let Some((_, _, bitmap)) = &self.background {
            unsafe {
                self.target.DrawBitmap(
                    bitmap,
                    Some(&area),
                    alpha as f32 / 255.,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }

    fn load_background(&self, path: &Path) -> Result<ID2D1Bitmap> {
        unsafe {
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let decoder = wic.CreateDecoderFromFilename(
                &HSTRING::from(path.as_os_str()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnLoad,
            )?;
            let pixels =
                WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &decoder.GetFrame(0)?)?;
            self.target.CreateBitmapFromWicBitmap(&pixels, None)
        }
    }
}
