//! Drawing: Direct2D into a memory bitmap, shown with per-pixel alpha through
//! UpdateLayeredWindow. Fully transparent pixels let clicks through.

use std::collections::HashMap;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use windows::Foundation::Numerics::Matrix3x2;

const IDENTITY: Matrix3x2 = Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 };

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl R {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> R {
        R { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn inset(&self, d: f32) -> R {
        R::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }
    pub fn grow(&self, d: f32) -> R {
        self.inset(-d)
    }
    pub fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

pub fn rgb(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 255) as f32 / 255.0,
        g: ((hex >> 8) & 255) as f32 / 255.0,
        b: (hex & 255) as f32 / 255.0,
        a,
    }
}

/// The same colour, `a` times as opaque.
pub fn fade(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: c.a * a.clamp(0.0, 1.0), ..c }
}

pub fn mix(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Ui,
    Glyph,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub wic: IWICImagingFactory,
    formats: HashMap<(Font, u32, i32, Align), IDWriteTextFormat>,
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            Ok(Gfx { d2d, dw, wic, formats: HashMap::new() })
        }
    }

    pub fn format(&mut self, font: Font, size: f32, weight: i32, align: Align) -> IDWriteTextFormat {
        let key = (font, (size * 4.0) as u32, weight, align);
        if let Some(f) = self.formats.get(&key) {
            return f.clone();
        }
        let family: &HSTRING = match font {
            Font::Ui => h!("Segoe UI"),
            Font::Glyph => h!("Segoe MDL2 Assets"),
        };
        unsafe {
            let f = self
                .dw
                .CreateTextFormat(
                    family,
                    None,
                    DWRITE_FONT_WEIGHT(weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    h!("en-us"),
                )
                .expect("text format");
            let _ = f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&f) {
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                let _ = f.SetTrimming(&trim, &sign);
            }
            self.formats.insert(key, f.clone());
            f
        }
    }

    /// Where a caret can stand in a line of text: byte offsets and how far along they are.
    pub fn stops(&mut self, text: &str, size: f32) -> Vec<(usize, f32)> {
        let mut out = vec![(0, 0.0)];
        let f = self.format(Font::Ui, size, 400, Align::Left);
        let w: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dw.CreateTextLayout(&w, &f, 100_000.0, 200.0) else { return out };
            let mut n = 0u32;
            let _ = layout.GetClusterMetrics(None, &mut n); // only says how many there are
            let mut v = vec![DWRITE_CLUSTER_METRICS::default(); n as usize];
            if n == 0 || layout.GetClusterMetrics(Some(&mut v), &mut n).is_err() {
                return out;
            }
            let (mut x, mut at) = (0.0, 0);
            let mut chars = text.chars();
            for m in v {
                let mut units = m.length as usize;
                while units > 0 {
                    let Some(c) = chars.next() else { break };
                    at += c.len_utf8();
                    units = units.saturating_sub(c.len_utf16());
                }
                x += m.width;
                out.push((at, x));
            }
        }
        out
    }

    pub fn measure(&mut self, text: &str, font: Font, size: f32, weight: i32) -> f32 {
        let f = self.format(font, size, weight, Align::Left);
        let w: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            if let Ok(layout) = self.dw.CreateTextLayout(&w, &f, 4000.0, 200.0) {
                let mut m = DWRITE_TEXT_METRICS::default();
                if layout.GetMetrics(&mut m).is_ok() {
                    return m.widthIncludingTrailingWhitespace;
                }
            }
        }
        text.chars().count() as f32 * size * 0.55
    }
}

/// An icon handle to turn into a picture; `owned` icons are destroyed afterwards.
pub struct IconHandle {
    pub icon: HICON,
    pub owned: bool,
}

pub struct Surface {
    pub hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    bits: *mut u8,
    old: HGDIOBJ,
    pub pw: i32,
    pub ph: i32,
    pub rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    pub scale: f32,
    /// Where the last frame went, and how opaque.
    #[cfg(feature = "demo")]
    pub at: (i32, i32, u8),
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
}

