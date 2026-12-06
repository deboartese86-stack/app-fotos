//! Lectura de fecha de captura y coordenadas GPS (solo lectura).

use std::io::Cursor;
use std::path::Path;

use chrono::{DateTime, Local, NaiveDateTime};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DateSource {
    /// Fecha de captura EXIF: fiable.
    Exif,
    /// Deducida del nombre del archivo (p. ej. `IMG_20250812_143000.jpg`): aproximada.
    Filename,
    /// Fecha de modificación del archivo: aproximada.
    File,
    /// Fecha guardada por Google Fotos (archivo `.json` de Google Takeout).
    Google,
    /// Fecha de grabación guardada dentro del vídeo (MP4/MOV).
    Video,
}

impl DateSource {
    pub fn as_str(self) -> &'static str {
        match self {
            DateSource::Exif => "exif",
            DateSource::Filename => "filename",
            DateSource::File => "file",
            DateSource::Google => "google",
            DateSource::Video => "video",
        }
    }
    pub fn is_approx(self) -> bool {
        matches!(self, DateSource::File | DateSource::Filename)
    }
    /// Cuanto más alto, más fiable. Sirve para mejorar la fecha de una foto
    /// ya catalogada cuando aparece otra copia con mejor información.
    pub fn rank(s: &str) -> u8 {
        match s {
            "exif" => 4,
            "google" | "video" => 3,
            "filename" => 1,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PhotoMeta {
    /// Fecha local sin zona, formato `YYYY-MM-DDTHH:MM:SS`.
    pub taken_at: Option<String>,
    pub date_source: Option<DateSource>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub orientation: u32,
}

pub const IMAGE_EXT: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "heic", "heif", "hif", "heics", "avif", "jxl", "webp", "gif",
    "bmp", "tif", "tiff",
    // RAW de cámaras y del modo «Pro» de los móviles: se muestra la vista
    // previa JPEG que llevan dentro.
    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "rwl", "raf", "pef",
    "srw", "3fr", "mrw", "kdc", "dcr", "erf", "iiq", "mef", "mos", "x3f",
];
pub const VIDEO_EXT: &[&str] = &[
    "mp4", "mov", "3gp", "3g2", "m4v", "mkv", "webm", "avi", "wmv", "asf", "mpg", "mpeg", "mpe", "vob",
    "mts", "m2ts", "m2t", "mod", "tod", "dv", "flv", "f4v", "ogv", "divx", "insv",
];

/// Formatos que el visor web no sabe mostrar: se enseña una copia JPEG.
pub const NEEDS_PREVIEW_EXT: &[&str] = &[
    "heic", "heif", "hif", "heics", "jxl", "tif", "tiff", "dng", "cr2", "cr3", "crw", "nef", "nrw",
    "arw", "srf", "sr2", "orf", "rw2", "rwl", "raf", "pef", "srw", "3fr", "mrw", "kdc", "dcr", "erf",
    "iiq", "mef", "mos", "x3f",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Video => "video",
        }
    }
}

pub fn media_kind(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if IMAGE_EXT.contains(&ext.as_str()) {
        Some(MediaKind::Image)
    } else if VIDEO_EXT.contains(&ext.as_str()) {
        Some(MediaKind::Video)
    } else {
        None
    }
}

/// Extrae metadatos de los bytes ya leídos del archivo.
pub fn read_meta(bytes: &[u8], file_name: &str, mtime: std::time::SystemTime) -> PhotoMeta {
    let mut meta = PhotoMeta {
        orientation: 1,
        ..Default::default()
    };

    if let Ok(ex) = exif::Reader::new().read_from_container(&mut Cursor::new(bytes)) {
        for tag in [exif::Tag::DateTimeOriginal, exif::Tag::DateTimeDigitized, exif::Tag::DateTime] {
            if let Some(dt) = ex
                .get_field(tag, exif::In::PRIMARY)
                .and_then(|f| ascii(&f.value))
                .and_then(|s| parse_exif_datetime(&s))
            {
                meta.taken_at = Some(dt);
                meta.date_source = Some(DateSource::Exif);
                break;
            }
        }
        if let (Some(lat), Some(lon)) = (
            gps_coord(&ex, exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef, b'S'),
            gps_coord(&ex, exif::Tag::GPSLongitude, exif::Tag::GPSLongitudeRef, b'W'),
        ) {
            // 0,0 suele ser un GPS sin señal, no un lugar real.
            if !(lat == 0.0 && lon == 0.0) && lat.abs() <= 90.0 && lon.abs() <= 180.0 {
                meta.lat = Some(lat);
                meta.lon = Some(lon);
            }
        }
        if let Some(o) = ex
            .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
            .and_then(|f| f.value.get_uint(0))
        {
            meta.orientation = o;
        }
    }

    if meta.taken_at.is_none() {
        if let Some(dt) = date_from_filename(file_name) {
            meta.taken_at = Some(dt);
            meta.date_source = Some(DateSource::Filename);
        } else {
            let local: DateTime<Local> = mtime.into();
            meta.taken_at = Some(local.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string());
            meta.date_source = Some(DateSource::File);
        }
    }
    meta
}

