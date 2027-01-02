//! Zero external image crates on Windows (~15 KB binary impact).
//! Stores compressed VK cover bytes on disk and decodes directly into exact physical DPI size
//! (`1:1`, single-pass WIC HighQualityCubic + gentle unsharp mask + post-resize rounded corners).

use crate::http;
use crate::vk_api::DESKTOP_UA;
use std::io::Read;
#[cfg(windows)]
use std::ptr;
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC,
};
#[cfg(windows)]
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
#[cfg(windows)]
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

/// Logical on-screen size of the bottom player album cover (`48x48`).
pub const PLAYER_PX: u32 = 48;
/// Logical on-screen size of track / queue covers (`36x36` inside `44 px` rows).
pub const LIST_PX: u32 = 36;
/// Logical on-screen size of sidebar playlist covers (`22x22` inside `28 px` rows).
pub const PLAYLIST_PX: u32 = 22;
/// Maximum allowed compressed cover size downloaded or read from disk (384 KB).
pub const MAX_ENCODED_BYTES: usize = 384 * 1024;
/// Minimum allowed compressed cover size (128 bytes).
pub const MIN_ENCODED_BYTES: usize = 128;

/// Fast 64-bit FNV-1a content hash for deduplicating identical album covers.
#[inline]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Validates basic image magic headers (JPEG, PNG, WebP, GIF) so corrupt/HTML junk is never cached.
#[inline]
pub fn looks_like_image(bytes: &[u8]) -> bool {
    if bytes.len() < MIN_ENCODED_BYTES || bytes.len() > MAX_ENCODED_BYTES {
        return false;
    }
    bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"GIF8")
}

/// Smooth DPI-proportional corner radius for square covers.
#[inline]
pub fn corner_radius_for_px(px: u32) -> f32 {
    (px as f32 * 0.165).clamp(4.0, 12.0)
}

/// Downloads raw compressed cover bytes (JPEG/PNG/WebP) from VK/CDN without decoding or resizing.
pub fn fetch_cover_bytes_raw(url: &str, user_agent: &str) -> Option<Box<[u8]>> {
    let bytes = fetch_cover_bytes(url, user_agent, MAX_ENCODED_BYTES as u64)?;
    looks_like_image(&bytes).then(|| bytes.into_boxed_slice())
}

/// Decodes compressed cover bytes directly into exact `dst_px x dst_px` premultiplied BGRA
/// in one pass (no double resampling), applies mild adaptive unsharp masking for small sizes,
/// and applies anti-aliased rounded corners last so edges stay crisp and bleed-free.
pub fn decode_cover_to_bgra(encoded: &[u8], dst_px: u32, radius: f32) -> Option<Box<[u8]>> {
    if dst_px == 0 || dst_px > 512 || !looks_like_image(encoded) {
        return None;
    }
    #[cfg(windows)]
    let mut bgra = decode_with_wic_to_bgra(encoded, dst_px, dst_px)?;
    #[cfg(target_os = "linux")]
    let mut bgra = decode_with_image_to_bgra(encoded, dst_px, dst_px)?;
    #[cfg(not(any(windows, target_os = "linux")))]
    let mut bgra: Box<[u8]> = {
        let _ = (encoded, radius);
        return None;
    };
    let amount = if dst_px <= 40 {
        0.28
    } else if dst_px <= 64 {
        0.22
    } else if dst_px <= 96 {
        0.16
    } else {
        0.0
    };
    if amount > 0.0 {
        apply_unsharp_mask_pbgra(&mut bgra, dst_px as usize, amount);
    }
    if radius > 0.0 {
        apply_rounded_corner_alpha(&mut bgra, dst_px as usize, radius);
    }
    Some(bgra)
}

/// Gentle 3x3 unsharp mask in premultiplied BGRA space (`0..=alpha` clamped to avoid halos).
pub fn apply_unsharp_mask_pbgra(buf: &mut [u8], size: usize, amount: f32) {
    if size < 3 || buf.len() != size * size * 4 || amount <= 0.0 {
        return;
    }
    let src = buf.to_vec();
    let stride = size * 4;
    for y in 0..size {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(size - 1);
        for x in 0..size {
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(size - 1);
            let idx = y * stride + x * 4;
            let a = src[idx + 3] as f32;
            if a < 1.0 {
                continue;
            }
            for ch in 0..3 {
                // Weighted 3x3 Gaussian-like blur kernel: [1 2 1; 2 4 2; 1 2 1] / 16
                let tl = src[y0 * stride + x0 * 4 + ch] as f32;
                let tc = src[y0 * stride + x * 4 + ch] as f32;
                let tr = src[y0 * stride + x1 * 4 + ch] as f32;
                let ml = src[y * stride + x0 * 4 + ch] as f32;
                let mc = src[idx + ch] as f32;
                let mr = src[y * stride + x1 * 4 + ch] as f32;
                let bl = src[y1 * stride + x0 * 4 + ch] as f32;
                let bc = src[y1 * stride + x * 4 + ch] as f32;
                let br = src[y1 * stride + x1 * 4 + ch] as f32;
                let blur = (tl + tr + bl + br + 2.0 * (tc + ml + mr + bc) + 4.0 * mc) * (1.0 / 16.0);
                let out = (mc + amount * (mc - blur)).clamp(0.0, a);
                buf[idx + ch] = out.round() as u8;
            }
        }
    }
}