impl Surface {
    pub fn new(gfx: &Gfx, hwnd: HWND, scale: f32) -> Result<Surface> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = gfx.d2d.CreateDCRenderTarget(&props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&rgb(0xFFFFFF, 1.0), None)?;
            let dc = CreateCompatibleDC(None);
            Ok(Surface { hwnd, dc, bmp: HBITMAP::default(), bits: std::ptr::null_mut(), old: HGDIOBJ::default(), pw: 0, ph: 0, rt, brush, scale, #[cfg(feature = "demo")] at: (0, 0, 0), bitmaps: HashMap::new() })
        }
    }

    fn resize(&mut self, pw: i32, ph: i32) {
        if pw == self.pw && ph == self.ph && !self.bmp.is_invalid() {
            return;
        }
        unsafe {
            if !self.bmp.is_invalid() {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bmp);
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: pw,
                    biHeight: -ph,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            self.bmp = CreateDIBSection(self.dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).expect("bitmap");
            self.bits = bits as *mut u8;
            self.old = SelectObject(self.dc, self.bmp);
        }
        self.pw = pw;
        self.ph = ph;
    }

    /// Starts a frame of `w`×`h` device-independent pixels.
    pub fn begin(&mut self, w: f32, h: f32) {
        let pw = (w * self.scale).ceil() as i32;
        let ph = (h * self.scale).ceil() as i32;
        self.resize(pw.max(1), ph.max(1));
        unsafe {
            let rc = RECT { left: 0, top: 0, right: self.pw, bottom: self.ph };
            let _ = self.rt.BindDC(self.dc, &rc);
            self.rt.BeginDraw();
            self.rt.SetTransform(&IDENTITY);
            self.rt.Clear(Some(&rgb(0, 0.0)));
        }
    }

