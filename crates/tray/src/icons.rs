//! Tray icons: the app icon (decoded from the embedded `.ico`) with a small colored status badge
//! drawn into its bottom-right corner. Built once at startup — four tiny HICONs, no assets on disk.

use std::ffi::c_void;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, GetDC, GetDIBits, ReleaseDC, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, CreateIconIndirect, DestroyIcon, GetIconInfo, HICON, ICONINFO,
    LR_DEFAULTCOLOR,
};

static APP_ICO: &[u8] = include_bytes!("../../ui/assets/openwincache.ico");

/// Picks the image inside the `.ico` that best fits `size` (smallest entry >= size, else largest).
fn ico_entry(size: i32) -> Option<&'static [u8]> {
    let d = APP_ICO;
    if d.len() < 6 || u16::from_le_bytes([d[2], d[3]]) != 1 {
        return None;
    }
    let count = u16::from_le_bytes([d[4], d[5]]) as usize;
    let mut best: Option<(i32, &'static [u8])> = None;
    for i in 0..count {
        let e = 6 + i * 16;
        let entry = d.get(e..e + 16)?;
        let w = if entry[0] == 0 { 256 } else { entry[0] as i32 };
        let len = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let off = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        let Some(img) = d.get(off..off + len) else { continue };
        let better = match best {
            None => true,
            Some((bw, _)) => {
                if bw < size {
                    w > bw
                } else {
                    w >= size && w < bw
                }
            }
        };
        if better {
            best = Some((w, img));
        }
    }
    best.map(|(_, img)| img)
}

pub fn app_icon(size: i32) -> Option<HICON> {
    let img = ico_entry(size)?;
    unsafe { CreateIconFromResourceEx(img, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) }.ok()
}

fn bmi(size: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Reads the icon's 32bpp BGRA pixels (straight alpha), top-down.
fn icon_pixels(icon: HICON, size: i32) -> Option<Vec<u8>> {
    let mut ii = ICONINFO::default();
    unsafe { GetIconInfo(icon, &mut ii) }.ok()?;
    let mut px = vec![0u8; (size * size * 4) as usize];
    let mut info = bmi(size);
    let lines = unsafe {
        let hdc = GetDC(None);
        let n = GetDIBits(
            hdc,
            ii.hbmColor,
            0,
            size as u32,
            Some(px.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, hdc);
        let _ = DeleteObject(ii.hbmColor);
        let _ = DeleteObject(ii.hbmMask);
        n
    };
    if lines == 0 {
        return None;
    }
    // Icons without an alpha channel: treat every pixel as opaque.
    if px.chunks_exact(4).all(|p| p[3] == 0) {
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    }
    Some(px)
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// Returns a copy of `base` with a filled circle badge of color `rgb` in the bottom-right corner,
/// separated from the logo by a transparent ring so it reads on light and dark taskbars.
pub fn badged(base: HICON, size: i32, rgb: (u8, u8, u8)) -> Option<HICON> {
    let mut px = icon_pixels(base, size)?;
    let s = size as f32;
    let r = (s * 0.23).max(3.0);
    let gap = (s / 16.0).max(1.0);
    let (cx, cy) = (s - r, s - r);
    for y in 0..size {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            // Cut a transparent ring around the badge.
            let cut = clamp01(r + gap - d + 0.5);
            let a_src = px[i + 3] as f32 / 255.0 * (1.0 - cut);
            let cov = clamp01(r - d + 0.5);
            let a_out = cov + a_src * (1.0 - cov);
            if a_out <= 0.0 {
                px[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let mix = |fill: u8, src: u8| -> u8 {
                ((fill as f32 * cov + src as f32 * a_src * (1.0 - cov)) / a_out).round() as u8
            };
            px[i] = mix(rgb.2, px[i]);
            px[i + 1] = mix(rgb.1, px[i + 1]);
            px[i + 2] = mix(rgb.0, px[i + 2]);
            px[i + 3] = (a_out * 255.0).round() as u8;
        }
    }
    unsafe {
        let info = bmi(size);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color: HBITMAP = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(color);
            return None;
        }
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits.cast::<u8>(), px.len());
        let mask_bits = vec![0u8; ((size as usize).div_ceil(16) * 2) * size as usize];
        let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
        let ii = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(color);
        let _ = DeleteObject(mask);
        icon
    }
}

pub fn destroy(icon: HICON) {
    if !icon.is_invalid() {
        unsafe {
            let _ = DestroyIcon(icon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_width(img: &[u8]) -> u32 {
        // Every entry in the bundled .ico is a PNG; width is the big-endian u32 at offset 16.
        assert_eq!(&img[..8], b"\x89PNG\r\n\x1a\n");
        u32::from_be_bytes([img[16], img[17], img[18], img[19]])
    }

    #[test]
    fn picks_smallest_entry_that_is_large_enough() {
        assert_eq!(entry_width(ico_entry(16).unwrap()), 16);
        assert_eq!(entry_width(ico_entry(20).unwrap()), 32);
        assert_eq!(entry_width(ico_entry(32).unwrap()), 32);
        assert_eq!(entry_width(ico_entry(40).unwrap()), 48);
        assert_eq!(entry_width(ico_entry(512).unwrap()), 256);
    }

    #[test]
    fn badged_icons_build_at_common_tray_sizes() {
        for size in [16, 20, 24, 32] {
            let base = app_icon(size).expect("app icon");
            let b = badged(base, size, (0x13, 0xA1, 0x0E)).expect("badged icon");
            destroy(b);
            destroy(base);
        }
    }
}
