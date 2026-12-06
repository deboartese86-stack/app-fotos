//! Escaneo de una carpeta o unidad, **solo lectura**.
//!
//! Los archivos de origen solo se abren con `File::open` (lectura). No se
//! escriben, mueven, renombran ni borran, y no se cambian sus metadatos.
//! Lo único que se escribe es el catálogo y las miniaturas, en la carpeta de
//! datos del usuario.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use serde::Serialize;
use walkdir::WalkDir;

use crate::catalog::Catalog;
use crate::metadata::{self, MediaKind};
use crate::paths;
use crate::thumbs;
use crate::volume::VolumeResolver;
use crate::Result;

/// Las fotos se leen enteras en memoria; por encima de este tamaño (vídeos
/// grandes) solo se calcula el hash en bloques.
const MAX_IN_MEMORY: u64 = 64 * 1024 * 1024;
/// Las fotos (panorámicas, TIFF, RAW) se leen enteras hasta este tamaño.
const MAX_IMAGE_IN_MEMORY: u64 = 400 * 1024 * 1024;

/// Versión de la lectura de metadatos y miniaturas. Al subirla, los archivos
/// que quedaron sin vista previa o con fecha aproximada se vuelven a leer una
/// vez (p. ej. HEIC y vídeos, que antes no se leían bien).
pub const META_VER: i64 = 3;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub thumbs_dir: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanProgress {
    pub total: usize,
    pub done: usize,
    pub current: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ScanReport {
    /// Fotos nuevas en el catálogo.
    pub added: usize,
    /// Archivos que cambiaron desde el último escaneo.
    pub updated: usize,
    /// Archivos sin cambios (no se vuelven a leer).
    pub unchanged: usize,
    /// Archivos cuyo contenido ya estaba en el catálogo desde otra ubicación.
    pub duplicates: usize,
    /// Archivos que no se pudieron leer.
    pub unreadable: usize,
    /// Archivos que ya no están en la carpeta.
    pub missing: usize,
    pub cancelled: bool,
    pub volume_label: String,
}

pub fn scan(
    catalog: &Catalog,
    volumes: &dyn VolumeResolver,
    folder: &Path,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    on_progress: impl FnMut(&ScanProgress),
) -> Result<ScanReport> {
    scan_with(catalog, volumes, folder, opts, cancel, false, on_progress)
}

/// Búsqueda rápida de fotos nuevas (la automática). Los archivos que ya están
/// en el catálogo no se vuelven a consultar uno a uno (en el móvil eso es lo
/// lento): solo se leen los nuevos y se marcan los que ya no están. Los
/// cambios dentro de un archivo ya conocido los encuentra «Buscar cambios».
pub fn scan_quick(
    catalog: &Catalog,
    volumes: &dyn VolumeResolver,
    folder: &Path,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    on_progress: impl FnMut(&ScanProgress),
) -> Result<ScanReport> {
    scan_with(catalog, volumes, folder, opts, cancel, true, on_progress)
}

fn scan_with(
    catalog: &Catalog,
    volumes: &dyn VolumeResolver,
    folder: &Path,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    quick: bool,
    mut on_progress: impl FnMut(&ScanProgress),
) -> Result<ScanReport> {
    let vol = volumes.resolve(folder)?;
    let volume_id = catalog.upsert_volume(&vol)?;
    let rel_folder = paths::to_rel(&vol.mount_root, folder).unwrap_or_default();
    catalog.add_source(volume_id, &rel_folder)?;

    let mut report = ScanReport {
        volume_label: vol.label.clone(),
        ..Default::default()
    };

    // 1. Listar candidatos (para poder mostrar el progreso).
    let mut candidates: Vec<(PathBuf, MediaKind)> = Vec::new();
    for entry in WalkDir::new(folder).follow_links(false) {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            return Ok(report);
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_file() || is_hidden_or_system(entry.path().strip_prefix(folder).unwrap_or(entry.path())) {
            continue;
        }
        if let Some(kind) = metadata::media_kind(entry.path()) {
            candidates.push((entry.into_path(), kind));
        }
    }

    let gen = catalog.next_scan_gen()?;
    let mut progress = ScanProgress {
        total: candidates.len(),
        ..Default::default()
    };
    on_progress(&progress);

    // 2. Procesar en lotes para que el catálogo se guarde a menudo.
    // Lo que ya está en el catálogo, de una vez (mucho más rápido que
    // preguntar archivo por archivo cuando casi nada ha cambiado).
    let known = catalog.files_of_volume(volume_id)?;
    let mut takeout: Option<(PathBuf, crate::takeout::DirIndex)> = None;
    catalog.begin()?;
    let mut batch_start = std::time::Instant::now();
    let mut pending = 0usize;
    for (i, (path, kind)) in candidates.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let rel = paths::to_rel(&vol.mount_root, path).unwrap_or_default();
        progress.done = i;
        progress.current = rel.clone();
        on_progress(&progress);

        let k = known.get(&rel);
        if quick && k.is_some_and(|f| f.status == "ok") {
            // Ya conocido: sin abrirlo ni pedir sus datos.
            catalog.touch_file(k.unwrap().id, gen)?;
            report.unchanged += 1;
        } else {
            process_file(catalog, volume_id, path, &rel, k, *kind, opts, gen, &mut report, &mut takeout)?;
            pending += 1;
        }

        // Guardar a menudo (cada 25 archivos leídos o cada segundo) para no tener
        // el catálogo reservado mucho rato mientras se crean miniaturas de vídeo:
        // así el resto de la app (borrar, favoritas, caras…) puede escribir.
        if pending >= 25 || batch_start.elapsed() >= std::time::Duration::from_secs(1) {
            catalog.commit()?;
            catalog.begin()?;
            batch_start = std::time::Instant::now();
            pending = 0;
        }
    }
    catalog.commit()?;

    // 3. Solo si el escaneo terminó: lo que no se ha visto ya no está.
    if !report.cancelled {
        report.missing = catalog.mark_missing(volume_id, &rel_folder, gen)?;
        // Lugares y álbumes virtuales (solo en el catálogo). Si nada cambió no
        // hace falta recalcularlos (así la búsqueda automática es ligera).
        if report.added + report.updated + report.duplicates + report.missing > 0 {
            crate::places::update_albums(catalog)?;
        }
        progress.done = progress.total;
        progress.current.clear();
        on_progress(&progress);
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn process_file(
    catalog: &Catalog,
    volume_id: i64,
    path: &Path,
    rel: &str,
    known: Option<&crate::catalog::FileRow>,
    kind: MediaKind,
    opts: &ScanOptions,
    gen: i64,
    report: &mut ScanReport,
    takeout: &mut Option<(PathBuf, crate::takeout::DirIndex)>,
) -> Result<()> {
    let md = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => {
            report.unreadable += 1;
            catalog.upsert_file(volume_id, rel, 0, 0, None, "unreadable", Some(&e.to_string()), gen)?;
            return Ok(());
        }
    };
    let size = md.len() as i64;
    let mtime = md.modified().unwrap_or(UNIX_EPOCH);
    let mtime_ns = mtime
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);

    // Sin cambios: no se vuelve a leer.
    let existing = known.cloned();
    if let Some(f) = &existing {
        // …salvo que una versión anterior de la app no supiera leerlo bien.
        let retry = f.meta_ver < META_VER && f.improvable;
        if f.size == size && f.mtime_ns == mtime_ns && f.status == "ok" && !retry {
            catalog.touch_file(f.id, gen)?;
            report.unchanged += 1;
            return Ok(());
        }
    }

    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // Archivo ya conocido que se vuelve a leer: su fecha nueva sustituye a la anterior.
    let refresh = existing.is_some();
    let limit = if kind == MediaKind::Image { MAX_IMAGE_IN_MEMORY } else { MAX_IN_MEMORY };
    match read_and_hash(path, md.len(), limit) {
        Ok((hash, bytes)) => {
            let mut meta = match &bytes {
                Some(b) => metadata::read_meta(b, &name, mtime),
                None => metadata::read_meta(&[], &name, mtime),
            };
            if kind == MediaKind::Video {
                if let Some(v) = crate::video::read(path) {
                    if let Some(t) = v.taken_at {
                        meta.taken_at = Some(metadata::fix_video_time(&t, &name));
                        meta.date_source = Some(metadata::DateSource::Video);
                    }
                    if meta.lat.is_none() && v.lat.is_some() {
                        meta.lat = v.lat;
                        meta.lon = v.lon;
                    }
                }
            }
            // Fotos de Google Takeout: fecha y lugar del `.json` que las acompaña.
            if let Some(dir) = path.parent() {
                if takeout.as_ref().map(|(d, _)| d.as_path()) != Some(dir) {
                    *takeout = Some((dir.to_path_buf(), crate::takeout::DirIndex::load(dir)));
                }
                if let Some(g) = takeout.as_ref().and_then(|(_, idx)| idx.lookup(&name)) {
                    if meta.date_source != Some(metadata::DateSource::Exif) {
                        if let Some(t) = &g.taken_at {
                            meta.taken_at = Some(t.clone());
                            meta.date_source = Some(metadata::DateSource::Google);
                        }
                    }
                    if meta.lat.is_none() && g.lat.is_some() {
                        meta.lat = g.lat;
                        meta.lon = g.lon;
                    }
                }
            }
            let thumb_file = thumbs::thumb_path(&opts.thumbs_dir, &hash);
            let mut dims = None;
            let mut thumb = None;
            let mut sharp = None;
            if kind == MediaKind::Image {
                if let Some(b) = &bytes {
                    if let Ok(t) = thumbs::make_thumb(b, meta.orientation, &thumb_file) {
                        dims = Some((t.width, t.height));
                        // Imágenes pequeñas (stickers, iconos): no se juzga la nitidez.
                        if t.width.min(t.height) >= 300 {
                            sharp = Some(t.sharpness);
                        }
                        thumb = Some(thumb_file.to_string_lossy().into_owned());
                    }
                }
            }
            let (photo_id, dup) =
                catalog.upsert_photo_ex(&hash, kind, &meta, dims, thumb.as_deref(), sharp, refresh)?;
            if dup && existing.as_ref().and_then(|f| f.photo_id) != Some(photo_id) {
                report.duplicates += 1;
            } else if existing.is_some() {
                report.updated += 1;
            } else {
                report.added += 1;
            }
            catalog.upsert_file(volume_id, rel, size, mtime_ns, Some(photo_id), "ok", None, gen)?;
        }
        Err(e) => {
            report.unreadable += 1;
            catalog.upsert_file(volume_id, rel, size, mtime_ns, None, "unreadable", Some(&e.to_string()), gen)?;
        }
    }
    Ok(())
}

