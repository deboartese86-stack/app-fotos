//! Fotos descargadas de Google Fotos con Google Takeout.
//!
//! Takeout guarda junto a cada foto un archivo `.json` con la fecha de captura
//! y el lugar que conoce Google (a veces la foto ya no los lleva dentro, por
//! ejemplo las que llegaron por WhatsApp o si cambiaste la fecha en Google
//! Fotos). Aquí se leen esos `.json` (solo lectura) para fechar y situar bien
//! las fotos. Los nombres de los `.json` siguen reglas raras:
//!
//! - `IMG_1234.jpg.json` (antiguo) o `IMG_1234.jpg.supplemental-metadata.json`
//!   (desde 2024), a veces recortado: `IMG_1234.jpg.supplemental-me.json`.
//! - Nombres largos recortados: `una-foto-con-nombre-muy-largo-de-verdad.json`.
//! - Repetidos: `IMG_1234(1).jpg` usa `IMG_1234.jpg(1).json` o
//!   `IMG_1234.jpg.supplemental-metadata(1).json`.
//! - Editadas: `IMG_1234-editado.jpg` usa el `.json` de `IMG_1234.jpg`.
//! - Vídeo de una foto en movimiento: `IMG_1234.MP4` usa el de `IMG_1234.HEIC`.

use std::path::Path;

use chrono::{DateTime, Local};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TakeoutMeta {
    /// Hora local, `YYYY-MM-DDTHH:MM:SS`.
    pub taken_at: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

#[derive(Debug, Clone)]
struct Entry {
    /// Nombre del `.json` sin `.json`, sin `(n)` y sin `.supplemental-metadata`, en minúsculas.
    key: String,
    /// El nombre del `.json` estaba recortado (se compara por el principio).
    cut: bool,
    n: Option<u32>,
    /// Nombre original según el propio `.json` (`title`), en minúsculas.
    title: String,
    meta: TakeoutMeta,
}

/// Los `.json` de una carpeta.
#[derive(Debug, Default)]
pub struct DirIndex {
    entries: Vec<Entry>,
}

const SUFFIX: &str = "supplemental-metadata";
const EDITED: &[&str] = &[
    "-editado", "-edited", "-editada", "-bearbeitet", "-modifié", "-modificato", "-bewerkt", "-editat",
    "-editada",
];

impl DirIndex {
    /// Lee los `.json` de Takeout de una carpeta (no entra en subcarpetas).
    pub fn load(dir: &Path) -> DirIndex {
        let mut entries = Vec::new();
        let Ok(rd) = std::fs::read_dir(dir) else { return DirIndex::default() };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".json") {
                continue;
            }
            // Un .json de foto ocupa pocos KB; los grandes no son de Takeout.
            if e.metadata().map(|m| m.len() > 256 * 1024).unwrap_or(true) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
            if let Some(entry) = parse_entry(&name, &text) {
                entries.push(entry);
            }
        }
        DirIndex { entries }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Datos de Takeout para un archivo de esta carpeta, si los hay.
    pub fn lookup(&self, file_name: &str) -> Option<&TakeoutMeta> {
        if self.entries.is_empty() {
            return None;
        }
        let lower = file_name.to_lowercase();
        let (base, n) = split_counter_before_ext(&lower);
        let mut cands = vec![base.clone()];
        if let Some(orig) = strip_edited(&base) {
            cands.push(orig);
        }
        for c in &cands {
            // 1. Nombre exacto (con el mismo número de repetición).
            if let Some(e) = self.entries.iter().find(|e| e.n == n && !e.cut && e.key == *c) {
                return Some(&e.meta);
            }
            // 2. Nombre del .json recortado.
            let cut: Vec<&Entry> =
                self.entries.iter().filter(|e| e.n == n && e.cut && c.starts_with(&e.key)).collect();
            if let Some(e) = cut.iter().max_by_key(|e| e.key.len()) {
                return Some(&e.meta);
            }
        }
        for c in &cands {
            // 3. Por el «title» guardado dentro del .json (si solo hay uno).
            let by_title: Vec<&Entry> = self.entries.iter().filter(|e| e.title == *c).collect();
            match by_title.as_slice() {
                [one] => return Some(&one.meta),
                many if !many.is_empty() => {
                    if let Some(e) = many.iter().find(|e| e.n == n) {
                        return Some(&e.meta);
                    }
                }
                _ => {}
            }
        }
        // 4. Vídeo de una foto en movimiento: mismo nombre con otra extensión.
        let stem = stem_of(&base);
        if stem.len() >= 4 {
            if let Some(e) = self.entries.iter().find(|e| e.n == n && stem_of(&e.key) == stem && e.key != base) {
                return Some(&e.meta);
            }
        }
        None
    }
}

