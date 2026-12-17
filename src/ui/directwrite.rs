use super::gdi::{AlignH, AlignV};
use crate::desktop::shell::IconBitmap;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use windows::core::{w, Result, HSTRING};
use windows::Win32::Graphics::{
    Direct2D::{Common::*, *},
    DirectWrite::*,
    Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    Imaging::*,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

#[cfg(test)]
pub(super) struct TestApartment;
#[cfg(test)]
impl TestApartment {
    pub fn init() -> Self {
        use windows::Win32::System::Com::*;
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        Self
    }
}
#[cfg(test)]
impl Drop for TestApartment {
    fn drop(&mut self) {
        unsafe { windows::Win32::System::Com::CoUninitialize() }
    }
}

#[test]
fn long_file_names_use_the_second_line_only_in_grid_mode() {
    let _com = TestApartment::init();
    let dw = TextRenderer::new().unwrap();
    for single in [false, true] {
        let bmp = dw
            .render(
                "ProcessExplorer",
                "Microsoft YaHei UI",
                12.,
                80.,
                40.,
                0xffffffff,
                AlignH::Center,
                AlignV::Near,
                false,
                single,
            )
            .unwrap();
        let second = bmp.bgra_premul[80 * 20 * 4..].iter().any(|&v| v > 64);
        assert_eq!(second, !single);
    }
}

#[test]
fn transparent_label_uses_cached_grayscale_pixels() {
    let _com = TestApartment::init();
    let dw = TextRenderer::new().unwrap();
    let render = |s| {
        dw.render(
            s,
            "Microsoft YaHei UI",
            13.,
            132.,
            30.,
            0xffffffff,
            AlignH::Near,
            AlignV::Center,
            false,
            true,
        )
        .unwrap()
    };
    let bitmap = render("工程 TGame_视频录制");
    assert!(Rc::ptr_eq(&bitmap, &render("工程 TGame_视频录制")));
    let pixels = bitmap.bgra_premul.as_chunks::<4>().0;
    assert!(pixels.iter().any(|p| p[3] > 0 && p[3] < 255));
    assert!(pixels.iter().any(|p| p[3] == 0));
    assert!(pixels
        .iter()
        .all(|p| p[0] == p[1] && p[1] == p[2] && p[2] <= p[3]));
}

#[derive(Hash, Eq, PartialEq)]
pub(super) struct Label {
    text: String,
    family: String,
    size: u32,
    width: u32,
    height: u32,
    color: u32,
    center_x: bool,
    center_y: bool,
    single: bool,
    shadow: bool,
}

impl Label {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        text: &str,
        family: &str,
        size: f32,
        w: f32,
        h: f32,
        color: u32,
        horizontal: AlignH,
        vertical: AlignV,
        shadow: bool,
        single: bool,
    ) -> Self {
        Self {
            text: text.into(),
            family: family.into(),
            size: size.to_bits(),
            width: w.round() as u32,
            height: h.round() as u32,
            color,
            center_x: horizontal == AlignH::Center,
            center_y: vertical == AlignV::Center,
            shadow,
            single,
        }
    }
}

#[derive(Default)]
struct Cache {
    images: HashMap<Label, Rc<IconBitmap>>,
    bytes: usize,
}

/// Owned by the window's UI thread. WIC provides a transparent premultiplied
/// surface compatible with both UpdateLayeredWindow and the quick box.
pub(super) struct TextRenderer {
    write: IDWriteFactory,
    draw: ID2D1Factory,
    imaging: IWICImagingFactory,
    cache: RefCell<Cache>,
}

impl TextRenderer {
    pub fn new() -> Result<Self> {
        // SAFETY: the application initializes the UI thread's COM apartment.
        unsafe {
            Ok(Self {
                write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                draw: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                imaging: CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?,
                cache: RefCell::default(),
            })
        }
    }