    /// Draws everything after this scaled by `s` around (cx, cy), then moved by (dx, dy).
    pub fn transform(&self, s: f32, cx: f32, cy: f32, dx: f32, dy: f32) {
        let m = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx * (1.0 - s) + dx, M32: cy * (1.0 - s) + dy };
        unsafe { self.rt.SetTransform(&m) };
    }

    pub fn reset_transform(&self) {
        unsafe { self.rt.SetTransform(&IDENTITY) };
    }

    pub fn clip(&self, r: R) {
        unsafe { self.rt.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    }

    pub fn unclip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    /// Finishes the frame and puts it on screen at (x, y) in pixels.
    pub fn end(&mut self, x: i32, y: i32, alpha: u8) {
        #[cfg(feature = "demo")]
        {
            self.at = (x, y, alpha);
        }
        unsafe {
            if self.rt.EndDraw(None, None).is_err() {
                // The target was lost; pictures made for it are no good now.
                self.bitmaps.clear();
            }
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
            let pos = POINT { x, y };
            let size = SIZE { cx: self.pw, cy: self.ph };
            let src = POINT { x: 0, y: 0 };
            if let Err(e) = UpdateLayeredWindow(self.hwnd, None, Some(&pos), Some(&size), self.dc, Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA) {
                if std::env::var_os("DRIFTBAR_DEBUG").is_some() {
                    let _ = std::fs::write(crate::sys::data_dir().join("debug.txt"), format!("UpdateLayeredWindow {}x{} at {},{}: {}", self.pw, self.ph, x, y, e));
                }
            }
        }
    }

    pub fn fill_round(&self, r: R, radius: f32, c: D2D1_COLOR_F) {
        unsafe {
            self.brush.SetColor(&c);
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            self.rt.FillRoundedRectangle(&rr, &self.brush);
        }
    }

    pub fn stroke_round(&self, r: R, radius: f32, c: D2D1_COLOR_F, width: f32) {
        unsafe {
            self.brush.SetColor(&c);
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            self.rt.DrawRoundedRectangle(&rr, &self.brush, width, None);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, rad: f32, c: D2D1_COLOR_F) {
        unsafe {
            self.brush.SetColor(&c);
            let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rad, radiusY: rad };
            self.rt.FillEllipse(&e, &self.brush);
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, rad: f32, c: D2D1_COLOR_F, width: f32) {
        unsafe {
            self.brush.SetColor(&c);
            let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rad, radiusY: rad };
            self.rt.DrawEllipse(&e, &self.brush, width, None);
        }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: D2D1_COLOR_F, width: f32) {
        unsafe {
            self.brush.SetColor(&c);
            self.rt.DrawLine(D2D_POINT_2F { x: x0, y: y0 }, D2D_POINT_2F { x: x1, y: y1 }, &self.brush, width, None);
        }
    }

    /// A soft shadow under a rounded shape, made of a few widening layers.
    pub fn shadow(&self, r: R, radius: f32, strength: f32) {
        for i in 1..=6 {
            let d = i as f32 * 1.6;
            let a = strength * 0.045 * (7 - i) as f32 / 6.0;
            self.fill_round(R::new(r.x - d * 0.6, r.y - d * 0.3 + 2.5, r.w + d * 1.2, r.h + d * 1.2), radius + d, rgb(0, a));
        }
    }

    pub fn text(&self, gfx: &mut Gfx, s: &str, r: R, font: Font, size: f32, weight: i32, align: Align, c: D2D1_COLOR_F) {
        if s.is_empty() {
            return;
        }
        let f = gfx.format(font, size, weight, align);
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            self.brush.SetColor(&c);
            self.rt.DrawText(&w, &f, &r.d2d(), &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    /// Text with the byte ranges in `marks` bold and in colour `hi`; `lines` lets it wrap.
    pub fn marked(&self, gfx: &mut Gfx, s: &str, marks: &[(usize, usize)], r: R, size: f32, lines: bool, c: D2D1_COLOR_F, hi: D2D1_COLOR_F) {
        let f = gfx.format(Font::Ui, size, 400, Align::Left);
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = gfx.dw.CreateTextLayout(&w, &f, r.w, r.h) else { return };
            let Ok(brush) = self.rt.CreateSolidColorBrush(&hi, None) else { return };
            if lines {
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            }
            for &(a, b) in marks {
                let start = s[..a].encode_utf16().count() as u32;
                let range = DWRITE_TEXT_RANGE { startPosition: start, length: s[a..b].encode_utf16().count() as u32 };
                let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT(700), range);
                let _ = layout.SetDrawingEffect(&brush, range);
            }
            self.brush.SetColor(&c);
            self.rt.DrawTextLayout(D2D_POINT_2F { x: r.x, y: r.y }, &layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    pub fn glyph(&self, gfx: &mut Gfx, g: char, r: R, size: f32, c: D2D1_COLOR_F) {
        let mut b = [0u16; 2];
        let s = g.encode_utf16(&mut b);
        let f = gfx.format(Font::Glyph, size, 400, Align::Center);
        unsafe {
            self.brush.SetColor(&c);
            self.rt.DrawText(s, &f, &r.d2d(), &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    /// Draws a cached picture, loading it with `load` the first time `key` is seen.
    pub fn picture(&mut self, gfx: &Gfx, key: &str, r: R, opacity: f32, load: impl FnOnce() -> Option<IconHandle>) -> bool {
        if !self.bitmaps.contains_key(key) {
            let bmp = load().and_then(|ih| {
                let b = unsafe { bitmap_from_icon(gfx, &self.rt, ih.icon) };
                if ih.owned {
                    unsafe {
                        let _ = DestroyIcon(ih.icon);
                    }
                }
                b
            });
            self.bitmaps.insert(key.to_string(), bmp);
        }
        match self.bitmaps.get(key) {
            Some(Some(b)) => {
                unsafe {
                    self.rt.DrawBitmap(b, Some(&r.d2d()), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                }
                true
            }
            _ => false,
        }
    }

    /// Draws a cached picture made from a bitmap, fitted inside `r` without stretching.
    /// Returns where it went, or None if there is no picture.
    pub fn thumb(&mut self, gfx: &Gfx, key: &str, r: R, opacity: f32, load: impl FnOnce() -> Option<HBITMAP>) -> Option<R> {
        if !self.bitmaps.contains_key(key) {
            let bmp = load().and_then(|hb| {
                let b = unsafe { bitmap_from_hbitmap(gfx, &self.rt, hb) };
                unsafe {
                    let _ = DeleteObject(hb);
                }
                b
            });
            self.bitmaps.insert(key.to_string(), bmp);
        }
        let Some(Some(b)) = self.bitmaps.get(key) else { return None };
        let sz = unsafe { b.GetSize() };
        if sz.width <= 0.0 || sz.height <= 0.0 {
            return None;
        }
        let k = (r.w / sz.width).min(r.h / sz.height);
        let d = R::new(r.cx() - sz.width * k / 2.0, r.cy() - sz.height * k / 2.0, sz.width * k, sz.height * k);
        unsafe {
            self.rt.DrawBitmap(b, Some(&d.d2d()), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        }
        Some(d)
    }

    pub fn has_picture(&self, key: &str) -> bool {
        self.bitmaps.contains_key(key)
    }

    pub fn forget(&mut self, key: &str) {
        self.bitmaps.remove(key);
    }

    #[cfg(feature = "demo")]
    pub fn pixels(&self) -> (usize, usize, &[u8]) {
        let (w, h) = (self.pw as usize, self.ph as usize);
        (w, h, unsafe { std::slice::from_raw_parts(self.bits, w * h * 4) })
    }

    /// Writes the last frame to a 24-bit BMP, laid over a backdrop, for `--render`.
    pub fn save_bmp(&self, path: &std::path::Path) -> std::io::Result<()> {
        let (w, h) = (self.pw as usize, self.ph as usize);
        let row = (w * 3 + 3) & !3;
        let mut out = Vec::with_capacity(54 + row * h);
        let size = (54 + row * h) as u32;
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&[0u8; 24]);
        let px = unsafe { std::slice::from_raw_parts(self.bits, w * h * 4) };
        for y in (0..h).rev() {
            let start = out.len();
            for x in 0..w {
                let i = (y * w + x) * 4;
                let a = px[i + 3] as f32 / 255.0;
                // A blue-grey gradient stands in for a wallpaper.
                let t = x as f32 / w as f32;
                let bg = [(120.0 + 60.0 * t) as f32, (95.0 + 30.0 * t) as f32, (70.0 + 20.0 * t) as f32];
                for ch in 0..3 {
                    out.push((px[i + ch] as f32 + bg[ch] * (1.0 - a)).min(255.0) as u8);
                }
            }
            out.resize(start + row, 0);
        }
        std::fs::write(path, out)
    }
}

unsafe fn bitmap_from_hbitmap(gfx: &Gfx, rt: &ID2D1DCRenderTarget, hb: HBITMAP) -> Option<ID2D1Bitmap> {
    let mut wb = gfx.wic.CreateBitmapFromHBITMAP(hb, HPALETTE::default(), WICBitmapUseAlpha).ok()?;
    let (mut w, mut h) = (0u32, 0u32);
    wb.GetSize(&mut w, &mut h).ok()?;
    // Some pictures come without any transparency information at all; show those opaque.
    let mut px = vec![0u8; (w * h * 4) as usize];
    if wb.CopyPixels(std::ptr::null(), w * 4, &mut px).is_ok() && px.chunks_exact(4).all(|p| p[3] == 0) {
        wb = gfx.wic.CreateBitmapFromHBITMAP(hb, HPALETTE::default(), WICBitmapIgnoreAlpha).ok()?;
    }
    let conv = gfx.wic.CreateFormatConverter().ok()?;
    conv.Initialize(&wb, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
    rt.CreateBitmapFromWicBitmap(&conv, None).ok()
}

unsafe fn bitmap_from_icon(gfx: &Gfx, rt: &ID2D1DCRenderTarget, icon: HICON) -> Option<ID2D1Bitmap> {
    let wb = gfx.wic.CreateBitmapFromHICON(icon).ok()?;
    let conv = gfx.wic.CreateFormatConverter().ok()?;
    conv.Initialize(&wb, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
    rt.CreateBitmapFromWicBitmap(&conv, None).ok()
}
