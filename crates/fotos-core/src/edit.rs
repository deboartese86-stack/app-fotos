//! Guardar una foto editada (recortada / mejorada) como COPIA nueva junto a la
//! original. La original nunca se modifica. Se conservan los datos EXIF de la
//! original (fecha, GPS…) con la orientación puesta a «normal», porque los
//! píxeles ya vienen girados desde el editor.

use std::fs;
use std::path::{Path, PathBuf};

/// Segmento APP1 «Exif» de un JPEG (completo, con marcador y longitud).
fn exif_segment(jpeg: &[u8]) -> Option<Vec<u8>> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 <= jpeg.len() {
        if jpeg[i] != 0xFF {
            return None;
        }
        let marker = jpeg[i + 1];
        if marker == 0xDA || marker == 0xD9 {
            return None; // empieza la imagen: ya no hay más cabeceras
        }
        let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        if len < 2 || i + 2 + len > jpeg.len() {
            return None;
        }
        if marker == 0xE1 && jpeg[i + 4..].starts_with(b"Exif\0\0") {
            return Some(jpeg[i..i + 2 + len].to_vec());
        }
        i += 2 + len;
    }
    None
}

/// Pone la orientación EXIF (etiqueta 0x0112 de IFD0) a 1.
fn reset_orientation(seg: &mut [u8]) {
    let t = 10; // FFE1 + len(2) + "Exif\0\0"(6) = inicio de la cabecera TIFF
    if seg.len() < t + 8 {
        return;
    }
    let le = &seg[t..t + 2] == b"II";
    let rd16 = |b: &[u8], o: usize| if le { u16::from_le_bytes([b[o], b[o + 1]]) } else { u16::from_be_bytes([b[o], b[o + 1]]) };
    let rd32 = |b: &[u8], o: usize| {
        let a = [b[o], b[o + 1], b[o + 2], b[o + 3]];
        if le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) }
    };
    let ifd = t + rd32(seg, t + 4) as usize;
    if ifd + 2 > seg.len() {
        return;
    }
    let n = rd16(seg, ifd) as usize;
    for k in 0..n {
        let e = ifd + 2 + k * 12;
        if e + 12 > seg.len() {
            return;
        }
        if rd16(seg, e) == 0x0112 {
            let one = if le { 1u16.to_le_bytes() } else { 1u16.to_be_bytes() };
            seg[e + 8] = one[0];
            seg[e + 9] = one[1];
            return;
        }
    }
}

/// Inserta los datos EXIF de `original` en `edited` (ambos JPEG).
pub fn with_original_exif(original: &[u8], edited: &[u8]) -> Vec<u8> {
    let Some(mut seg) = exif_segment(original) else { return edited.to_vec() };
    if edited.len() < 2 || exif_segment(edited).is_some() {
        return edited.to_vec();
    }
    reset_orientation(&mut seg);
    let mut out = Vec::with_capacity(edited.len() + seg.len());
    out.extend_from_slice(&edited[..2]);
    out.extend_from_slice(&seg);
    out.extend_from_slice(&edited[2..]);
    out
}

/// Guarda la copia editada junto a `original_path` como «nombre (editada).jpg».
pub fn save_copy(original_path: &Path, edited_jpeg: &[u8]) -> std::io::Result<PathBuf> {
    let dir = original_path.parent().ok_or_else(|| std::io::Error::other("sin carpeta"))?;
    let stem = original_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "foto".into());
    let mut dest = dir.join(format!("{stem} (editada).jpg"));
    let mut n = 2;
    while dest.exists() {
        dest = dir.join(format!("{stem} (editada {n}).jpg"));
        n += 1;
    }
    let orig = fs::read(original_path).unwrap_or_default();
    let bytes = with_original_exif(&orig, edited_jpeg);
    let tmp = dest.with_extension("appfotos-tmp");
    fs::write(&tmp, bytes)?;
    if let Ok(md) = fs::metadata(original_path) {
        let _ = filetime::set_file_mtime(&tmp, filetime::FileTime::from_last_modification_time(&md));
    }
    fs::rename(&tmp, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg_with_exif(orientation: u16) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([200, 10, 10]));
        let mut plain = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut plain).encode_image(&img).unwrap();
        // TIFF big-endian, IFD0 con orientación y fecha.
        let date = b"2025:08:12 10:00:00\0";
        let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        tiff.extend_from_slice(&2u16.to_be_bytes());
        tiff.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1]);
        tiff.extend_from_slice(&orientation.to_be_bytes());
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&[0x01, 0x32, 0, 2, 0, 0, 0, 20]);
        tiff.extend_from_slice(&(8u32 + 2 + 24 + 4).to_be_bytes());
        tiff.extend_from_slice(&[0, 0, 0, 0]);
        tiff.extend_from_slice(date);
        let mut seg = vec![0xFF, 0xE1];
        seg.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
        seg.extend_from_slice(b"Exif\0\0");
        seg.extend_from_slice(&tiff);
        let mut out = plain[..2].to_vec();
        out.extend_from_slice(&seg);
        out.extend_from_slice(&plain[2..]);
        out
    }

    #[test]
    fn copia_con_exif_y_original_intacta() {
        let t = tempfile::tempdir().unwrap();
        let orig = t.path().join("IMG_1.jpg");
        let data = jpeg_with_exif(6);
        fs::write(&orig, &data).unwrap();
        let img = image::RgbImage::from_pixel(2, 2, image::Rgb([0, 200, 0]));
        let mut edited = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut edited).encode_image(&img).unwrap();
        let p = save_copy(&orig, &edited).unwrap();
        assert_eq!(p.file_name().unwrap(), "IMG_1 (editada).jpg");
        assert_eq!(fs::read(&orig).unwrap(), data, "la original no cambia");
        let out = fs::read(&p).unwrap();
        let ex = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(&out)).unwrap();
        let o = ex.get_field(exif::Tag::Orientation, exif::In::PRIMARY).unwrap();
        assert_eq!(o.value.get_uint(0), Some(1));
        assert!(image::load_from_memory(&out).is_ok());
        let p2 = save_copy(&orig, &edited).unwrap();
        assert_eq!(p2.file_name().unwrap(), "IMG_1 (editada 2).jpg");
    }
}