    fn layout(
        &self,
        text: &str,
        family: &str,
        size: f32,
        width: f32,
        height: f32,
        single: bool,
    ) -> Result<IDWriteTextLayout> {
        // SAFETY: DirectWrite copies the UTF-16 text and retains the format.
        unsafe {
            let format = self.write.CreateTextFormat(
                &HSTRING::from(family),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size.max(8.),
                w!("zh-CN"),
            )?;
            if single {
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            } else {
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
            }
            let layout = self.write.CreateTextLayout(
                &text.encode_utf16().collect::<Vec<_>>(),
                &format,
                width,
                height,
            )?;
            Ok(layout)
        }
    }

    pub fn measure(
        &self,
        text: &str,
        family: &str,
        size: f32,
        width: Option<f32>,
    ) -> Result<DWRITE_TEXT_METRICS> {
        let layout = self.layout(
            text,
            family,
            size,
            width.unwrap_or(65536.),
            65536.,
            width.is_none(),
        )?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            layout.GetMetrics(&mut metrics)?;
        }
        Ok(metrics)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        text: &str,
        family: &str,
        size: f32,
        w: f32,
        h: f32,
        color: u32,
        horizontal: AlignH,
        vertical: AlignV,
        shadow: bool,
        single: bool,
    ) -> Option<Rc<IconBitmap>> {
        let key = Label::new(
            text, family, size, w, h, color, horizontal, vertical, shadow, single,
        );
        if let Some(image) = self.cache.borrow().images.get(&key) {
            return Some(Rc::clone(image));
        }
        const LIMIT: usize = 16 * 1024 * 1024;
        let bytes = (key.width as usize)
            .checked_mul(key.height as usize)?
            .checked_mul(4)?;
        if bytes == 0 || bytes > LIMIT {
            return None;
        }
        let image = Rc::new(self.rasterize(&key, bytes).ok()?);
        let mut cache = self.cache.borrow_mut();
        if cache.bytes + bytes > LIMIT || cache.images.len() >= 512 {
            cache.images.clear();
            cache.bytes = 0;
        }
        cache.bytes += bytes;
        cache.images.insert(key, Rc::clone(&image));
        Some(image)
    }

    pub(super) fn prepare_layout(&self, key: &Label) -> Result<IDWriteTextLayout> {
        let (width, height) = (key.width, key.height);
        let layout = self.layout(
            &key.text,
            &key.family,
            f32::from_bits(key.size),
            width as f32,
            height as f32,
            key.single,
        )?;
        unsafe {
            if key.center_x {
                layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            }
            if key.center_y {
                layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            }
            let ellipsis = self.write.CreateEllipsisTrimmingSign(&layout)?;
            layout.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                },
                &ellipsis,
            )?;
        }
        Ok(layout)
    }

    fn rasterize(&self, key: &Label, bytes: usize) -> Result<IconBitmap> {
        let (width, height) = (key.width, key.height);
        let layout = self.prepare_layout(key)?;
        // SAFETY: EndDraw completes before reading the premultiplied WIC bitmap.
        unsafe {
            let bitmap = self.imaging.CreateBitmap(
                width,
                height,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnLoad,
            )?;
            let target = self.draw.CreateWicBitmapRenderTarget(
                &bitmap,
                &D2D1_RENDER_TARGET_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.,
                    dpiY: 96.,
                    ..Default::default()
                },
            )?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let [a, r, g, b] = key.color.to_be_bytes().map(|v| v as f32 / 255.);
            let ink = target.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None)?;
            let shadow = if key.shadow {
                Some(target.CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        a: a * 0.45,
                        ..Default::default()
                    },
                    None,
                )?)
            } else {
                None
            };
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F::default()));
            if let Some(shadow) = shadow {
                target.DrawTextLayout(
                    D2D_POINT_2F { x: 1., y: 1. },
                    &layout,
                    &shadow,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
            target.DrawTextLayout(
                D2D_POINT_2F::default(),
                &layout,
                &ink,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
            target.EndDraw(None, None)?;
            let mut bgra_premul = vec![0; bytes];
            bitmap.CopyPixels(std::ptr::null(), width * 4, &mut bgra_premul)?;
            Ok(IconBitmap {
                width,
                height,
                bgra_premul,
            })
        }
    }
}
