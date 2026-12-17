//! Pixel sampling for live compositor tests only.
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC,
    ReleaseDC, SRCCOPY, SelectObject,
};
use windows::core::{Error, Result};
use crate::layout::RectI;
pub fn grab(at: RectI) -> Result<Vec<u8>> {
    let (w, h) = (at.width(), at.height());
    if w <= 0 || h <= 0 {
        return Err(Error::empty());
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // From the top down.
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let mut bits = std::ptr::null_mut();
        let made = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let copied = made.and_then(|bmp| {
            let old = SelectObject(dc, bmp.into());
            let done = BitBlt(dc, 0, 0, w, h, Some(screen), at.left, at.top, SRCCOPY | CAPTUREBLT);
            let _ = GdiFlush();
            // SAFETY: the section holds w × h pixels of four bytes.
            let px = done.map(|_| std::slice::from_raw_parts(bits.cast::<u8>(), w as usize * h as usize * 4).to_vec());
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            px
        });
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        let mut px = copied?;
        // GDI leaves the fourth byte at anything.
        px.chunks_exact_mut(4).for_each(|p| p[3] = 0xFF);
        Ok(px)
    }
}
