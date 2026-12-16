use image::{GrayImage, Luma, RgbaImage};

/// Decodes all distinct QR code payloads present in `rgba`.
pub fn decode_qr_codes(rgba: &RgbaImage) -> Vec<String> {
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let mut gray = GrayImage::new(width, height);
    for (dst, src) in gray.pixels_mut().zip(rgba.pixels()) {
        let [r, g, b, _] = src.0;
        let luma = ((299u32 * u32::from(r) + 587u32 * u32::from(g) + 114u32 * u32::from(b) + 500)
            / 1000) as u8;
        *dst = Luma([luma]);
    }
    let mut prepared = rqrr::PreparedImage::prepare(gray);
    let mut results = Vec::new();
    for grid in prepared.detect_grids() {
        if let Ok((_, content)) = grid.decode()
            && !content.is_empty()
            && !results.contains(&content)
        {
            results.push(content);
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_image_returns_no_qr_codes() {
        let img = RgbaImage::from_pixel(64, 64, image::Rgba([255, 255, 255, 255]));
        assert!(decode_qr_codes(&img).is_empty());
    }
}
