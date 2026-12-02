//! Copia de seguridad incremental a un pendrive, disco externo o tarjeta SD.
//!
//! Se COPIA una vez cada foto (aunque esté en varios sitios) a
//! `<destino>/AppFotos Copia/<año>/<mes>/<nombre>`. Los originales no se tocan.
//! En el destino se guarda una lista de lo ya copiado (`.appfotos-copia`), así
//! la siguiente vez solo se copia lo nuevo.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use crate::catalog::{Catalog, PhotoRow};
use crate::Result;

pub const DIR: &str = "AppFotos Copia";
const MANIFEST: &str = ".appfotos-copia";
const MESES: [&str; 12] = [
    "01 enero", "02 febrero", "03 marzo", "04 abril", "05 mayo", "06 junio",
    "07 julio", "08 agosto", "09 septiembre", "10 octubre", "11 noviembre", "12 diciembre",
];

#[derive(Debug, Default, Serialize, Clone)]
pub struct BackupPlan {
    pub to_copy: usize,
    pub bytes: u64,
    pub already: usize,
    /// Fotos cuyo original está en una unidad desconectada.
    pub offline: usize,
    pub dest_free: Option<u64>,
    pub fits: bool,
    pub dest: String,
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct BackupReport {
    pub copied: usize,
    pub failed: Vec<(String, String)>,
    pub cancelled: bool,
    pub dest: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct BackupProgress {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

struct Item {
    hash: String,
    src: PathBuf,
    size: u64,
    sub: String,
    name: String,
}

fn read_manifest(root: &Path) -> HashSet<String> {
    fs::read_to_string(root.join(MANIFEST))
        .map(|s| s.lines().filter_map(|l| l.split('\t').next()).map(str::to_string).collect())
        .unwrap_or_default()
}

fn collect(cat: &Catalog, dest: &Path) -> Result<(Vec<Item>, BackupPlan, PathBuf)> {
    let root = dest.join(DIR);
    let done = read_manifest(&root);
    let mut plan = BackupPlan { dest: root.to_string_lossy().into_owned(), ..Default::default() };
    let mut items = Vec::new();
    let mut photos: Vec<PhotoRow> = cat.timeline(None)?;
    photos.extend(cat.private_timeline()?);
    for p in photos {
        if done.contains(&p.hash) {
            plan.already += 1;
            continue;
        }
        let Some(loc) = cat
            .locations(p.id)?
            .into_iter()
            .find(|l| l.connected && Path::new(&l.full_path).is_file())
        else {
            plan.offline += 1;
            continue;
        };
        // No copiar dentro de sí misma.
        if Path::new(&loc.full_path).starts_with(&root) {
            plan.already += 1;
            continue;
        }
        let size = fs::metadata(&loc.full_path).map(|m| m.len()).unwrap_or(0);
        let sub = match p.date.as_deref() {
            Some(d) if d.len() >= 7 => {
                let m: usize = d[5..7].parse().unwrap_or(1);
                format!("{}/{}", &d[..4], MESES[(m.max(1) - 1).min(11)])
            }
            _ => "Sin fecha".to_string(),
        };
        let name = loc.rel_path.rsplit('/').next().unwrap_or(&loc.rel_path).to_string();
        plan.to_copy += 1;
        plan.bytes += size;
        items.push(Item { hash: p.hash, src: PathBuf::from(loc.full_path), size, sub, name });
    }
    plan.dest_free = crate::space::available(dest);
    plan.fits = plan.dest_free.map_or(true, |f| plan.bytes + 50 * 1024 * 1024 <= f);
    Ok((items, plan, root))
}

pub fn plan(cat: &Catalog, dest: &Path) -> Result<BackupPlan> {
    Ok(collect(cat, dest)?.1)
}

fn hash_file(p: &Path) -> std::io::Result<blake3::Hash> {
    let mut f = fs::File::open(p)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize())
}

pub fn run(
    cat: &Catalog,
    dest: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&BackupProgress),
) -> Result<BackupReport> {
    let (items, plan, root) = collect(cat, dest)?;
    if !plan.fits {
        return Err(crate::Error::Other("No hay espacio suficiente en el destino.".into()));
    }
    fs::create_dir_all(&root)?;
    let mut manifest = fs::OpenOptions::new().create(true).append(true).open(root.join(MANIFEST))?;
    let mut rep = BackupReport { dest: plan.dest.clone(), ..Default::default() };
    let total = items.len();
    for (i, it) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            rep.cancelled = true;
            break;
        }
        on_progress(&BackupProgress { done: i, total, current: it.name.clone() });
        match copy_one(it, &root) {
            Ok(rel) => {
                writeln!(manifest, "{}\t{}", it.hash, rel)?;
                rep.copied += 1;
            }
            Err(e) => rep.failed.push((it.src.to_string_lossy().into_owned(), e)),
        }
    }
    on_progress(&BackupProgress { done: total, total, current: String::new() });
    Ok(rep)
}

