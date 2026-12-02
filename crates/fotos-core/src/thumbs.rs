//! Miniaturas: se generan desde los bytes ya leídos y se guardan en la carpeta
//! de datos del usuario, nunca junto a los originales.

use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageReader};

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
    let img = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?;
    let img = apply_orientation(img, orientation);
    let (width, height) = (img.width(), img.height());
    let sharpness = sharpness(&img);
    if !out.exists() {
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let t = img.thumbnail(THUMB_SIZE, THUMB_SIZE).to_rgb8();
        let tmp = out.with_extension("tmp");
        t.save_with_format(&tmp, image::ImageFormat::Jpeg)
            .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, out).map_err(|e| e.to_string())?;
    }
    Ok(ThumbInfo { width, height, sharpness })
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

fn apply_orientation(img: DynamicImage, o: u32) -> DynamicImage {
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
