//! Miniaturas: se generan desde los bytes ya leídos y se guardan en la carpeta
//! de datos del usuario, nunca junto a los originales.

use std::path::{Path, PathBuf};

use image::DynamicImage;

pub const THUMB_SIZE: u32 = 360;

pub fn thumb_path(thumbs_dir: &Path, hash: &str) -> PathBuf {
    thumbs_dir.join(&hash[..2]).join(format!("{hash}.jpg"))
}

/// Por debajo de este valor de nitidez la foto se sugiere como «borrosa».
pub const BLUR_THRESHOLD: f64 = 40.0;

pub struct ThumbInfo {
    pub width: u32,
    pub height: u32,
    /// Varianza del laplaciano sobre la imagen reducida: más alto = más nítida.
    pub sharpness: f64,
}

/// Genera la miniatura y mide la nitidez del original ya decodificado.
pub fn make_thumb(
    bytes: &[u8],
    orientation: u32,
    out: &Path,
) -> Result<ThumbInfo, String> {
    // JPEG (casi todas las fotos de móvil): se decodifica ya reducido, mucho
    // más rápido que abrirlo entero para luego achicarlo.
    let (img, width, height) = match decode_jpeg_reduced(bytes, SHARP_SIZE) {
        Some((img, w, h)) => {
            let img = apply_orientation(img, orientation);
            let (w, h) = if matches!(orientation, 5..=8) { (h, w) } else { (w, h) };
            (img, w, h)
        }
        None => {
            let d = crate::decode::decode(bytes)?;
            let img = if d.oriented { d.img } else { apply_orientation(d.img, orientation) };
            let (w, h) = (img.width(), img.height());
            (img, w, h)
        }
    };
    let sharpness = sharpness(&img);
    if !out.exists() {
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let t = img.thumbnail(THUMB_SIZE, THUMB_SIZE).to_rgb8();
        let tmp = unique_tmp(out);
        t.save_with_format(&tmp, image::ImageFormat::Jpeg)
            .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, out).map_err(|e| e.to_string())?;
    }
    Ok(ThumbInfo { width, height, sharpness })
}

/// Tamaño al que se mide la nitidez (y mínimo al que se decodifica un JPEG).
const SHARP_SIZE: u32 = 800;

/// Decodifica un JPEG directamente a 1/2, 1/4 u 1/8 de su tamaño (lo justo
/// para que el lado mayor no baje de `min_side`). Devuelve la imagen y el
/// tamaño original. `None` si no es un JPEG normal (se usa el camino general).
pub(crate) fn decode_jpeg_reduced(bytes: &[u8], min_side: u32) -> Option<(DynamicImage, u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut dec = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
    dec.read_info().ok()?;
    let info = dec.info()?;
    let (w, h) = (info.width as u32, info.height as u32);
    let long = w.max(h).max(1);
    let k = (min_side as f64 / long as f64).min(1.0);
    let req_w = ((w as f64 * k).ceil() as u16).max(1);
    let req_h = ((h as f64 * k).ceil() as u16).max(1);
    let (sw, sh) = dec.scale(req_w, req_h).ok()?;
    let px = dec.decode().ok()?;
    let img = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => DynamicImage::ImageRgb8(image::RgbImage::from_raw(sw as u32, sh as u32, px)?),
        jpeg_decoder::PixelFormat::L8 => DynamicImage::ImageLuma8(image::GrayImage::from_raw(sw as u32, sh as u32, px)?),
        _ => return None,
    };
    Some((img, w, h))
}

/// Nombre temporal propio: varios hilos pueden estar haciendo la misma
/// miniatura (dos copias de la misma foto) sin pisarse.
pub(crate) fn unique_tmp(out: &Path) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    out.with_extension(format!("{}-{n}.tmp", std::process::id()))
}

/// Copia JPEG grande (lado mayor `max`) para ver en el visor los formatos que
/// la interfaz no sabe mostrar (HEIC, TIFF, RAW). Va a la carpeta de datos.
pub fn make_preview(bytes: &[u8], orientation: u32, out: &Path, max: u32) -> Result<(), String> {
    let d = crate::decode::decode(bytes)?;
    let img = if d.oriented { d.img } else { apply_orientation(d.img, orientation) };
    let img = if img.width().max(img.height()) > max { img.resize(max, max, image::imageops::FilterType::Triangle) } else { img };
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = out.with_extension("tmp");
    let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), 90);
    enc.encode_image(&img.to_rgb8()).map_err(|e| e.to_string())?;
    drop(enc);
    std::fs::rename(&tmp, out).map_err(|e| e.to_string())
}

/// Nitidez: varianza del laplaciano en escala de grises, a un tamaño fijo para
/// que fotos de distinta resolución sean comparables.
pub fn sharpness(img: &DynamicImage) -> f64 {
    let g = if img.width().max(img.height()) > 800 {
        img.resize(800, 800, image::imageops::FilterType::Triangle).to_luma8()
    } else {
        img.to_luma8()
    };
    let (w, h) = g.dimensions();
    if w < 3 || h < 3 {
        return f64::MAX;
    }
    let px = |x: u32, y: u32| g.get_pixel(x, y)[0] as f64;
    let (mut sum, mut sum2, mut n) = (0.0, 0.0, 0.0);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let l = px(x - 1, y) + px(x + 1, y) + px(x, y - 1) + px(x, y + 1) - 4.0 * px(x, y);
            sum += l;
            sum2 += l * l;
            n += 1.0;
        }
    }
    let mean = sum / n;
    sum2 / n - mean * mean
}