fn copy_one(it: &Item, root: &Path) -> std::result::Result<String, String> {
    let e = |x: std::io::Error| x.to_string();
    let dir = root.join(&it.sub);
    fs::create_dir_all(&dir).map_err(e)?;
    let p = Path::new(&it.name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let mut name = it.name.clone();
    let mut n = 1;
    while dir.join(&name).exists() {
        // Ya está (p. ej. se borró la lista): no se copia dos veces.
        if hash_file(&dir.join(&name)).map(|h| h.to_hex().as_str() == it.hash).unwrap_or(false) {
            return Ok(format!("{}/{}", it.sub, name));
        }
        name = format!("{stem} ({n}){ext}");
        n += 1;
    }
    let dest = dir.join(&name);
    let tmp = dest.with_extension("appfotos-tmp");
    let fail = |m: String| {
        let _ = fs::remove_file(&tmp);
        m
    };
    fs::copy(&it.src, &tmp).map_err(|x| fail(x.to_string()))?;
    let h = hash_file(&tmp).map_err(|x| fail(x.to_string()))?;
    if h.to_hex().as_str() != it.hash || fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0) != it.size {
        return Err(fail("La copia no coincide con el original.".into()));
    }
    if let Ok(md) = fs::metadata(&it.src) {
        let _ = filetime::set_file_mtime(&tmp, filetime::FileTime::from_last_modification_time(&md));
    }
    fs::rename(&tmp, &dest).map_err(|x| fail(x.to_string()))?;
    Ok(format!("{}/{}", it.sub, name))
}

/// Exporta fotos elegidas (p. ej. un álbum) COPIÁNDOLAS a `dest/<nombre>`.
/// Devuelve (copiadas, fallidas, carpeta final).
pub fn export_photos(
    cat: &Catalog,
    photo_ids: &[i64],
    dest: &Path,
    folder_name: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&BackupProgress),
) -> Result<(usize, Vec<(String, String)>, String)> {
    let clean: String = folder_name
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect::<String>()
        .trim()
        .trim_end_matches('.')
        .to_string();
    let clean = if clean.is_empty() { "Álbum".to_string() } else { clean };
    let mut root = dest.join(&clean);
    let mut n = 2;
    while root.exists() {
        root = dest.join(format!("{clean} ({n})"));
        n += 1;
    }
    fs::create_dir_all(&root)?;
    let mut items = Vec::new();
    for &id in photo_ids {
        let Some(p) = cat.photo_row_any(id)? else { continue };
        if let Some(l) = cat.locations(id)?.into_iter().find(|l| l.connected && Path::new(&l.full_path).is_file()) {
            let size = fs::metadata(&l.full_path).map(|m| m.len()).unwrap_or(0);
            let name = l.rel_path.rsplit('/').next().unwrap_or(&l.rel_path).to_string();
            items.push(Item { hash: p.hash, src: PathBuf::from(l.full_path), size, sub: String::new(), name });
        }
    }
    let total = items.len();
    let mut copied = 0;
    let mut failed = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        on_progress(&BackupProgress { done: i, total, current: it.name.clone() });
        match copy_one(it, &root) {
            Ok(_) => copied += 1,
            Err(e) => failed.push((it.src.to_string_lossy().into_owned(), e)),
        }
    }
    on_progress(&BackupProgress { done: total, total, current: String::new() });
    Ok((copied, failed, root.to_string_lossy().into_owned()))
}