fn stem_of(s: &str) -> &str {
    match s.rfind('.') {
        Some(i) if i > 0 => &s[..i],
        _ => s,
    }
}

/// `img_1234(1).jpg` → (`img_1234.jpg`, Some(1)).
fn split_counter_before_ext(name: &str) -> (String, Option<u32>) {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let (s, n) = split_counter(stem);
    (format!("{s}{ext}"), n)
}

/// `algo(2)` → (`algo`, Some(2)).
fn split_counter(s: &str) -> (&str, Option<u32>) {
    if let Some(stripped) = s.strip_suffix(')') {
        if let Some(open) = stripped.rfind('(') {
            let num = &stripped[open + 1..];
            if !num.is_empty() && num.len() <= 4 && num.bytes().all(|b| b.is_ascii_digit()) {
                return (&s[..open], num.parse().ok());
            }
        }
    }
    (s, None)
}

fn strip_edited(name: &str) -> Option<String> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let (stem, _) = split_counter(stem);
    EDITED.iter().find_map(|suf| stem.strip_suffix(suf).map(|s| format!("{s}{ext}")))
}

fn parse_entry(file_name: &str, text: &str) -> Option<Entry> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let meta = meta_from_json(&v)?;
    let lower = file_name.to_lowercase();
    let no_json = &lower[..lower.len() - 5];
    let (mut key, n) = split_counter(no_json);
    // `.supplemental-metadata` o un trozo (`.supplemental-me`, `.suppl`, `.s`…).
    let mut cut = false;
    if let Some(dot) = key.rfind('.') {
        let tail = &key[dot + 1..];
        if !tail.is_empty() && SUFFIX.starts_with(tail) && dot > 0 {
            key = &key[..dot];
        }
    }
    let title = v.get("title").and_then(|t| t.as_str()).unwrap_or("").to_lowercase();
    // Nombre recortado por longitud (Takeout limita el nombre a ~51 letras).
    if !title.is_empty() && title != key && title.starts_with(key) && key.len() >= 20 {
        cut = true;
    } else if key.len() + 5 >= 46 && !key.contains('.') {
        cut = true;
    }
    Some(Entry { key: key.to_string(), cut, n, title, meta })
}

/// Saca fecha y lugar de un `.json` de Takeout. `None` si no es de una foto.
pub fn meta_from_json(v: &serde_json::Value) -> Option<TakeoutMeta> {
    let ts = v
        .get("photoTakenTime")
        .and_then(|t| t.get("timestamp"))
        .and_then(|t| t.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| t.as_i64()))?;
    let mut m = TakeoutMeta::default();
    if ts > 0 {
        if let Some(utc) = DateTime::from_timestamp(ts, 0) {
            let local: DateTime<Local> = utc.into();
            m.taken_at = Some(local.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string());
        }
    }
    for key in ["geoData", "geoDataExif"] {
        let Some(g) = v.get(key) else { continue };
        let lat = g.get("latitude").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let lon = g.get("longitude").and_then(|x| x.as_f64()).unwrap_or(0.0);
        if (lat != 0.0 || lon != 0.0) && lat.abs() <= 90.0 && lon.abs() <= 180.0 {
            m.lat = Some(lat);
            m.lon = Some(lon);
            break;
        }
    }
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(title: &str, ts: i64, lat: f64) -> String {
        let lon = if lat == 0.0 { 0.0 } else { 12.2 };
        format!(
            r#"{{"title":"{title}","photoTakenTime":{{"timestamp":"{ts}","formatted":"x"}},
               "geoData":{{"latitude":{lat},"longitude":{lon},"altitude":0.0}},
               "geoDataExif":{{"latitude":0.0,"longitude":0.0}}}}"#
        )
    }

    fn dir(files: &[(&str, String)]) -> (tempfile::TempDir, DirIndex) {
        let d = tempfile::tempdir().unwrap();
        for (n, c) in files {
            std::fs::write(d.path().join(n), c).unwrap();
        }
        let idx = DirIndex::load(d.path());
        (d, idx)
    }

    #[test]
    fn nombres_de_takeout() {
        let long = "Captura de pantalla 2023-05-01 a las 12.30.45 de la tarde.png";
        let (_d, idx) = dir(&[
            ("IMG_1234.jpg.json", json("IMG_1234.jpg", 1_600_000_000, 46.1)),
            ("IMG_1234.jpg(1).json", json("IMG_1234.jpg", 1_600_000_100, 46.2)),
            ("PXL_20240101.jpg.supplemental-metadata.json", json("PXL_20240101.jpg", 1_700_000_000, 0.0)),
            ("foto.heic.supplemental-metadata(2).json", json("foto.heic", 1_700_000_200, 40.0)),
            ("Captura de pantalla 2023-05-01 a las 12.30.4.json", json(long, 1_682_000_000, 0.0)),
            ("MVIMG_1.HEIC.json", json("MVIMG_1.HEIC", 1_650_000_000, 41.0)),
            ("metadata.json", r#"{"title":"Vacaciones"}"#.to_string()),
        ]);
        let t = |n: &str| idx.lookup(n).cloned();
        assert_eq!(t("IMG_1234.jpg").unwrap().lat, Some(46.1));
        assert_eq!(t("IMG_1234(1).jpg").unwrap().lat, Some(46.2));
        assert_eq!(t("IMG_1234-editado.jpg").unwrap().lat, Some(46.1));
        assert_eq!(t("IMG_1234-edited(1).jpg").unwrap().lat, Some(46.2));
        let p = t("PXL_20240101.jpg").unwrap();
        assert!(p.taken_at.is_some());
        assert_eq!(p.lat, None, "0,0 no es un lugar");
        assert_eq!(t("foto(2).heic").unwrap().lat, Some(40.0));
        assert!(t(long).is_some(), "nombre recortado");
        assert_eq!(t("MVIMG_1.MP4").unwrap().lat, Some(41.0), "vídeo de foto en movimiento");
        assert!(t("otra.jpg").is_none());
    }

    #[test]
    fn suplemento_recortado() {
        let name = "PXL_20230815_101010123.NIGHT.jpg";
        let (_d, idx) = dir(&[("PXL_20230815_101010123.NIGHT.jpg.supplemental-m.json", json(name, 1_692_000_000, 45.0))]);
        assert_eq!(idx.lookup(name).unwrap().lat, Some(45.0));
    }
}

