//! Eliminar fotos **solo cuando el usuario lo pide expresamente** desde la app.
//!
//! Esta es la única parte de la app que toca los originales, y lo hace
//! enviándolos a la Papelera de Windows, de donde se pueden recuperar.
//! El escaneo, la organización, girar o corregir fechas nunca llegan aquí.

use std::path::Path;

use serde::Serialize;

use crate::catalog::Catalog;
use crate::Result;

#[derive(Debug, Default, Serialize)]
pub struct DeleteReport {
    pub deleted: usize,
    pub failed: Vec<(String, String)>,
}

/// Envía a la Papelera las copias indicadas (por id de archivo del catálogo).
pub fn trash_files(catalog: &Catalog, file_ids: &[i64]) -> Result<DeleteReport> {
    let mut rep = DeleteReport::default();
    for &fid in file_ids {
        let Some((path, connected)) = catalog.file_path(fid)? else { continue };
        if !connected {
            rep.failed.push((path, "Unidad desconectada".into()));
            continue;
        }
        let p = Path::new(&path);
        if !p.exists() {
            // Ya no estaba: se quita del catálogo.
            catalog.mark_file_deleted(fid)?;
            continue;
        }
        let res = if USE_APP_TRASH {
            app_trash::put(catalog, fid)
        } else {
            send_to_trash(p).and_then(|_| catalog.mark_file_deleted(fid).map_err(|e| e.to_string()))
        };
        match res {
            Ok(()) => rep.deleted += 1,
            Err(e) => rep.failed.push((path, e)),
        }
    }
    Ok(rep)
}

/// Envía a la Papelera todas las copias de estas fotos.
pub fn trash_photos(catalog: &Catalog, photo_ids: &[i64]) -> Result<DeleteReport> {
    let mut ids = Vec::new();
    for &pid in photo_ids {
        ids.extend(catalog.locations(pid)?.into_iter().map(|l| l.file_id));
    }
    trash_files(catalog, &ids)
}

/// En el móvil se usa la papelera propia de la app (30 días); en Windows, la
/// Papelera de reciclaje del sistema.
pub const USE_APP_TRASH: bool = cfg!(target_os = "android");
/// Días que una foto pasa en la papelera de la app antes de borrarse.
pub const TRASH_DAYS: i64 = 30;

/// Papelera propia: la foto se mueve a `<unidad>/.AppFotosPapelera/<ruta>`, en
/// la misma unidad (instantáneo, no ocupa más espacio). Se puede restaurar
/// durante 30 días; después se borra definitivamente.
pub mod app_trash {
    use super::*;
    use std::path::PathBuf;

    pub const DIR: &str = ".AppFotosPapelera";

    fn root_of(catalog: &Catalog, volume_id: i64) -> std::result::Result<PathBuf, String> {
        catalog
            .volume_root(volume_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Unidad desconectada".to_string())
    }

    pub fn put(catalog: &Catalog, file_id: i64) -> std::result::Result<(), String> {
        let (vid, rel, full, _) = catalog
            .file_info(file_id)
            .map_err(|e| e.to_string())?
            .ok_or("No está en el catálogo")?;
        let root = root_of(catalog, vid)?;
        let base = root.join(DIR);
        std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
        // Para que la galería de Android no muestre la papelera.
        let _ = std::fs::write(base.join(".nomedia"), b"");
        let mut trash_rel = format!("{DIR}/{rel}");
        let mut n = 1;
        while crate::paths::from_rel(&root, &trash_rel).exists() {
            trash_rel = format!("{DIR}/{n}/{rel}");
            n += 1;
        }
        let dest = crate::paths::from_rel(&root, &trash_rel);
        std::fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::rename(&full, &dest).map_err(|e| e.to_string())?;
        catalog.mark_trashed(file_id, &trash_rel).map_err(|e| e.to_string())
    }

    /// Devuelve la foto a su sitio original.
    pub fn restore(catalog: &Catalog, file_id: i64) -> std::result::Result<String, String> {
        let entry = catalog
            .trash_entries()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|x| x.0 == file_id)
            .ok_or("No está en la papelera")?;
        let (_, _vid, rel, trash_rel, root, _, _) = entry;
        let root = PathBuf::from(root.ok_or("Unidad desconectada")?);
        let src = crate::paths::from_rel(&root, &trash_rel);
        let mut final_rel = rel.clone();
        let mut n = 1;
        while crate::paths::from_rel(&root, &final_rel).exists() {
            let p = Path::new(&rel);
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
            let parent = rel.rsplit_once('/').map(|x| format!("{}/", x.0)).unwrap_or_default();
            final_rel = format!("{parent}{stem} ({n}){ext}");
            n += 1;
        }
        let dest = crate::paths::from_rel(&root, &final_rel);
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&src, &dest).map_err(|e| e.to_string())?;
        catalog.untrash(file_id, &final_rel).map_err(|e| e.to_string())?;
        Ok(dest.to_string_lossy().into_owned())
    }

    /// Borra definitivamente. `older_than_days = Some(30)` para la limpieza
    /// automática; `None` para «Vaciar papelera» o elementos concretos.
    pub fn purge(catalog: &Catalog, only: Option<&[i64]>, older_than_days: Option<i64>) -> std::result::Result<usize, String> {
        let mut n = 0;
        for (fid, _vid, _rel, trash_rel, root, _, days) in catalog.trash_entries().map_err(|e| e.to_string())? {
            if only.is_some_and(|o| !o.contains(&fid)) || older_than_days.is_some_and(|d| days < d) {
                continue;
            }
            let Some(root) = root else { continue };
            let p = crate::paths::from_rel(Path::new(&root), &trash_rel);
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
            catalog.forget_trashed(fid).map_err(|e| e.to_string())?;
            n += 1;
        }
        Ok(n)
    }
}

#[cfg(not(target_os = "android"))]
fn send_to_trash(p: &Path) -> std::result::Result<(), String> {
    trash::delete(p).map_err(|e| e.to_string())
}

/// Android no ofrece una Papelera accesible por ruta: el borrado es definitivo
/// (la app lo avisa antes de confirmar).
#[cfg(target_os = "android")]
fn send_to_trash(_p: &Path) -> std::result::Result<(), String> {
    Err("En el móvil se usa la papelera de la app".into())
}