/// Lee el archivo en modo solo lectura. Devuelve el hash BLAKE3 y, si es
/// razonablemente pequeño, los bytes para extraer metadatos y miniatura.
fn read_and_hash(path: &Path, len: u64, limit: u64) -> std::io::Result<(String, Option<Vec<u8>>)> {
    let mut f = File::open(path)?;
    if len <= limit {
        let mut buf = Vec::with_capacity(len as usize);
        f.read_to_end(&mut buf)?;
        if buf.is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "archivo vacío"));
        }
        let hash = blake3::hash(&buf).to_hex().to_string();
        Ok((hash, Some(buf)))
    } else {
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok((hasher.finalize().to_hex().to_string(), None))
    }
}

fn is_hidden_or_system(path: &Path) -> bool {
    // Datos internos de otras apps en Android (las fotos de WhatsApp viven en
    // Android/media, que sí se mira).
    let mut it = path.components().map(|c| c.as_os_str().to_string_lossy().into_owned());
    if let (Some(a), Some(b)) = (it.next(), it.next()) {
        if a == "Android" && (b == "data" || b == "obb") {
            return true;
        }
    }
    path.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s.starts_with('.')
            || s.eq_ignore_ascii_case("$RECYCLE.BIN")
            || s.eq_ignore_ascii_case("System Volume Information")
            || s.eq_ignore_ascii_case(".thumbnails")
            // Las copias de seguridad que hace la propia app no son fotos nuevas
            // (si se quieren ver, se puede añadir esa carpeta directamente).
            || s.eq_ignore_ascii_case(crate::backup::DIR)
    })
}