// ---------- descomprimir los .zip de Takeout ----------

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ExtractProgress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub current: String,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ExtractReport {
    /// Archivos descomprimidos ahora.
    pub files: usize,
    /// Ya estaban descomprimidos de una vez anterior (mismo tamaño).
    pub skipped: usize,
    /// Zips que no se pudieron abrir (dañados o a medio descargar).
    pub bad_zips: Vec<String>,
    /// Carpetas creadas (una por exportación / cuenta de Google).
    pub folders: Vec<String>,
    pub cancelled: bool,
}

/// `takeout-20261206T101500Z-001.zip` → `takeout-20261206T101500Z`: todas las
/// partes de una misma exportación (una cuenta) van a la misma carpeta, y cada
/// cuenta a la suya, para que fotos distintas con el mismo nombre no choquen.
pub fn export_folder_name(zip_name: &str) -> String {
    let stem = zip_name.strip_suffix(".zip").or_else(|| zip_name.strip_suffix(".ZIP")).unwrap_or(zip_name);
    match stem.rsplit_once('-') {
        Some((a, b)) if !a.is_empty() && !b.is_empty() && b.len() <= 4 && b.bytes().all(|c| c.is_ascii_digit()) => a.to_string(),
        _ => stem.to_string(),
    }
}

/// Descomprime los `.zip` de Takeout dentro de `dest` (una subcarpeta por
/// exportación). Los `.zip` no se modifican. Lo ya descomprimido no se repite.
pub fn extract(
    zips: &[std::path::PathBuf],
    dest: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    mut on_progress: impl FnMut(&ExtractProgress),
) -> crate::Result<ExtractReport> {
    use std::sync::atomic::Ordering;
    let mut report = ExtractReport::default();
    let mut archives = Vec::new();
    let mut progress = ExtractProgress::default();
    for z in zips {
        let opened = std::fs::File::open(z)
            .map_err(|e| e.to_string())
            .and_then(|f| zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(|e| e.to_string()));
        match opened {
            Ok(mut a) => {
                for i in 0..a.len() {
                    if let Ok(f) = a.by_index_raw(i) {
                        progress.total_bytes += f.size();
                    }
                }
                archives.push((z.clone(), a));
            }
            Err(_) => report.bad_zips.push(z.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
        }
    }
    on_progress(&progress);
    let mut last = std::time::Instant::now();
    for (zpath, mut a) in archives {
        let folder = export_folder_name(&zpath.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let root = dest.join(&folder);
        if !report.folders.contains(&root.to_string_lossy().into_owned()) {
            report.folders.push(root.to_string_lossy().into_owned());
        }
        for i in 0..a.len() {
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                return Ok(report);
            }
            let mut f = match a.by_index(i) {
                Ok(f) => f,
                Err(_) => continue,
            };
            // Rutas peligrosas («../», absolutas) se ignoran.
            let Some(rel) = f.enclosed_name() else { continue };
            let out = root.join(&rel);
            if f.is_dir() {
                std::fs::create_dir_all(&out)?;
                continue;
            }
            let size = f.size();
            progress.current = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if let Ok(md) = std::fs::metadata(&out) {
                if md.len() == size {
                    report.skipped += 1;
                    progress.done_bytes += size;
                    continue;
                }
            }
            if let Some(dir) = out.parent() {
                std::fs::create_dir_all(dir)?;
            }
            // Nunca se pisa nada: si ya hay otro archivo con ese nombre, se usa otro.
            let mut target = out.clone();
            let mut k = 2;
            while target.exists() {
                let stem = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let ext = out.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
                target = out.with_file_name(format!("{stem} ({k}){ext}"));
                k += 1;
            }
            let part = target.with_file_name(format!(
                "{}.appfotos-part",
                target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            ));
            let result = (|| -> std::io::Result<()> {
                let mut w = std::io::BufWriter::new(std::fs::File::create(&part)?);
                let mut buf = vec![0u8; 1 << 20];
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelado"));
                    }
                    let n = std::io::Read::read(&mut f, &mut buf)?;
                    if n == 0 {
                        break;
                    }
                    std::io::Write::write_all(&mut w, &buf[..n])?;
                    progress.done_bytes += n as u64;
                    if last.elapsed() >= std::time::Duration::from_millis(150) {
                        on_progress(&progress);
                        last = std::time::Instant::now();
                    }
                }
                std::io::Write::flush(&mut w)?;
                Ok(())
            })();
            match result {
                Ok(()) => {
                    std::fs::rename(&part, &target)?;
                    // Fecha del archivo como en el zip (sirve de fecha aproximada).
                    if let Some(t) = f.last_modified().and_then(zip_time) {
                        let _ = filetime::set_file_mtime(&target, filetime::FileTime::from_unix_time(t, 0));
                    }
                    report.files += 1;
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&part);
                    if e.kind() == std::io::ErrorKind::Interrupted {
                        report.cancelled = true;
                        return Ok(report);
                    }
                    return Err(e.into());
                }
            }
        }
    }
    progress.current.clear();
    on_progress(&progress);
    Ok(report)
}

