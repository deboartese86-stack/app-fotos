//! Mover fotos de una unidad a otra (p. ej. de la memoria interna del móvil a
//! la tarjeta SD, o al revés). **Solo cuando el usuario lo pide y confirma.**
//!
//! Cada foto se copia al destino conservando su carpeta relativa, se comprueba
//! que la copia es idéntica (hash), se le pone la misma fecha de modificación y
//! solo entonces se borra el original. Si algo falla, el original se queda.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use crate::catalog::Catalog;
use crate::Result;

#[derive(Debug, Default, Serialize, Clone)]
pub struct MovePlan {
    pub files: usize,
    pub bytes: u64,
    /// Ya están en la unidad de destino.
    pub already_there: usize,
    /// En unidades desconectadas: no se pueden mover ahora.
    pub offline: usize,
    pub dest_free: Option<u64>,
    pub fits: bool,
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct MoveReport {
    pub moved: usize,
    /// El destino ya tenía una copia idéntica: solo se quitó el original.
    pub merged: usize,
    pub failed: Vec<(String, String)>,
    pub cancelled: bool,
    /// Rutas que han cambiado (origen y destino), para avisar a la galería del móvil.
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MoveProgress {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

struct Item {
    file_id: i64,
    src: PathBuf,
    rel: String,
    size: u64,
}

fn collect(cat: &Catalog, file_ids: &[i64], dest_volume: i64) -> Result<(Vec<Item>, MovePlan, PathBuf)> {
    let dest_root = cat
        .volume_root(dest_volume)?
        .ok_or_else(|| crate::Error::Other("La unidad de destino no está conectada.".into()))?;
    let mut plan = MovePlan::default();
    let mut items = Vec::new();
    for &fid in file_ids {
        let Some((vid, rel, path, connected)) = cat.file_info(fid)? else { continue };
        if vid == dest_volume {
            plan.already_there += 1;
            continue;
        }
        if !connected {
            plan.offline += 1;
            continue;
        }
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        plan.files += 1;
        plan.bytes += size;
        items.push(Item { file_id: fid, src: PathBuf::from(path), rel, size });
    }
    plan.dest_free = crate::space::available(&dest_root);
    // Margen de 50 MB para no llenar la unidad del todo.
    plan.fits = plan.dest_free.map_or(true, |f| plan.bytes + 50 * 1024 * 1024 <= f);
    Ok((items, plan, dest_root))
}

/// Qué pasaría al mover estas copias a la unidad `dest_volume`.
pub fn plan(cat: &Catalog, file_ids: &[i64], dest_volume: i64) -> Result<MovePlan> {
    Ok(collect(cat, file_ids, dest_volume)?.1)
}

pub fn move_files(
    cat: &Catalog,
    file_ids: &[i64],
    dest_volume: i64,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&MoveProgress),
) -> Result<MoveReport> {
    let (items, plan, dest_root) = collect(cat, file_ids, dest_volume)?;
    if !plan.fits {
        return Err(crate::Error::Other("No hay espacio suficiente en el destino.".into()));
    }
    let mut rep = MoveReport::default();
    let total = items.len();
    for (i, it) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            rep.cancelled = true;
            break;
        }
        on_progress(&MoveProgress { done: i, total, current: it.rel.clone() });
        match move_one(it, &dest_root) {
            Ok((final_rel, merged)) => {
                rep.changed_paths.push(it.src.to_string_lossy().into_owned());
                rep.changed_paths.push(crate::paths::from_rel(&dest_root, &final_rel).to_string_lossy().into_owned());
                if merged {
                    cat.mark_file_deleted(it.file_id)?;
                    rep.merged += 1;
                } else {
                    cat.relocate_file(it.file_id, dest_volume, &final_rel)?;
                    rep.moved += 1;
                }
            }
            Err(e) => rep.failed.push((it.src.to_string_lossy().into_owned(), e)),
        }
    }
    on_progress(&MoveProgress { done: total, total, current: String::new() });
    Ok(rep)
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

/// Devuelve la ruta relativa final y si el destino ya tenía una copia idéntica.
fn move_one(it: &Item, dest_root: &Path) -> std::result::Result<(String, bool), String> {
    let e = |x: std::io::Error| x.to_string();
    let src_hash = hash_file(&it.src).map_err(e)?;
    let mut rel = it.rel.clone();
    let mut dest = crate::paths::from_rel(dest_root, &rel);
    // Si ya existe algo con ese nombre: si es la misma foto, basta con quitar el
    // original; si es otra, se busca un nombre libre («foto (1).jpg»).
    let mut n = 1;
    while dest.exists() {
        if hash_file(&dest).map(|h| h == src_hash).unwrap_or(false) {
            fs::remove_file(&it.src).map_err(e)?;
            return Ok((rel, true));
        }
        let p = Path::new(&it.rel);
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
        let parent = it.rel.rsplit_once('/').map(|x| format!("{}/", x.0)).unwrap_or_default();
        rel = format!("{parent}{stem} ({n}){ext}");
        dest = crate::paths::from_rel(dest_root, &rel);
        n += 1;
    }
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(e)?;
    }
    let tmp = dest.with_extension("appfotos-tmp");
    let cleanup = |msg: String| {
        let _ = fs::remove_file(&tmp);
        msg
    };
    fs::copy(&it.src, &tmp).map_err(|x| cleanup(x.to_string()))?;
    let copied = hash_file(&tmp).map_err(|x| cleanup(x.to_string()))?;
    if copied != src_hash || fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0) != it.size {
        return Err(cleanup("La copia no coincide con el original; no se ha movido.".into()));
    }
    // Misma fecha de modificación que el original.
    if let Ok(md) = fs::metadata(&it.src) {
        let mtime = filetime::FileTime::from_last_modification_time(&md);
        let _ = filetime::set_file_mtime(&tmp, mtime);
    }
    fs::rename(&tmp, &dest).map_err(|x| cleanup(x.to_string()))?;
    // Solo ahora, con la copia verificada, se quita el original.
    if let Err(x) = fs::remove_file(&it.src) {
        // No se pudo borrar el original: se deshace la copia para no duplicar.
        let _ = fs::remove_file(&dest);
        return Err(x.to_string());
    }
    Ok((rel, false))
}