fn fetch_cover_bytes(url: &str, user_agent: &str, max_bytes: u64) -> Option<Vec<u8>> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }
    let agent = http::shared_get_agent();
    let ua = if user_agent.is_empty() {
        DESKTOP_UA
    } else {
        user_agent
    };
    let resp = agent
        .get(url)
        .header("User-Agent", ua)
        .header("Referer", "https://vk.ru/")
        .call()
        .ok()?;
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    if resp
        .header("content-length")
        .and_then(|s| s.parse::<u64>().ok())
        .is_some_and(|n| n > max_bytes)
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(24 * 1024);
    resp.into_reader()
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() < 128 || (bytes.len() as u64) > max_bytes {
        return None;
    }
    Some(bytes)
}

/// Creates a top-down 32-bit BGRA `HBITMAP` of arbitrary square size `px`.
#[cfg(windows)]
pub fn create_dib_hbitmap(bgra: &[u8], px: u32) -> Option<isize> {
    let expected = (px as usize).checked_mul(px as usize)?.checked_mul(4)?;
    if bgra.len() != expected || px == 0 {
        return None;
    }
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: px as i32,
                biHeight: -(px as i32), // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let hbmp = CreateDIBSection(
            Some(HDC::default()),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )
        .ok()?;
        if bits.is_null() {
            let _ = DeleteObject(hbmp.into());
            return None;
        }
        ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, expected);
        Some(hbmp.0 as isize)
    }
}

/// Applies smooth anti-aliased rounded corners using premultiplied BGRA alpha.
pub fn apply_rounded_corner_alpha(buf: &mut [u8], size: usize, radius: f32) {
    if buf.len() != size * size * 4 || size == 0 {
        return;
    }
    let last = (size - 1) as f32;
    let r = radius.max(0.5);
    let r_lim = r.ceil() as usize;
    for y in 0..size {
        if y >= r_lim && y + r_lim < size {
            // Interior rows keep original alpha untouched (preserves transparent PNGs).
            continue;
        }
        for x in 0..size {
            let cx = if (x as f32) < r {
                r - 0.5
            } else if (x as f32) > last - r {
                last - r + 0.5
            } else {
                continue;
            };
            let cy = if (y as f32) < r {
                r - 0.5
            } else {
                last - r + 0.5
            };
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
            let idx = (y * size + x) * 4;
            if cov >= 0.999 {
                continue;
            } else if cov <= 0.001 {
                buf[idx] = 0;
                buf[idx + 1] = 0;
                buf[idx + 2] = 0;
                buf[idx + 3] = 0;
            } else {
                buf[idx] = ((buf[idx] as f32) * cov).round() as u8;
                buf[idx + 1] = ((buf[idx + 1] as f32) * cov).round() as u8;
                buf[idx + 2] = ((buf[idx + 2] as f32) * cov).round() as u8;
                buf[idx + 3] = ((buf[idx + 3] as f32) * cov).round() as u8;
            }
        }
    }
}

#[cfg(windows)]
struct WicThreadState {
    factory: std::mem::ManuallyDrop<IWICImagingFactory>,
    com_uninit: bool,
}

