use std::{io, ptr};

use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
                },
                D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
                D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
                D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Factory,
                ID2D1StrokeStyle,
            },
            DirectWrite::{
                DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS,
                DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory,
                IDWriteTextFormat,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::HDC as DrawingDC,
        },
    },
    core::w,
};
use windows_numerics::Vector2;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, SIZE},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
        HGDIOBJ, SelectObject,
    },
    UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow},
};

use super::NoticeItem;

const HEIGHT: f32 = 48.0;
const TEXT_LEFT: f32 = 46.0;
const TEXT_RIGHT: f32 = 16.0;
const MIN_WIDTH: f32 = 126.0;

pub(super) struct Painter {
    factory: ID2D1Factory,
    strokes: ID2D1StrokeStyle,
    text_factory: IDWriteFactory,
    text_format: IDWriteTextFormat,
}

impl Painter {
    #[allow(unsafe_code)]
    pub(super) fn new() -> windows::core::Result<Self> {
        // All graphics resources are created and released on the OSD thread.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let strokes = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    ..Default::default()
                },
                None,
            )?;
            let text_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let text_format = text_factory.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                16.0,
                w!(""),
            )?;
            text_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            text_format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(Self {
                factory,
                strokes,
                text_factory,
                text_format,
            })
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn draw(
        &self,
        items: &[NoticeItem],
        dpi: u32,
        max_width_px: i32,
    ) -> io::Result<Surface> {
        let scale = dpi as f32 / 96.0;
        let max_width = max_width_px as f32 / scale;
        let text_width = (max_width - TEXT_LEFT - TEXT_RIGHT).max(1.0);
        let height = HEIGHT * items.len() as f32;
        // The layout is measured in DIPs and drawn directly into a native-pixel surface.
        unsafe {
            let mut layouts = Vec::with_capacity(items.len());
            let mut widest = 0.0_f32;
            for item in items {
                let text: Vec<_> = item.text.encode_utf16().collect();
                let layout = self.text_factory.CreateTextLayout(
                    &text,
                    &self.text_format,
                    text_width,
                    HEIGHT,
                )?;
                let mut metrics = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut metrics)?;
                widest = widest.max(metrics.width);
                layouts.push(layout);
            }
            let width = (widest.ceil() + TEXT_LEFT + TEXT_RIGHT)
                .max(MIN_WIDTH)
                .min(max_width);
            let size = SIZE {
                cx: (width * scale).ceil() as i32,
                cy: (height * scale).ceil() as i32,
            };
            let surface = Surface::new(size)?;
            let target = self
                .factory
                .CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi as f32,
                    dpiY: dpi as f32,
                    ..Default::default()
                })?;
            target.BindDC(
                DrawingDC(surface.dc),
                &RECT {
                    left: 0,
                    top: 0,
                    right: size.cx,
                    bottom: size.cy,
                },
            )?;
            let foreground = target.CreateSolidColorBrush(&color(0xf5f5f5), None)?;
            let background = target.CreateSolidColorBrush(&color(0x28282b), None)?;
            let border = target.CreateSolidColorBrush(&color(0x48484d), None)?;
            let card = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: size.cx as f32 / scale - 0.5,
                    bottom: size.cy as f32 / scale - 0.5,
                },
                radiusX: 9.0,
                radiusY: 9.0,
            };
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F::default()));
            target.FillRoundedRectangle(&card, &background);
            target.DrawRoundedRectangle(&card, &border, 1.0, None);
            for (row, (item, layout)) in items.iter().zip(&layouts).enumerate() {
                let top = row as f32 * HEIGHT;
                let point = |(x, y)| Vector2::new(14.0 + x * 1.4, top + 14.2 + y * 1.4);
                for path in item.symbol.paths() {
                    for segment in path.windows(2) {
                        target.DrawLine(
                            point(segment[0]),
                            point(segment[1]),
                            &foreground,
                            1.8,
                            &self.strokes,
                        );
                    }
                }
                target.DrawTextLayout(
                    Vector2::new(TEXT_LEFT, top),
                    layout,
                    &foreground,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
            target.EndDraw(None, None)?;
            Ok(surface)
        }
    }
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    let component = |shift| ((rgb >> shift) & 0xff_u32) as f32 / 255.0;
    D2D1_COLOR_F {
        r: component(16),
        g: component(8),
        b: component(0),
        a: 1.0,
    }
}

pub(super) struct Surface {
    pub(super) size: SIZE,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    #[cfg(test)]
    pixels: *const u32,
}

