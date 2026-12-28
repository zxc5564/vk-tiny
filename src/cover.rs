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
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

pub const COVER_PX: u32 = 48;

fn cover_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| build_http_agent(8, true))
}

/// Downloads a single small cover JPEG and decodes/scales it directly into a `48x48` 32-bit BGRA `HBITMAP`.
/// Returns raw `HBITMAP` handle as `isize` so the caller owns it and deletes it on track change.
pub fn fetch_and_decode_cover(url: &str, user_agent: &str) -> Option<isize> {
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
    // Cap cover payload at 512 KB to guarantee tiny memory usage
    let mut bytes = Vec::with_capacity(32 * 1024);
    resp.into_body()
        .into_reader()
        .take(512 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() < 128 {
        return None;
    }
    decode_with_wic_to_hbitmap(&bytes, COVER_PX, COVER_PX)
}

fn decode_with_wic_to_hbitmap(encoded: &[u8], dst_w: u32, dst_h: u32) -> Option<isize> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let need_uninit = hr.is_ok();

        let result = (|| -> Option<isize> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let stream = factory.CreateStream().ok()?;
            stream.InitializeFromMemory(encoded).ok()?;

            let decoder = factory
                .CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;

            let scaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeFant)
                .ok()?;

            let converter = factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &scaler,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: dst_w as i32,
                    biHeight: -(dst_h as i32), // top-down DIB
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

            // Copy directly from WIC into the DIB section (avoids extra 9 KB heap Vec!)
            let byte_len = (dst_w * dst_h * 4) as usize;
            let dst_slice = std::slice::from_raw_parts_mut(bits as *mut u8, byte_len);
            if converter.CopyPixels(ptr::null(), dst_w * 4, dst_slice).is_err() {
                let _ = DeleteObject(hbmp.into());
                return None;
            }
            Some(hbmp.0 as isize)
        })();

        if need_uninit {
            CoUninitialize();
        }
        result
    }
}