pub fn apply_orientation(img: DynamicImage, o: u32) -> DynamicImage {
    match o {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}


/// Umbral a partir del cual una foto se considera «documento».
pub const DOC_THRESHOLD: f64 = 0.5;

/// Puntuación 0..1 de lo que se parece una foto a un papel, ticket o documento:
/// mucho blanco/gris sin color y muchos bordes finos (letras).
pub fn document_score(img: &image::DynamicImage) -> f64 {
    let small = img.thumbnail(200, 200).to_rgb8();
    let (w, h) = small.dimensions();
    if w < 20 || h < 20 {
        return 0.0;
    }
    let n = (w * h) as f64;
    let mut paper = 0u32;
    let mut colorful = 0u32;
    let mut lum = vec![0f32; (w * h) as usize];
    for (x, y, p) in small.enumerate_pixels() {
        let [r, g, b] = p.0;
        let mx = r.max(g).max(b) as i32;
        let mn = r.min(g).min(b) as i32;
        if mx - mn < 28 && mx > 150 {
            paper += 1;
        }
        if mx - mn > 70 {
            colorful += 1;
        }
        lum[(y * w + x) as usize] = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    }
    // Bordes horizontales fuertes y cortos: típicos del texto.
    let mut edges = 0u32;
    for y in 0..h {
        for x in 1..w {
            let d = (lum[(y * w + x) as usize] - lum[(y * w + x - 1) as usize]).abs();
            if d > 60.0 {
                edges += 1;
            }
        }
    }
    let paper_f = paper as f64 / n;
    let color_f = colorful as f64 / n;
    let edge_f = edges as f64 / n;
    let s = 0.55 * (paper_f / 0.55).min(1.0) + 0.45 * (edge_f / 0.06).min(1.0) - 1.2 * color_f;
    s.clamp(0.0, 1.0)
}

#[cfg(test)]
mod doc_tests {
    use super::*;

    #[test]
    fn papel_con_texto_vs_paisaje() {
        // «Documento»: fondo blanco con líneas negras finas (como texto).
        let doc = image::RgbImage::from_fn(400, 560, |x, y| {
            let line = (y / 6) % 3 == 0 && (x / 3) % 4 != 0 && x > 30 && x < 370;
            if line { image::Rgb([30, 30, 30]) } else { image::Rgb([235, 235, 230]) }
        });
        let land = image::RgbImage::from_fn(400, 300, |x, y| image::Rgb([(x / 2) as u8, 120 + (y / 4) as u8, 200 - (y / 3) as u8]));
        let d = document_score(&image::DynamicImage::ImageRgb8(doc));
        let l = document_score(&image::DynamicImage::ImageRgb8(land));
        assert!(d >= DOC_THRESHOLD, "documento {d}");
        assert!(l < DOC_THRESHOLD, "paisaje {l}");
    }
}

/// «Huella» visual de 64 bits (dHash): dos fotos casi iguales dan huellas con
/// pocos bits distintos.
pub fn dhash(img: &DynamicImage) -> i64 {
    let g = img.resize_exact(9, 8, image::imageops::FilterType::Triangle).to_luma8();
    let mut h: u64 = 0;
    for y in 0..8 {
        for x in 0..8 {
            h = (h << 1) | (g.get_pixel(x, y)[0] > g.get_pixel(x + 1, y)[0]) as u64;
        }
    }
    h as i64
}

/// Segunda «huella» visual de 64 bits (pHash, con la transformada del coseno).
/// Aguanta mejor que `dhash` la compresión, el cambio de tamaño y retoques de
/// brillo, así que sirve para reconocer la misma foto guardada de otra forma
/// (la copia de WhatsApp, la de Google Fotos…). Se usan las dos juntas para no
/// confundir fotos distintas.
pub fn phash(img: &DynamicImage) -> i64 {
    const N: usize = 32;
    let g = img.resize_exact(N as u32, N as u32, image::imageops::FilterType::Triangle).to_luma8();
    let px: Vec<f64> = g.pixels().map(|p| p[0] as f64).collect();
    // Tabla de cosenos: solo hacen falta las 8 primeras frecuencias.
    let mut cos = [[0f64; N]; 8];
    for (u, row) in cos.iter_mut().enumerate() {
        for (x, c) in row.iter_mut().enumerate() {
            *c = (std::f64::consts::PI * u as f64 * (2 * x + 1) as f64 / (2 * N) as f64).cos();
        }
    }
    // Primero por filas (8 frecuencias × 32 filas), luego por columnas.
    let mut rows = [[0f64; 8]; N];
    for y in 0..N {
        for u in 0..8 {
            rows[y][u] = (0..N).map(|x| px[y * N + x] * cos[u][x]).sum();
        }
    }
    let mut coef = [0f64; 64];
    for v in 0..8 {
        for u in 0..8 {
            coef[v * 8 + u] = (0..N).map(|y| rows[y][u] * cos[v][y]).sum();
        }
    }
    // Mediana sin el término constante (el brillo medio).
    let mut s: Vec<f64> = coef[1..].to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med = s[s.len() / 2];
    let mut h: u64 = 0;
    for c in coef.iter() {
        h = (h << 1) | (*c > med) as u64;
    }
    // Nunca 0: 0 significa «no se pudo calcular».
    (h | 1) as i64
}