impl Surface {
    #[allow(unsafe_code)]
    fn new(size: SIZE) -> io::Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.cx,
                biHeight: -size.cy,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = ptr::null_mut();
        // The selected top-down bitmap owns the premultiplied BGRA pixels.
        unsafe {
            let dc = CreateCompatibleDC(ptr::null_mut());
            if dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let bitmap =
                CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, ptr::null_mut(), 0);
            if bitmap.is_null() {
                let error = io::Error::last_os_error();
                DeleteDC(dc);
                return Err(error);
            }
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() {
                let error = io::Error::last_os_error();
                DeleteObject(bitmap);
                DeleteDC(dc);
                return Err(error);
            }
            Ok(Self {
                size,
                dc,
                bitmap,
                previous,
                #[cfg(test)]
                pixels: pixels.cast(),
            })
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn present(&self, window: HWND, position: POINT) -> io::Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        // The compositor takes a copy while the source DC and its bitmap are alive.
        let ok = unsafe {
            UpdateLayeredWindow(
                window,
                ptr::null_mut(),
                &position,
                &self.size,
                self.dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for Surface {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, slice};

    use super::*;
    use crate::osd::{Notice, StatusSymbol, setup, show};
    use windows_sys::Win32::{
        Graphics::Gdi::GdiFlush,
        UI::WindowsAndMessaging::{DestroyWindow, IsWindowVisible},
    };

    #[test]
    #[ignore = "requires a private Windows desktop"]
    #[allow(unsafe_code)]
    fn native_osd_draws_status_symbols_at_display_scale() -> io::Result<()> {
        let output = std::env::var_os("KOBA_OSD_CAPTURE_DIR").map(PathBuf::from);
        let (window, painter) = setup()?;
        let cases = [
            ("quiet", "Тихий", StatusSymbol::Quiet),
            ("balanced", "Сбалансированный", StatusSymbol::Balanced),
            ("performance", "Производительный", StatusSymbol::Turbo),
            ("microphone", "Микрофон включён", StatusSymbol::Microphone),
            (
                "microphone-muted",
                "Микрофон отключён",
                StatusSymbol::MicrophoneMuted,
            ),
            ("refresh", "165 Гц", StatusSymbol::Display),
        ];
        let result = (|| {
            for dpi in [96, 144, 192] {
                for (id, label, symbol) in cases {
                    let frame = painter.draw(
                        &[NoticeItem {
                            text: label.into(),
                            symbol,
                        }],
                        dpi,
                        1024,
                    )?;
                    assert_eq!(frame.size.cy, 48 * dpi as i32 / 96);
                    unsafe { GdiFlush() };
                    // The DIB belongs to this frame, including while its pixels are inspected.
                    let pixels = unsafe {
                        slice::from_raw_parts(
                            frame.pixels,
                            (frame.size.cx * frame.size.cy) as usize,
                        )
                    };
                    assert_eq!(pixels[0] >> 24, 0, "{id} needs transparent corners");
                    let count_ink = |left, right| {
                        pixels
                            .chunks_exact(frame.size.cx as usize)
                            .flat_map(|row| {
                                &row[left * dpi as usize / 96..right * dpi as usize / 96]
                            })
                            .filter(|&&pixel| pixel & 0xff > 0xa0)
                            .count()
                    };
                    assert!(count_ink(14, 34) > 40, "{id} needs a visible icon");
                    assert!(count_ink(46, 112) > 40, "{id} needs a visible label");
                    if let Some(output) = &output {
                        fs::create_dir_all(output)?;
                        let mut ppm =
                            format!("P6\n{} {}\n255\n", frame.size.cx, frame.size.cy).into_bytes();
                        for &pixel in pixels {
                            let backdrop = 28 * (255 - (pixel >> 24)) / 255;
                            ppm.extend(
                                [16, 8, 0]
                                    .map(|shift| (((pixel >> shift) & 0xff) + backdrop) as u8),
                            );
                        }
                        fs::write(output.join(format!("{id}-{dpi}.ppm")), ppm)?;
                    }
                }
            }
            show(
                window,
                &painter,
                &Notice {
                    items: vec![
                        NoticeItem {
                            text: "Сбалансированный".into(),
                            symbol: StatusSymbol::Balanced,
                        },
                        NoticeItem {
                            text: "165 Гц".into(),
                            symbol: StatusSymbol::Display,
                        },
                    ],
                    position: Default::default(),
                    monitor: Default::default(),
                    visible: true,
                    sound: false,
                },
            )?;
            assert_ne!(unsafe { IsWindowVisible(window) }, 0);
            Ok(())
        })();
        unsafe { DestroyWindow(window) };
        result
    }
}
