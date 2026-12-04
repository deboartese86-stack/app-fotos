use std::path::{Path, PathBuf};

/// Carpeta de datos de la app: `%LOCALAPPDATA%\AppFotos` en Windows.
pub fn data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("AppFotos")
}

pub fn catalog_path(base: &Path) -> PathBuf {
    base.join("catalogo.db")
}

pub fn thumbs_dir(base: &Path) -> PathBuf {
    base.join("miniaturas")
}

/// Miniaturas de las caras (para la vista «Personas»).
pub fn faces_dir(base: &Path) -> PathBuf {
    base.join("caras")
}

/// Ruta relativa a la raíz de la unidad, siempre con `/` para que sea estable
/// aunque cambie la letra de la unidad.
pub fn to_rel(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

pub fn from_rel(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    p
}
