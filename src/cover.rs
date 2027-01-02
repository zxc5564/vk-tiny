//! Tiny album cover loader using built-in Windows WIC (`Win32_Graphics_Imaging`).
//! Zero external image crates (~15 KB binary impact), exactly one 48x48 BGRA bitmap in RAM (~9 KB).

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

pub const COVER_PX: u32 = 48;
/// Unified thumbnail resolution matching the bottom player (`48x48` BGRA = 9,216 bytes).
/// One download & cache file serves Track List, Queue, VK Search, AND the bottom player!
pub const THUMB_PX: u32 = COVER_PX;
pub const THUMB_BYTES: usize = (THUMB_PX * THUMB_PX * 4) as usize;
pub const LIST_RAM_PX: u32 = 40;
pub const LIST_RAM_BYTES: usize = (LIST_RAM_PX * LIST_RAM_PX * 4) as usize;

/// Fast 64-bit FNV-1a content hash for deduplicating identical album covers in RAM.
#[inline]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Exact integer area-average downscale `48x48 -> 40x40` premultiplied BGRA (zero WIC, crisp!).
pub fn downscale_48_to_40(src: &[u8]) -> Option<Box<[u8]>> {
    if src.len() != THUMB_BYTES {
        return None;
    }
    let mut dst = vec![0u8; LIST_RAM_BYTES].into_boxed_slice();
    // Exact 6:5 ratio in sub-pixel units (domain 0..240):
    // each output pixel spans 6 units, each input pixel spans 5 units -> total weight 6*6 = 36.
    for dy in 0..40usize {
        let oy0 = dy * 6;
        let oy1 = oy0 + 6;
        let sy_start = oy0 / 5;
        let sy_end = (oy1 + 4) / 5;
        for dx in 0..40usize {
            let ox0 = dx * 6;
            let ox1 = ox0 + 6;
            let sx_start = ox0 / 5;
            let sx_end = (ox1 + 4) / 5;
            let mut acc = [0u32; 4];
            for sy in sy_start..sy_end.min(48) {
                let iy0 = sy * 5;
                let wy = (oy1.min(iy0 + 5) - oy0.max(iy0)) as u32;
                for sx in sx_start..sx_end.min(48) {
                    let ix0 = sx * 5;
                    let wx = (ox1.min(ix0 + 5) - ox0.max(ix0)) as u32;
                    let w = wy * wx;
                    let si = (sy * 48 + sx) * 4;
                    acc[0] += src[si] as u32 * w;
                    acc[1] += src[si + 1] as u32 * w;
                    acc[2] += src[si + 2] as u32 * w;
                    acc[3] += src[si + 3] as u32 * w;
                }
            }
            let di = (dy * 40 + dx) * 4;
            dst[di] = ((acc[0] + 18) / 36) as u8;
            dst[di + 1] = ((acc[1] + 18) / 36) as u8;
            dst[di + 2] = ((acc[2] + 18) / 36) as u8;
            dst[di + 3] = ((acc[3] + 18) / 36) as u8;
        }
    }
    Some(dst)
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

/// Downloads and decodes a crisp `48x48` premultiplied BGRA cover (9,216 bytes)
/// with anti-aliased rounded corners so `AlphaBlend` composites cleanly over any background.
pub fn fetch_and_decode_thumb(url: &str, user_agent: &str) -> Option<Box<[u8]>> {
    let bytes = fetch_cover_bytes(url, user_agent, 384 * 1024)?;
    #[cfg(windows)]
    let mut bgra = decode_with_wic_to_bgra(&bytes, THUMB_PX, THUMB_PX)?;
    #[cfg(target_os = "linux")]
    let mut bgra = decode_with_image_to_bgra(&bytes, THUMB_PX, THUMB_PX)?;
    #[cfg(not(any(windows, target_os = "linux")))]
    let mut bgra: Box<[u8]> = {
        let _ = bytes;
        return None;
    };
    apply_rounded_corner_alpha(&mut bgra, THUMB_PX as usize, 7.0);
    Some(bgra)
}

/// Creates a top-down 32-bit BGRA `HBITMAP` directly from a `THUMB_BYTES` buffer (no WIC needed!).
#[cfg(windows)]
pub fn create_thumb_hbitmap(bgra: &[u8]) -> Option<isize> {
    create_dib_hbitmap(bgra, THUMB_PX)
}

/// Creates a top-down 32-bit BGRA `HBITMAP` of arbitrary square size `px` (used for `48x48` and `32x32`).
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
        let mut buf = vec![200u8; THUMB_BYTES];
        apply_rounded_corner_alpha(&mut buf, THUMB_PX as usize, 7.0);
        // Far corners must be transparent
        assert_eq!(buf[3], 0);
        assert_eq!(buf[((THUMB_PX - 1) * 4 + 3) as usize], 0);
        // Center pixel preserves its original alpha and color
        let mid = ((THUMB_PX / 2) * THUMB_PX + (THUMB_PX / 2)) as usize * 4;
        assert_eq!(buf[mid + 3], 200);
        assert_eq!(buf[mid], 200);
    }

    #[test]
    fn downscale_48_to_40_preserves_solid_color_and_size() {
        let mut src = vec![0u8; THUMB_BYTES];
        for px in src.chunks_exact_mut(4) {
            px.copy_from_slice(&[30, 120, 210, 255]);
        }
        let dst = downscale_48_to_40(&src).unwrap();
        assert_eq!(dst.len(), LIST_RAM_BYTES);
        assert_eq!(&dst[..4], &[30, 120, 210, 255]);
        assert_eq!(&dst[dst.len() - 4..], &[30, 120, 210, 255]);
    }
}