#[cfg(windows)]
impl Drop for WicThreadState {
    fn drop(&mut self) {
        // Release the WIC COM interface strictly BEFORE calling CoUninitialize().
        unsafe {
            std::mem::ManuallyDrop::drop(&mut self.factory);
            if self.com_uninit {
                CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
fn with_wic_factory<R>(f: impl FnOnce(&IWICImagingFactory) -> Option<R>) -> Option<R> {
    thread_local! {
        static WIC: std::cell::RefCell<Option<WicThreadState>> = const { std::cell::RefCell::new(None) };
    }
    WIC.with(|cell| {
        if cell.borrow().is_none() {
            let com_uninit = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
            let Ok(factory) = (unsafe {
                CoCreateInstance::<_, IWICImagingFactory>(
                    &CLSID_WICImagingFactory,
                    None,
                    CLSCTX_INPROC_SERVER,
                )
            }) else {
                if com_uninit {
                    unsafe {
                        CoUninitialize();
                    }
                }
                return None;
            };
            *cell.borrow_mut() = Some(WicThreadState {
                factory: std::mem::ManuallyDrop::new(factory),
                com_uninit,
            });
        }
        let guard = cell.borrow();
        let st = guard.as_ref()?;
        f(&st.factory)
    })
}

#[cfg(windows)]
fn decode_with_wic_to_bgra(encoded: &[u8], dst_w: u32, dst_h: u32) -> Option<Box<[u8]>> {
    with_wic_factory(|factory| unsafe {
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(encoded).ok()?;

        // WICDecodeMetadataCacheOnLoad + converting to 32bpp BGRA BEFORE scaling eliminates
        // the Windows WIC JPEG YCbCr+Fant bug that turns bottom edge rows dark green!
        let decoder = factory
            .CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut img_w, mut img_h) = (0u32, 0u32);
        frame.GetSize(&mut img_w, &mut img_h).ok()?;
        if img_w == 0 || img_h == 0 || img_w > 2560 || img_h > 2560 {
            return None;
        }

        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&converter, dst_w, dst_h, WICBitmapInterpolationModeHighQualityCubic)
            .ok()?;

        let byte_len = (dst_w * dst_h * 4) as usize;
        let mut buf = vec![0u8; byte_len].into_boxed_slice();
        scaler.CopyPixels(ptr::null(), dst_w * 4, &mut buf).ok()?;
        Some(buf)
    })
}

#[cfg(target_os = "linux")]
fn decode_with_image_to_bgra(encoded: &[u8], dst_w: u32, dst_h: u32) -> Option<Box<[u8]>> {
    use image::imageops::FilterType;
    use image::{ImageReader, Limits};
    use std::io::Cursor;

    let mut limits = Limits::default();
    limits.max_image_width = Some(2560);
    limits.max_image_height = Some(2560);
    limits.max_alloc = Some(32 * 1024 * 1024);

    let mut reader = ImageReader::new(Cursor::new(encoded))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits.clone());
    let (iw, ih) = reader.into_dimensions().ok()?;
    if iw == 0 || ih == 0 || iw > 2560 || ih > 2560 {
        return None;
    }

    let mut reader = ImageReader::new(Cursor::new(encoded))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let resized = img.resize_exact(dst_w, dst_h, FilterType::CatmullRom).to_rgba8();
    let mut bgra = vec![0u8; (dst_w * dst_h * 4) as usize].into_boxed_slice();
    for (dst, src) in bgra.chunks_exact_mut(4).zip(resized.as_raw().chunks_exact(4)) {
        let a = src[3] as u16;
        dst[0] = ((src[2] as u16 * a + 127) / 255) as u8; // B
        dst[1] = ((src[1] as u16 * a + 127) / 255) as u8; // G
        dst[2] = ((src[0] as u16 * a + 127) / 255) as u8; // R
        dst[3] = src[3]; // A
    }
    Some(bgra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_corner_alpha_clears_outer_corners_and_keeps_center() {
        let px = LIST_PX as usize;
        let mut buf = vec![200u8; px * px * 4];
        apply_rounded_corner_alpha(&mut buf, px, corner_radius_for_px(LIST_PX));
        // Far corners must be transparent
        assert_eq!(buf[3], 0);
        assert_eq!(buf[(px - 1) * 4 + 3], 0);
        // Center pixel preserves its original alpha and color
        let mid = ((px / 2) * px + (px / 2)) * 4;
        assert_eq!(buf[mid + 3], 200);
        assert_eq!(buf[mid], 200);
    }

    #[test]
    fn unsharp_mask_preserves_solid_color_and_premultiplied_alpha() {
        let px = 16usize;
        let mut solid = vec![0u8; px * px * 4];
        for p in solid.chunks_exact_mut(4) {
            p.copy_from_slice(&[30, 120, 180, 200]);
        }
        apply_unsharp_mask_pbgra(&mut solid, px, 0.3);
        assert!(solid.chunks_exact(4).all(|p| p == [30, 120, 180, 200]));

        // High-contrast edge stays strictly clamped to premultiplied alpha (`ch <= a`).
        let mut edge = vec![0u8; px * px * 4];
        for (i, p) in edge.chunks_exact_mut(4).enumerate() {
            let v = if (i % px) < px / 2 { 0 } else { 180 };
            p.copy_from_slice(&[v, v, v, 180]);
        }
        apply_unsharp_mask_pbgra(&mut edge, px, 0.4);
        assert!(edge
            .chunks_exact(4)
            .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
    }

    #[test]
    fn corner_radius_scales_cleanly() {
        assert!((corner_radius_for_px(36) - 5.94).abs() < 0.05);
        assert!((corner_radius_for_px(48) - 7.92).abs() < 0.05);
        assert_eq!(corner_radius_for_px(22), 4.0);
    }
}
