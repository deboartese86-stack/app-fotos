//! Abrir cualquier foto que la app conoce, desde los bytes ya leídos:
//! JPEG/PNG/WebP/GIF/BMP/TIFF con la librería `image`, HEIC/HEIF (los de
//! muchos móviles Android y del iPhone) con un decodificador en Rust puro, y
//! RAW/DNG usando la vista previa JPEG que llevan dentro.
//!
//! Se mira el contenido, no la extensión: una foto HEIC con nombre `.jpg`
//! también se abre.

use image::{DynamicImage, ImageReader, RgbImage};

pub struct Decoded {
    pub img: DynamicImage,
    /// `true` si el giro ya viene aplicado (HEIC: el propio contenedor lo
    /// indica y la etiqueta EXIF de orientación debe ignorarse).
    pub oriented: bool,
}

pub fn decode(bytes: &[u8]) -> Result<Decoded, String> {
    if is_heif(bytes) {
        return decode_heif(bytes).map(|img| Decoded { img, oriented: true });
    }
    if is_jxl(bytes) {
        // JPEG XL aplica su propia orientación al decodificar.
        return decode_jxl(bytes).map(|img| Decoded { img, oriented: true });
    }
    let first = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())
        .and_then(|r| r.decode().map_err(|e| e.to_string()));
    match first {
        Ok(img) => Ok(Decoded { img, oriented: false }),
        Err(e) => {
            // RAW (DNG, CR2, NEF, ARW…) o TIFF raro: probar la vista previa JPEG.
            if let Some(img) = embedded_jpeg(bytes) {
                return Ok(Decoded { img, oriented: false });
            }
            Err(e)
        }
    }
}

/// Contenedor ISO-BMFF con marca HEIF/HEIC (no AVIF).
pub fn is_heif(b: &[u8]) -> bool {
    if b.len() < 16 || &b[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
    let end = size.clamp(16, b.len().min(256));
    let brands: Vec<&[u8]> = std::iter::once(&b[8..12])
        .chain(b[16..end].chunks_exact(4))
        .collect();
    let heic = brands.iter().any(|x| {
        matches!(*x, b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"hevm" | b"hevs")
    });
    let avif = brands.iter().any(|x| matches!(*x, b"avif" | b"avis"));
    heic || (!avif && brands.iter().any(|x| matches!(*x, b"mif1" | b"msf1")))
}

/// JPEG XL: código suelto (`FF 0A`) o en contenedor (`JXL `).
pub fn is_jxl(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0x0A]) || b.starts_with(&[0, 0, 0, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A])
}

fn decode_jxl(bytes: &[u8]) -> Result<DynamicImage, String> {
    let dec = jxl_oxide::integration::JxlDecoder::new(std::io::Cursor::new(bytes)).map_err(|e| format!("JPEG XL: {e}"))?;
    let img = DynamicImage::from_decoder(dec).map_err(|e| format!("JPEG XL: {e}"))?;
    Ok(match img {
        DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_) | DynamicImage::ImageLuma8(_) => img,
        other => DynamicImage::ImageRgb8(other.to_rgb8()),
    })
}

fn decode_heif(bytes: &[u8]) -> Result<DynamicImage, String> {
    let img = heic_decoder::decode(bytes).map_err(|e| format!("HEIC: {e}"))?;
    let rgb = img.to_rgb8().map_err(|e| format!("HEIC: {e}"))?;
    let (w, h) = (rgb.width as u32, rgb.height as u32);
    RgbImage::from_raw(w, h, rgb.data)
        .map(DynamicImage::ImageRgb8)
        .ok_or_else(|| "HEIC: tamaño incorrecto".to_string())
}

/// Busca las imágenes JPEG normales (no las «sin pérdida» que usan algunos RAW
/// para los datos del sensor) guardadas dentro del archivo y abre la mayor.
pub fn embedded_jpeg(b: &[u8]) -> Option<DynamicImage> {
    let mut best: Option<(u64, usize)> = None;
    let mut i = 0;
    let mut tried = 0;
    while i + 4 < b.len() && tried < 64 {
        let Some(pos) = find(&b[i..], &[0xFF, 0xD8, 0xFF]) else { break };
        let start = i + pos;
        tried += 1;
        if let Some((w, h)) = jpeg_size(&b[start..]) {
            let area = w as u64 * h as u64;
            if area >= 160 * 120 && best.is_none_or(|(a, _)| area > a) {
                best = Some((area, start));
            }
        }
        i = start + 3;
    }
    let (_, start) = best?;
    image::load_from_memory_with_format(&b[start..], image::ImageFormat::Jpeg).ok()
}

/// Tamaño de un JPEG «normal» (SOF0/1/2) leyendo solo sus cabeceras.
fn jpeg_size(b: &[u8]) -> Option<(u16, u16)> {
    let mut p = 2;
    for _ in 0..64 {
        if p + 9 > b.len() || b[p] != 0xFF {
            return None;
        }
        let m = b[p + 1];
        if m == 0xFF {
            p += 1;
            continue;
        }
        let len = u16::from_be_bytes([b[p + 2], b[p + 3]]) as usize;
        match m {
            0xC0..=0xC2 => {
                let h = u16::from_be_bytes([b[p + 5], b[p + 6]]);
                let w = u16::from_be_bytes([b[p + 7], b[p + 8]]);
                return (w > 0 && h > 0).then_some((w, h));
            }
            // Otros SOF (sin pérdida, aritméticos…): no son la vista previa.
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            0xD9 | 0xDA => return None,
            _ => p += 2 + len,
        }
    }
    None
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 255) as u8, (y % 255) as u8, 90]));
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Jpeg)
            .unwrap();
        out
    }

    #[test]
    fn raw_con_vista_previa() {
        // Un «RAW» inventado: cabecera rara, miniatura pequeña y vista previa grande.
        let mut raw = b"II*\0FAKE-RAW-HEADER....".to_vec();
        raw.extend(jpeg(160, 120));
        raw.extend([0u8; 100]);
        raw.extend(jpeg(640, 480));
        raw.extend([7u8; 1000]);
        let d = decode(&raw).unwrap();
        assert_eq!((d.img.width(), d.img.height()), (640, 480));
    }

    #[test]
    fn marcas_heif() {
        let mut b = vec![0, 0, 0, 24];
        b.extend(b"ftypheic\0\0\0\0mif1heic");
        assert!(is_heif(&b));
        let mut a = vec![0, 0, 0, 24];
        a.extend(b"ftypavif\0\0\0\0mif1avif");
        assert!(!is_heif(&a));
        let mut m = vec![0, 0, 0, 24];
        m.extend(b"ftypisom\0\0\0\0isommp41");
        assert!(!is_heif(&m));
    }
}
