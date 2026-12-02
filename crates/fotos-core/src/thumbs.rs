//! Miniaturas: se generan desde los bytes ya leídos y se guardan en la carpeta
//! de datos del usuario, nunca junto a los originales.

use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageReader};

pub const THUMB_SIZE: u32 = 360;

pub fn thumb_path(thumbs_dir: &Path, hash: &str) -> PathBuf {
    thumbs_dir.join(&hash[..2]).join(format!("{hash}.jpg"))
}

/// Devuelve `(ancho, alto)` del original si se pudo decodificar.
pub fn make_thumb(
    bytes: &[u8],
    orientation: u32,
    out: &Path,
) -> Result<(u32, u32), String> {
    let img = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?;
    let img = apply_orientation(img, orientation);
    let dims = (img.width(), img.height());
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
    Ok(dims)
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
