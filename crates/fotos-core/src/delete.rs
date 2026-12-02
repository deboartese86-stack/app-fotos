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
        match trash::delete(p) {
            Ok(()) => {
                catalog.mark_file_deleted(fid)?;
                rep.deleted += 1;
            }
            Err(e) => rep.failed.push((path, e.to_string())),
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
