//! Tiny album cover loader using built-in Windows WIC (`Win32_Graphics_Imaging`).
//! Zero external image crates (~15 KB binary impact), exactly one 48x48 BGRA bitmap in RAM (~9 KB).

use crate::vk_api::{build_http_agent, DESKTOP_UA};
use std::io::Read;
use std::ptr;
use std::sync::OnceLock;
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

pub const COVER_PX: u32 = 48;
/// Unified thumbnail resolution matching the bottom player (`48x48` BGRA = 9,216 bytes).
/// One download & cache file serves Track List, Queue, VK Search, AND the bottom player!
pub const THUMB_PX: u32 = COVER_PX;
pub const THUMB_BYTES: usize = (THUMB_PX * THUMB_PX * 4) as usize;

fn cover_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| build_http_agent(8, true))
}

fn fetch_cover_bytes(url: &str, user_agent: &str, max_bytes: u64) -> Option<Vec<u8>> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }
    let agent = cover_agent();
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
    if !(200..300).contains(&resp.status().as_u16()) {
        return None;
    }
    let mut bytes = Vec::with_capacity(24 * 1024);
    resp.into_body()
        .into_reader()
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
    let mut bgra = decode_with_wic_to_bgra(&bytes, THUMB_PX, THUMB_PX)?;
    apply_rounded_corner_alpha(&mut bgra, THUMB_PX as usize, 7.0);
    Some(bgra)
}

/// Creates a top-down 32-bit BGRA `HBITMAP` directly from a `THUMB_BYTES` buffer (no WIC needed!).
pub fn create_thumb_hbitmap(bgra: &[u8]) -> Option<isize> {
    if bgra.len() != THUMB_BYTES {
        return None;
    }
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: THUMB_PX as i32,
                biHeight: -(THUMB_PX as i32), // top-down DIB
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
        ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, THUMB_BYTES);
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
            // Fast path: interior rows are 100% opaque
            for x in 0..size {
                buf[(y * size + x) * 4 + 3] = 255;
            }
            continue;
        }
        for x in 0..size {
            let cx = if (x as f32) < r {
                r - 0.5
            } else if (x as f32) > last - r {
                last - r + 0.5
            } else {
                buf[(y * size + x) * 4 + 3] = 255;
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
                buf[idx + 3] = 255;
            } else if cov <= 0.001 {
                buf[idx] = 0;
                buf[idx + 1] = 0;
                buf[idx + 2] = 0;
                buf[idx + 3] = 0;
            } else {
                buf[idx] = ((buf[idx] as f32) * cov).round() as u8;
                buf[idx + 1] = ((buf[idx + 1] as f32) * cov).round() as u8;
                buf[idx + 2] = ((buf[idx + 2] as f32) * cov).round() as u8;
                buf[idx + 3] = (255.0 * cov).round() as u8;
            }
        }
    }
}

struct WicThreadState {
    factory: std::mem::ManuallyDrop<IWICImagingFactory>,
    com_uninit: bool,
}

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

        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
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
        // Center pixel must be fully opaque
        let mid = ((THUMB_PX / 2) * THUMB_PX + (THUMB_PX / 2)) as usize * 4;
        assert_eq!(buf[mid + 3], 255);
        assert_eq!(buf[mid], 200);
    }
}