fn zip_time(t: zip::DateTime) -> Option<i64> {
    let d = chrono::NaiveDate::from_ymd_opt(t.year() as i32, t.month() as u32, t.day() as u32)?;
    let dt = d.and_hms_opt(t.hour() as u32, t.minute() as u32, t.second() as u32)?;
    use chrono::TimeZone;
    Local.from_local_datetime(&dt).earliest().map(|x| x.timestamp())
}

#[cfg(test)]
mod extract_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn nombre_de_carpeta_por_exportacion() {
        assert_eq!(export_folder_name("takeout-20261206T101500Z-001.zip"), "takeout-20261206T101500Z");
        assert_eq!(export_folder_name("takeout-20261206T101500Z-012.zip"), "takeout-20261206T101500Z");
        assert_eq!(export_folder_name("fotos.zip"), "fotos");
    }

    #[test]
    fn descomprimir_dos_cuentas_sin_chocar() {
        let d = tempfile::tempdir().unwrap();
        let mk = |name: &str, content: &[u8]| {
            let p = d.path().join(name);
            let mut z = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("Takeout/Google Fotos/Photos from 2019/IMG_1.jpg", o).unwrap();
            z.write_all(content).unwrap();
            z.start_file("../fuera.txt", o).unwrap();
            z.write_all(b"no").unwrap();
            z.finish().unwrap();
            p
        };
        let a = mk("takeout-20261201T000000Z-001.zip", b"cuenta A");
        let b = mk("takeout-20261202T000000Z-001.zip", b"cuenta B");
        let broken = d.path().join("takeout-x-001.zip");
        std::fs::write(&broken, b"no es un zip").unwrap();
        let dest = d.path().join("Google Fotos");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let r = extract(&[a.clone(), b.clone(), broken], &dest, &cancel, |_| {}).unwrap();
        assert_eq!(r.files, 2);
        assert_eq!(r.bad_zips.len(), 1);
        let rel = "Takeout/Google Fotos/Photos from 2019/IMG_1.jpg";
        assert_eq!(std::fs::read(dest.join("takeout-20261201T000000Z").join(rel)).unwrap(), b"cuenta A");
        assert_eq!(std::fs::read(dest.join("takeout-20261202T000000Z").join(rel)).unwrap(), b"cuenta B");
        assert!(!d.path().join("fuera.txt").exists() && !dest.join("fuera.txt").exists());
        // Otra vez: no se repite nada.
        let r2 = extract(&[a, b], &dest, &cancel, |_| {}).unwrap();
        assert_eq!((r2.files, r2.skipped), (0, 2));
    }
}
