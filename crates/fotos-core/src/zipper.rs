//! Comprimir fotos elegidas en un archivo ZIP (para guardarlo o subirlo a la
//! nube). Se leen las fotos; no se modifican ni se borran.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use zip::write::SimpleFileOptions;

use crate::catalog::Catalog;
use crate::Result;

#[derive(Debug, Default, Serialize, Clone)]
pub struct ZipReport {
    pub files: usize,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub skipped: usize,
    pub cancelled: bool,
    pub path: String,
}

/// Crea `dest` con las fotos (una vez cada una), conservando su carpeta de origen
/// dentro del ZIP (p. ej. `DCIM/Camera/IMG_1.jpg`).
pub fn zip_photos(
    cat: &Catalog,
    photo_ids: &[i64],
    dest: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(usize, usize, &str),
) -> Result<ZipReport> {
    let mut items = Vec::new();
    let mut rep = ZipReport { path: dest.to_string_lossy().into_owned(), ..Default::default() };
    for &id in photo_ids {
        match cat.locations(id)?.into_iter().find(|l| l.connected && Path::new(&l.full_path).is_file()) {
            Some(l) => items.push((l.full_path, l.rel_path)),
            None => rep.skipped += 1,
        }
    }
    if let Some(d) = dest.parent() {
        fs::create_dir_all(d)?;
    }
    let tmp = dest.with_extension("zip.appfotos-tmp");
    let file = fs::File::create(&tmp)?;
    let mut zw = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let opts = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(6))
        .large_file(true);
    let mut used = std::collections::HashSet::new();
    let total = items.len();
    let mut buf = vec![0u8; 1 << 20];
    for (i, (full, rel)) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            rep.cancelled = true;
            break;
        }
        on_progress(i, total, rel);
        // Nombre dentro del ZIP: sin «..» ni rutas absolutas.
        let clean: Vec<&str> = rel.split('/').filter(|c| !c.is_empty() && *c != "." && *c != "..").collect();
        let mut name = clean.join("/");
        let mut n = 1;
        while !used.insert(name.clone()) {
            name = format!("{} ({n})", clean.join("/"));
            n += 1;
        }
        let mut f = match fs::File::open(full) {
            Ok(f) => f,
            Err(_) => {
                rep.skipped += 1;
                continue;
            }
        };
        let mut o = opts;
        if let Ok(t) = f.metadata().and_then(|m| m.modified()) {
            use chrono::{Datelike, Timelike};
            let d: chrono::DateTime<chrono::Local> = t.into();
            if let Ok(zt) = zip::DateTime::from_date_and_time(
                d.year().clamp(1980, 2107) as u16, d.month() as u8, d.day() as u8,
                d.hour() as u8, d.minute() as u8, d.second().min(58) as u8,
            ) {
                o = o.last_modified_time(zt);
            }
        }
        zw.start_file(name, o).map_err(|e| crate::Error::Other(e.to_string()))?;
        loop {
            let k = f.read(&mut buf)?;
            if k == 0 {
                break;
            }
            zw.write_all(&buf[..k])?;
            rep.bytes_in += k as u64;
        }
        rep.files += 1;
    }
    zw.finish().map_err(|e| crate::Error::Other(e.to_string()))?;
    if rep.cancelled {
        let _ = fs::remove_file(&tmp);
        return Ok(rep);
    }
    let mut dest_final = dest.to_path_buf();
    let mut n = 2;
    while dest_final.exists() {
        let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        dest_final = dest.with_file_name(format!("{stem} ({n}).zip"));
        n += 1;
    }
    fs::rename(&tmp, &dest_final)?;
    rep.bytes_out = fs::metadata(&dest_final)?.len();
    rep.path = dest_final.to_string_lossy().into_owned();
    on_progress(total, total, "");
    Ok(rep)
}
