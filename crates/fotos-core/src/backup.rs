//! Copia de seguridad incremental a un pendrive, disco externo o tarjeta SD.
//!
//! Se COPIA una vez cada foto (aunque esté en varios sitios) a
//! `<destino>/AppFotos Copia/<año>/<mes>/<nombre>`. Los originales no se tocan.
//! En el destino se guarda una lista de lo ya copiado (`.appfotos-copia`), así
//! la siguiente vez solo se copia lo nuevo.

use std::collections::HashMap;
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

/// Lista de lo ya copiado: huella → dónde quedó (relativo a la carpeta de la copia).
fn read_manifest(root: &Path) -> HashMap<String, String> {
    fs::read_to_string(root.join(MANIFEST))
        .map(|s| {
            s.lines()
                .filter_map(|l| {
                    let (h, rel) = l.split_once('\t').unwrap_or((l, ""));
                    (!h.is_empty()).then(|| (h.to_string(), rel.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn collect(cat: &Catalog, dest: &Path) -> Result<(Vec<Item>, BackupPlan, PathBuf)> {
    let root = dest.join(DIR);
    let done = read_manifest(&root);
    // Solo cuenta como copiada si el archivo sigue en la copia: si alguien lo
    // borró del pendrive, se vuelve a copiar.
    let is_done = |hash: &str| {
        done.get(hash).is_some_and(|rel| !rel.is_empty() && root.join(rel).is_file())
    };
    let mut plan = BackupPlan { dest: root.to_string_lossy().into_owned(), ..Default::default() };
    let mut items = Vec::new();
    let mut photos: Vec<PhotoRow> = cat.timeline(None)?;
    photos.extend(cat.private_timeline()?);
    let mut seen = std::collections::HashSet::new();
    for p in photos {
        if !seen.insert(p.hash.clone()) {
            continue;
        }
        if is_done(&p.hash) {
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
                if rep.copied % 50 == 0 {
                    let _ = manifest.sync_data();
                }
            }
            Err(e) => {
                // Si se ha desconectado el destino, no tiene sentido seguir.
                let gone = !root.is_dir();
                rep.failed.push((it.src.to_string_lossy().into_owned(), e));
                if gone {
                    rep.failed.last_mut().unwrap().1 = "Se ha desconectado la unidad de destino.".into();
                    break;
                }
            }
        }
    }
    let _ = manifest.sync_all();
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
    fs::copy(&it.src, &tmp).map_err(|x| fail(friendly(&x, it.size)))?;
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

/// Mensaje de error comprensible para los fallos más típicos al copiar.
fn friendly(e: &std::io::Error, size: u64) -> String {
    const FAT32_MAX: u64 = 4 * 1024 * 1024 * 1024 - 1;
    if size > FAT32_MAX && !matches!(e.raw_os_error(), Some(28 | 39 | 112)) {
        return "Pesa más de 4 GB y la unidad (FAT32) no admite archivos tan grandes.".into();
    }
    match e.raw_os_error() {
        Some(28 | 39 | 112) => "No queda espacio en la unidad de destino.".into(),
        _ => e.to_string(),
    }
}

// ---------- copia automática ----------

/// Destino de copia automática: una carpeta de una unidad concreta (se
/// reconoce la unidad aunque cambie de letra).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AutoTarget {
    /// Clave estable de la unidad (ver `volume::VolumeInfo::key`).
    pub key: String,
    /// Carpeta elegida, relativa a la raíz de la unidad («» = la raíz).
    pub rel: String,
    /// Nombre de la unidad para mostrarlo.
    pub label: String,
    /// Fecha y hora de la última copia terminada (ISO), si la hay.
    pub last: Option<String>,
    /// Cuántas fotos se copiaron la última vez.
    pub last_copied: usize,
}

const AUTO_META: &str = "backup_auto";

/// Fecha y hora local actual, p. ej. `2026-12-06T11:40:00`.
pub fn now_iso() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn auto_targets(cat: &Catalog) -> Result<Vec<AutoTarget>> {
    let raw = cat.meta_get(AUTO_META)?.unwrap_or_default();
    Ok(raw
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 3 && !f[0].is_empty()).then(|| AutoTarget {
                key: f[0].into(),
                rel: f[1].into(),
                label: f[2].into(),
                last: f.get(3).filter(|x| !x.is_empty()).map(|x| x.to_string()),
                last_copied: f.get(4).and_then(|x| x.parse().ok()).unwrap_or(0),
            })
        })
        .collect())
}

fn save_targets(cat: &Catalog, list: &[AutoTarget]) -> Result<()> {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    let raw: Vec<String> = list
        .iter()
        .map(|t| {
            format!(
                "{}\t{}\t{}\t{}\t{}",
                clean(&t.key),
                clean(&t.rel),
                clean(&t.label),
                t.last.as_deref().unwrap_or(""),
                t.last_copied
            )
        })
        .collect();
    cat.meta_set(AUTO_META, (!raw.is_empty()).then(|| raw.join("\n")).as_deref())
}

/// Ruta relativa a la raíz de la unidad, con «/».
fn rel_in_volume(vol: &crate::volume::VolumeInfo, dest: &Path) -> Option<String> {
    let rel = dest.strip_prefix(&vol.mount_root).ok()?;
    Some(
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
    )
}

/// Activa o desactiva la copia automática a `dest` (en la unidad `vol`).
pub fn set_auto(cat: &Catalog, vol: &crate::volume::VolumeInfo, dest: &Path, on: bool) -> Result<()> {
    let rel = rel_in_volume(vol, dest)
        .ok_or_else(|| crate::Error::Other("La carpeta no está en esa unidad.".into()))?;
    let mut list = auto_targets(cat)?;
    let pos = list.iter().position(|t| t.key == vol.key && t.rel == rel);
    match (on, pos) {
        (true, None) => list.push(AutoTarget {
            key: vol.key.clone(),
            rel,
            label: vol.label.clone(),
            last: None,
            last_copied: 0,
        }),
        (true, Some(i)) => list[i].label = vol.label.clone(),
        (false, Some(i)) => {
            list.remove(i);
        }
        (false, None) => {}
    }
    save_targets(cat, &list)
}

/// Quita un destino automático por su unidad y carpeta.
pub fn remove_auto(cat: &Catalog, key: &str, rel: &str) -> Result<()> {
    let mut list = auto_targets(cat)?;
    list.retain(|t| !(t.key == key && t.rel == rel));
    save_targets(cat, &list)
}

/// Apunta que se terminó una copia a ese destino.
pub fn mark_auto_done(cat: &Catalog, key: &str, rel: &str, when: &str, copied: usize) -> Result<()> {
    let mut list = auto_targets(cat)?;
    for t in list.iter_mut().filter(|t| t.key == key && t.rel == rel) {
        t.last = Some(when.to_string());
        t.last_copied = copied;
    }
    save_targets(cat, &list)
}

/// ¿Es `dest` (dentro de `vol`) un destino automático? Devuelve (clave, carpeta).
pub fn auto_target_for(cat: &Catalog, vol: &crate::volume::VolumeInfo, dest: &Path) -> Result<Option<(String, String)>> {
    let Some(rel) = rel_in_volume(vol, dest) else { return Ok(None) };
    Ok(auto_targets(cat)?
        .into_iter()
        .find(|t| t.key == vol.key && t.rel == rel)
        .map(|t| (t.key, t.rel)))
}

/// Carpeta real de un destino automático si su unidad está conectada ahora
/// (aunque tenga otra letra) y la carpeta existe.
pub fn auto_dest(t: &AutoTarget, present: &[crate::volume::VolumeInfo]) -> Option<PathBuf> {
    let vol = present.iter().find(|v| v.key == t.key)?;
    let dest = if t.rel.is_empty() { vol.mount_root.clone() } else { crate::paths::from_rel(&vol.mount_root, &t.rel) };
    dest.is_dir().then_some(dest)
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