fn ascii(v: &exif::Value) -> Option<String> {
    match v {
        exif::Value::Ascii(parts) => parts
            .first()
            .map(|b| String::from_utf8_lossy(b).trim().trim_end_matches('\0').to_string()),
        _ => None,
    }
}

/// `2025:08:12 14:30:00` → `2025-08-12T14:30:00`. Descarta fechas vacías o a cero.
pub fn parse_exif_datetime(s: &str) -> Option<String> {
    let s = s.trim();
    let dt = NaiveDateTime::parse_from_str(s, "%Y:%m:%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S"))
        .ok()?;
    use chrono::Datelike;
    if dt.year() < 1900 {
        return None;
    }
    Some(dt.format("%Y-%m-%dT%H:%M:%S").to_string())
}

fn gps_coord(ex: &exif::Exif, tag: exif::Tag, ref_tag: exif::Tag, negative: u8) -> Option<f64> {
    let f = ex.get_field(tag, exif::In::PRIMARY)?;
    let v = match &f.value {
        exif::Value::Rational(r) if r.len() >= 3 => {
            r[0].to_f64() + r[1].to_f64() / 60.0 + r[2].to_f64() / 3600.0
        }
        _ => return None,
    };
    if !v.is_finite() {
        return None;
    }
    let neg = ex
        .get_field(ref_tag, exif::In::PRIMARY)
        .and_then(|f| ascii(&f.value))
        .map(|s| s.as_bytes().first() == Some(&negative))
        .unwrap_or(false);
    Some(if neg { -v } else { v })
}

/// Nombres típicos de Android y WhatsApp: `IMG_20250812_143000.jpg`,
/// `PXL_20250812_143000123.jpg`, `VID_20250812_143000.mp4`,
/// `IMG-20250812-WA0001.jpg`, `Screenshot_20250812-143000.png`.
pub fn date_from_filename(name: &str) -> Option<String> {
    let digits: Vec<(usize, char)> = name.char_indices().collect();
    let bytes = name.as_bytes();
    for (i, _) in digits.iter() {
        let i = *i;
        if i + 8 > bytes.len() || !bytes[i..i + 8].iter().all(u8::is_ascii_digit) {
            continue;
        }
        if i > 0 && bytes[i - 1].is_ascii_digit() {
            continue;
        }
        let date = &name[i..i + 8];
        let y: i32 = date[0..4].parse().ok()?;
        if !(1990..=2100).contains(&y) {
            continue;
        }
        let mut time = String::from("000000");
        let rest = &bytes[i + 8..];
        if rest.len() >= 7 && (rest[0] == b'_' || rest[0] == b'-') && rest[1..7].iter().all(u8::is_ascii_digit) {
            time = String::from_utf8_lossy(&rest[1..7]).into_owned();
        }
        let s = format!("{date}{time}");
        if let Ok(dt) = NaiveDateTime::parse_from_str(&s, "%Y%m%d%H%M%S") {
            return Some(dt.format("%Y-%m-%dT%H:%M:%S").to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fechas_en_nombres_android() {
        assert_eq!(date_from_filename("IMG_20250812_143000.jpg").as_deref(), Some("2025-08-12T14:30:00"));
        assert_eq!(date_from_filename("PXL_20250812_143000123.jpg").as_deref(), Some("2025-08-12T14:30:00"));
        assert_eq!(date_from_filename("IMG-20250812-WA0001.jpg").as_deref(), Some("2025-08-12T00:00:00"));
        assert_eq!(date_from_filename("vacaciones.jpg"), None);
        assert_eq!(date_from_filename("123456789012.jpg"), None);
    }

    #[test]
    fn fecha_exif() {
        assert_eq!(parse_exif_datetime("2025:08:12 14:30:00").as_deref(), Some("2025-08-12T14:30:00"));
        assert_eq!(parse_exif_datetime("0000:00:00 00:00:00"), None);
    }
}
