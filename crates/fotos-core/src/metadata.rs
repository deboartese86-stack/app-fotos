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
        let get = |tag| {
            ex.get_field(tag, exif::In::PRIMARY)
                .and_then(|f| ascii(&f.value))
                .and_then(|s| parse_exif_datetime(&s))
        };
        let from_name = date_from_filename(file_name);
        let original = get(exif::Tag::DateTimeOriginal).or_else(|| get(exif::Tag::DateTimeDigitized));
        let chosen = match (original, get(exif::Tag::DateTime)) {
            // Cámara con el reloj sin poner (año 2000 o antes): mejor el nombre.
            (Some(d), _) if d.as_str() < "2001" && from_name.is_some() => None,
            (Some(d), _) => Some(d),
            // `DateTime` es cuándo se guardó por última vez (al editar o
            // copiar con algunos programas): si el nombre trae la fecha, manda el nombre.
            (None, Some(_)) if from_name.is_some() => None,
            (None, Some(d)) if d.as_str() >= "2001" => Some(d),
            _ => None,
        };
        if let Some(dt) = chosen {
            meta.taken_at = Some(dt);
            meta.date_source = Some(DateSource::Exif);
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
/// También acepta variantes de algunos móviles y programas: con zona horaria
/// al final (`+02:00`), con milésimas, sin segundos o con `T`.
pub fn parse_exif_datetime(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('\0');
    let core: String = s.chars().take(19).collect();
    let core = core.replace('T', " ");
    let dt = NaiveDateTime::parse_from_str(&core, "%Y:%m:%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(&core, "%Y-%m-%d %H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(&core, "%Y/%m/%d %H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(core.get(..16).unwrap_or(""), "%Y:%m:%d %H:%M"))
        .or_else(|_| NaiveDateTime::parse_from_str(core.get(..16).unwrap_or(""), "%Y-%m-%d %H:%M"))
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

/// Fecha escrita en el nombre del archivo. Reconoce los nombres de Android,
/// WhatsApp, Telegram, Signal, capturas de pantalla, cámaras y Windows:
/// `IMG_20250812_143000.jpg`, `PXL_20250812_143000123.jpg`,
/// `VID_20250812_143000.mp4`, `IMG-20250812-WA0001.jpg`,
/// `Screenshot_20250812-143000_WhatsApp.png`,
/// `Screenshot_2025-08-12-14-30-00-123.png`, `photo_2025-08-12_14-30-00.jpg`,
/// `signal-2025-08-12-143000.jpg`, `2025-08-12 14.30.00.jpg`,
/// `Captura de pantalla 2025-08-12 143000.png`, `FB_IMG_1755001800000.jpg`
/// (milisegundos desde 1970).
pub fn date_from_filename(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let num = |i: usize, n: usize| -> Option<u32> {
        if i + n <= b.len() && b[i..i + n].iter().all(u8::is_ascii_digit) {
            std::str::from_utf8(&b[i..i + n]).ok()?.parse().ok()
        } else {
            None
        }
    };
    let run_len = |i: usize| b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    let now_year = Local::now().format("%Y").to_string().parse::<i32>().unwrap_or(2100);

    let mut i = 0;
    while i < b.len() {
        if !digit(i) || (i > 0 && digit(i - 1)) {
            i += 1;
            continue;
        }
        let run = run_len(i);
        // Milisegundos desde 1970 (Facebook, Messenger…).
        if run == 13 {
            if let Some(ms) = std::str::from_utf8(&b[i..i + 13]).ok().and_then(|x| x.parse::<i64>().ok()) {
                if let Some(utc) = DateTime::from_timestamp_millis(ms) {
                    let local: DateTime<Local> = utc.into();
                    use chrono::Datelike;
                    if (2004..=now_year).contains(&local.year()) {
                        return Some(local.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string());
                    }
                }
            }
        }
        if let Some(r) = date_at(b, i, run, now_year, &num) {
            return Some(r);
        }
        i += run.max(1);
    }
    None
}

fn date_at(
    b: &[u8],
    i: usize,
    run: usize,
    now_year: i32,
    num: &dyn Fn(usize, usize) -> Option<u32>,
) -> Option<String> {
    let y = num(i, 4)? as i32;
    if !(1990..=now_year).contains(&y) {
        return None;
    }
    // Fecha: AAAAMMDD o AAAA-MM-DD (también con _ o .).
    let (mo, d, mut p, compact) = if run >= 8 {
        (num(i + 4, 2)?, num(i + 6, 2)?, i + 8, true)
    } else if run == 4 {
        let sep = *b.get(i + 4)?;
        if !matches!(sep, b'-' | b'_' | b'.') || b.get(i + 7) != Some(&sep) {
            return None;
        }
        (num(i + 5, 2)?, num(i + 8, 2)?, i + 10, false)
    } else {
        return None;
    };
    if compact && !(run == 8 || run == 12 || run == 14 || run >= 15) {
        return None;
    }
    if !compact && b.get(p).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let date = chrono::NaiveDate::from_ymd_opt(y, mo, d)?;
    // Hora (opcional): HHMMSS, HH-MM-SS, HH.MM.SS, HH:MM:SS, tras _ - espacio T «at»…
    let mut time = chrono::NaiveTime::from_hms_opt(0, 0, 0)?;
    if compact && run >= 12 {
        let (h, mi) = (num(i + 8, 2)?, num(i + 10, 2)?);
        let sec = if run >= 14 { num(i + 12, 2)? } else { 0 };
        time = chrono::NaiveTime::from_hms_opt(h, mi, sec)?;
    } else {
        // Saltar separadores y palabras cortas («at», «a las»).
        let mut skipped = 0;
        while p < b.len() && !b[p].is_ascii_digit() && skipped < 7 && (b[p].is_ascii_alphabetic() || b" _-T".contains(&b[p])) {
            p += 1;
            skipped += 1;
        }
        if skipped > 0 && p < b.len() {
            let r = b[p..].iter().take_while(|c| c.is_ascii_digit()).count();
            let parsed = if r == 6 || r == 9 {
                Some((num(p, 2)?, num(p + 2, 2)?, num(p + 4, 2)?))
            } else if r == 2 {
                let sep = *b.get(p + 2)?;
                if matches!(sep, b'-' | b'.' | b':' | b'_') && num(p + 3, 2).is_some() {
                    let sec = if b.get(p + 5) == Some(&sep) { num(p + 6, 2).unwrap_or(0) } else { 0 };
                    Some((num(p, 2)?, num(p + 3, 2)?, sec))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((h, mi, sec)) = parsed {
                if let Some(t) = chrono::NaiveTime::from_hms_opt(h, mi, sec) {
                    time = t;
                }
            }
        }
    }
    let dt = date.and_time(time);
    if dt > Local::now().naive_local() + chrono::Duration::days(2) {
        return None;
    }
    Some(dt.format("%Y-%m-%dT%H:%M:%S").to_string())
}

/// Algunos móviles guardan dentro del vídeo la hora local en lugar de la
/// hora universal (UTC), y el vídeo sale corrido unas horas. Si el nombre del
/// archivo trae la hora y solo difiere en horas exactas (una zona horaria),
/// manda el nombre.
pub fn fix_video_time(from_video: &str, file_name: &str) -> String {
    let parse = |s: &str| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok();
    if let (Some(v), Some(n)) = (parse(from_video), date_from_filename(file_name).as_deref().and_then(parse)) {
        if n.time() != chrono::NaiveTime::MIN {
            let diff = (v - n).num_seconds().abs();
            let off = diff % 900;
            if diff >= 600 && diff <= 14 * 3600 + 120 && (off <= 120 || off >= 780) {
                return n.format("%Y-%m-%dT%H:%M:%S").to_string();
            }
        }
    }
    from_video.to_string()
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
        let t = |n: &str| date_from_filename(n);
        assert_eq!(t("Screenshot_20231105-143022_WhatsApp.jpg").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("Screenshot_2023-11-05-14-30-22-123.png").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("photo_2023-11-05_14-30-22.jpg").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("signal-2023-11-05-143022.jpg").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("signal-2023-11-05-143022_002.jpeg").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("2023-11-05 14.30.22.jpg").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("Captura de pantalla 2023-11-05 143022.png").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("Screenshot 2023-11-05 at 14.30.22.png").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("DSC_20231105143022.JPG").as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(t("VID-20231105-WA0003.mp4").as_deref(), Some("2023-11-05T00:00:00"));
        assert_eq!(t("20231105_143022.jpg").as_deref(), Some("2023-11-05T14:30:22"));
        assert!(t("FB_IMG_1699190000000.jpg").unwrap().starts_with("2023-11-0"));
        assert_eq!(t("IMG_1234.JPG"), None);
        assert_eq!(t("DSC01234.JPG"), None);
        assert_eq!(t("factura 2023-13-45.jpg"), None);
        assert_eq!(t("IMG_20991231_000000.jpg"), None, "fecha futura");
    }

    #[test]
    fn hora_de_videos() {
        // Vídeo con la hora corrida 2 h (zona horaria): manda el nombre.
        assert_eq!(fix_video_time("2023-11-05T16:30:25", "VID_20231105_143022.mp4"), "2023-11-05T14:30:22");
        // Unos segundos de diferencia (fin de la grabación): se queda la del vídeo.
        assert_eq!(fix_video_time("2023-11-05T14:30:40", "VID_20231105_143022.mp4"), "2023-11-05T14:30:40");
        // Nombre sin hora (WhatsApp): se queda la del vídeo.
        assert_eq!(fix_video_time("2023-11-05T16:30:25", "VID-20231105-WA0001.mp4"), "2023-11-05T16:30:25");
        // Días de diferencia: no es una zona horaria.
        assert_eq!(fix_video_time("2023-11-08T14:30:22", "VID_20231105_143022.mp4"), "2023-11-08T14:30:22");
    }

    #[test]
    fn fecha_exif() {
        assert_eq!(parse_exif_datetime("2025:08:12 14:30:00").as_deref(), Some("2025-08-12T14:30:00"));
        assert_eq!(parse_exif_datetime("0000:00:00 00:00:00"), None);
        assert_eq!(parse_exif_datetime("2025:08:12 14:30:00+02:00").as_deref(), Some("2025-08-12T14:30:00"));
        assert_eq!(parse_exif_datetime("2025-08-12T14:30:00.123").as_deref(), Some("2025-08-12T14:30:00"));
        assert_eq!(parse_exif_datetime("2025:08:12 14:30").as_deref(), Some("2025-08-12T14:30:00"));
    }
}
