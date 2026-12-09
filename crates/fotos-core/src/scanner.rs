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
    // Las carpetas ocultas o del sistema (miniaturas de otras apps, papelera,
    // Android/data, las copias de la propia app…) ni se recorren: en el móvil
    // pueden tener decenas de miles de archivos y listarlas era lo más lento.
    let walk = WalkDir::new(folder)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || (!is_hidden_or_system(e.path().strip_prefix(folder).unwrap_or(e.path()))
                    // La carpeta de datos de la propia app (miniaturas…), si
                    // alguien añade el disco entero.
                    && Some(e.path()) != opts.thumbs_dir.parent())
        });
    for entry in walk {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            return Ok(report);
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_file() {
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

    // 2. Lo que ya está en el catálogo, de una vez (mucho más rápido que
    // preguntar archivo por archivo cuando casi nada ha cambiado).
    let known = if quick { catalog.files_of_volume_light(volume_id)? } else { catalog.files_of_volume(volume_id)? };
    let rels: Vec<String> = candidates
        .iter()
        .map(|(p, _)| paths::to_rel(&vol.mount_root, p).unwrap_or_default())
        .collect();

    catalog.begin()?;
    let mut done = 0usize;

    // En la búsqueda automática, lo ya conocido solo se marca como visto.
    let mut work: Vec<usize> = Vec::new();
    for (i, rel) in rels.iter().enumerate() {
        match known.get(rel) {
            // (No se escribe nada para ellos: con decenas de miles de fotos
            // eso solo hacía esperar. Lo que falte se calcula abajo.)
            Some(f) if quick && f.status == "ok" => {
                report.unchanged += 1;
                done += 1;
            }
            _ => work.push(i),
        }
    }

    process(catalog, volume_id, &candidates, &rels, &known, &work, gen, opts, cancel, &mut report, &mut progress, &mut done, &mut on_progress)?;

    // 4. Solo si el escaneo terminó: lo que no se ha visto ya no está.
    if !report.cancelled {
        report.missing = if quick {
            // Los conocidos de esta carpeta que ya no aparecen.
            let here: std::collections::HashSet<&str> = rels.iter().map(|r| r.as_str()).collect();
            let prefix = if rel_folder.is_empty() { String::new() } else { format!("{rel_folder}/") };
            let gone: Vec<i64> = known
                .iter()
                .filter(|(rel, f)| {
                    (prefix.is_empty() || rel.starts_with(&prefix))
                        && f.status != "missing"
                        && f.status != "trashed"
                        && !here.contains(rel.as_str())
                })
                .map(|(_, f)| f.id)
                .collect();
            if gone.is_empty() {
                0
            } else {
                catalog.begin()?;
                let n = catalog.mark_missing_ids(&gone);
                catalog.commit()?;
                n?
            }
        } else {
            catalog.mark_missing(volume_id, &rel_folder, gen)?
        };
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

/// Lee, calcula el hash y hace la miniatura de los archivos de `work` en
/// paralelo y los guarda en el catálogo. Espera una escritura ya empezada
/// (`begin`) y la termina.
#[allow(clippy::too_many_arguments)]
fn process(
    catalog: &Catalog,
    volume_id: i64,
    candidates: &[(PathBuf, MediaKind)],
    rels: &[String],
    known: &std::collections::HashMap<String, crate::catalog::FileRow>,
    work: &[usize],
    gen: i64,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    report: &mut ScanReport,
    progress: &mut ScanProgress,
    done: &mut usize,
    on_progress: &mut impl FnMut(&ScanProgress),
) -> Result<()> {
    let mut batch_start = std::time::Instant::now();
    let mut pending = 0usize;
    // 3. Leer, calcular el hash y hacer la miniatura de los demás en paralelo
    // (varios archivos a la vez, uno por núcleo); el catálogo lo escribe solo
    // este hilo, en el orden en que van terminando.
    // En el móvil, como mucho 4 a la vez para no agotar la memoria (HEIC grandes).
    let max_threads = if cfg!(target_os = "android") { 4 } else { 6 };
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, max_threads);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let takeouts = TakeoutCache::default();
    let mut failure: Option<crate::Error> = None;
    std::thread::scope(|sc| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<(usize, Prepared)>(threads * 2);
        for _ in 0..threads {
            let tx = tx.clone();
            let (next, stop, takeouts, work, candidates, rels, known) =
                (&next, &stop, &takeouts, work, candidates, rels, known);
            sc.spawn(move || loop {
                if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                    break;
                }
                let n = next.fetch_add(1, Ordering::Relaxed);
                let Some(&i) = work.get(n) else { break };
                let (path, kind) = &candidates[i];
                let prep = prepare(path, known.get(&rels[i]), *kind, opts, takeouts);
                if tx.send((i, prep)).is_err() {
                    break;
                }
            });
        }
        drop(tx);
        for (i, prep) in rx {
            if failure.is_some() || cancel.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    report.cancelled = true;
                }
                stop.store(true, Ordering::Relaxed);
                continue;  // se vacía la cola sin guardar más
            }
            if let Err(e) = store(catalog, volume_id, &rels[i], known.get(&rels[i]), prep, gen, report) {
                failure = Some(e);
                continue;
            }
            *done += 1;
            pending += 1;
            progress.done = *done;
            progress.current = rels[i].clone();
            on_progress(progress);
            // Guardar a menudo (cada 25 archivos o cada segundo) para que el
            // resto de la app (borrar, favoritas, caras…) pueda escribir.
            if pending >= 25 || batch_start.elapsed() >= std::time::Duration::from_secs(1) {
                if let Err(e) = catalog.commit().and_then(|_| catalog.begin()) {
                    failure = Some(e);
                }
                batch_start = std::time::Instant::now();
                pending = 0;
            }
        }
    });
    if cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
    }
    if let Some(e) = failure {
        let _ = catalog.commit();
        return Err(e);
    }
    catalog.commit()?;
    Ok(())
}

/// Mira solo estas carpetas, sin entrar en sus subcarpetas, y añade los
/// archivos que aún no están en el catálogo. Es lo primero que hace la
/// búsqueda automática (con las carpetas de la cámara y aquellas donde
/// llegaron las últimas fotos) y lo que se hace cuando el sistema avisa de un
/// archivo nuevo: así una foto recién hecha sale en uno o dos segundos, sin
/// esperar a recorrer todo el disco. No marca nada como desaparecido.
pub fn scan_dirs(
    catalog: &Catalog,
    volumes: &dyn VolumeResolver,
    dirs: &[PathBuf],
    opts: &ScanOptions,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&ScanProgress),
) -> Result<ScanReport> {
    let mut report = ScanReport::default();
    let mut progress = ScanProgress::default();
    let mut done = 0usize;
    let mut seen = std::collections::HashSet::new();
    for dir in dirs {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        if !seen.insert(dir.clone()) {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        let Ok(vol) = volumes.resolve(dir) else { continue };
        let mut candidates: Vec<(PathBuf, MediaKind)> = Vec::new();
        // Tamaño y fecha de cada archivo: en Windows vienen gratis con la
        // lista de la carpeta; en el móvil costaría preguntar uno a uno.
        let mut stats: Vec<Option<(i64, i64)>> = Vec::new();
        let now = std::time::SystemTime::now();
        for e in rd.flatten() {
            let name = e.file_name();
            // Ocultos: también los «.pending-…» que usa la cámara mientras guarda.
            if name.to_string_lossy().starts_with('.') || !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            let path = e.path();
            let Some(kind) = metadata::media_kind(&path) else { continue };
            let st = if cfg!(windows) {
                match e.metadata() {
                    Ok(m) => {
                        let mtime = m.modified().unwrap_or(UNIX_EPOCH);
                        // Vacío o escribiéndose ahora mismo: ya se mirará después.
                        if m.len() == 0 || now.duration_since(mtime).map(|d| d.as_secs_f64() < 1.0).unwrap_or(false) {
                            continue;
                        }
                        let ns = mtime.duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0);
                        Some((m.len() as i64, ns))
                    }
                    Err(_) => None,
                }
            } else {
                None
            };
            candidates.push((path, kind));
            stats.push(st);
        }
        if candidates.is_empty() {
            continue;
        }
        let volume_id = catalog.upsert_volume(&vol)?;
        report.volume_label = vol.label.clone();
        let rels: Vec<String> = candidates
            .iter()
            .map(|(p, _)| paths::to_rel(&vol.mount_root, p).unwrap_or_default())
            .collect();
        // Solo se pregunta por estos archivos (en la carpeta de la cámara son
        // unos pocos miles como mucho): mucho menos que cargar toda la unidad.
        let mut known = std::collections::HashMap::new();
        let mut work = Vec::new();
        for (i, rel) in rels.iter().enumerate() {
            match catalog.file(volume_id, rel)? {
                // Ya está y no ha cambiado (si se sabe): nada que hacer.
                Some(f) if f.status == "trashed" => {}
                Some(f) if f.status == "ok" && stats[i].map_or(true, |(size, ns)| size == f.size && ns == f.mtime_ns) => {}
                Some(f) => {
                    known.insert(rel.clone(), f);
                    work.push(i);
                }
                None => work.push(i),
            }
        }
        if work.is_empty() {
            continue;
        }
        let gen = catalog.next_scan_gen()?;
        progress.total += work.len();
        catalog.begin()?;
        process(catalog, volume_id, &candidates, &rels, &known, &work, gen, opts, cancel, &mut report, &mut progress, &mut done, &mut on_progress)?;
        if report.cancelled {
            break;
        }
    }
    if report.added + report.updated + report.duplicates > 0 {
        crate::places::update_albums(catalog)?;
    }
    Ok(report)
}

/// Carpetas donde suelen aparecer las fotos nuevas, dentro de `folder`: las
/// de la cámara, capturas, WhatsApp y descargas, y las carpetas donde
/// llegaron las últimas fotos del catálogo.
pub fn hot_dirs(catalog: &Catalog, volumes: &dyn VolumeResolver, folder: &Path) -> Vec<PathBuf> {
    const COMMON: &[&str] = &[
        "DCIM/Camera",
        "DCIM/Camara",
        "DCIM/100ANDRO",
        "DCIM/Screenshots",
        "Pictures/Screenshots",
        "DCIM",
        "Pictures",
        "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images",
        "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video",
        "WhatsApp/Media/WhatsApp Images",
        "WhatsApp/Media/WhatsApp Video",
        "Pictures/Telegram",
        "Download",
    ];
    let mut out: Vec<PathBuf> = Vec::new();
    let Ok(vol) = volumes.resolve(folder) else { return out };
    let mut push = |p: PathBuf| {
        if p.starts_with(folder) && !out.contains(&p) && p.is_dir() {
            out.push(p);
        }
    };
    for rel in COMMON {
        push(paths::from_rel(&vol.mount_root, rel));
    }
    if let Ok(Some(id)) = catalog.volume_by_key(&vol.key) {
        for rel in catalog.recent_dirs(id, 8).unwrap_or_default() {
            push(paths::from_rel(&vol.mount_root, &rel));
        }
    }
    out
}

/// Índices de Google Takeout por carpeta, compartidos entre los hilos.
#[derive(Default)]
struct TakeoutCache(std::sync::Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<crate::takeout::DirIndex>>>);

impl TakeoutCache {
    fn get(&self, dir: &Path) -> std::sync::Arc<crate::takeout::DirIndex> {
        if let Some(i) = self.0.lock().unwrap().get(dir) {
            return i.clone();
        }
        let idx = std::sync::Arc::new(crate::takeout::DirIndex::load(dir));
        self.0.lock().unwrap().insert(dir.to_path_buf(), idx.clone());
        idx
    }
}

/// Lo que un hilo averigua de un archivo, sin tocar el catálogo.
enum Prepared {
    Unchanged(i64),
    Unreadable { size: i64, mtime_ns: i64, error: String },
    Read {
        size: i64,
        mtime_ns: i64,
        hash: String,
        kind: MediaKind,
        meta: metadata::PhotoMeta,
        dims: Option<(u32, u32)>,
        thumb: Option<String>,
        sharp: Option<f64>,
    },
}

fn prepare(
    path: &Path,
    known: Option<&crate::catalog::FileRow>,
    kind: MediaKind,
    opts: &ScanOptions,
    takeouts: &TakeoutCache,
) -> Prepared {
    let md = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return Prepared::Unreadable { size: 0, mtime_ns: 0, error: e.to_string() },
    };
    let size = md.len() as i64;
    let mtime = md.modified().unwrap_or(UNIX_EPOCH);
    let mtime_ns = mtime
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);

    // Sin cambios: no se vuelve a leer…
    if let Some(f) = known {
        // …salvo que una versión anterior de la app no supiera leerlo bien.
        let retry = f.meta_ver < META_VER && f.improvable;
        if f.size == size && f.mtime_ns == mtime_ns && f.status == "ok" && !retry {
            return Prepared::Unchanged(f.id);
        }
    }

    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let limit = if kind == MediaKind::Image { MAX_IMAGE_IN_MEMORY } else { MAX_IN_MEMORY };
    let (hash, bytes) = match read_and_hash(path, md.len(), limit) {
        Ok(x) => x,
        Err(e) => return Prepared::Unreadable { size, mtime_ns, error: e.to_string() },
    };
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
        if let Some(g) = takeouts.get(dir).lookup(&name) {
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
    let (mut dims, mut thumb, mut sharp) = (None, None, None);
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
    Prepared::Read { size, mtime_ns, hash, kind, meta, dims, thumb, sharp }
}

fn store(
    catalog: &Catalog,
    volume_id: i64,
    rel: &str,
    existing: Option<&crate::catalog::FileRow>,
    prep: Prepared,
    gen: i64,
    report: &mut ScanReport,
) -> Result<()> {
    match prep {
        Prepared::Unchanged(id) => {
            catalog.touch_file(id, gen)?;
            report.unchanged += 1;
        }
        Prepared::Unreadable { size, mtime_ns, error } => {
            report.unreadable += 1;
            catalog.upsert_file(volume_id, rel, size, mtime_ns, None, "unreadable", Some(&error), gen)?;
        }
        Prepared::Read { size, mtime_ns, hash, kind, meta, dims, thumb, sharp } => {
            // Archivo ya conocido que se vuelve a leer: su fecha nueva sustituye a la anterior.
            let refresh = existing.is_some();
            let (photo_id, dup) = catalog.upsert_photo_ex(&hash, kind, &meta, dims, thumb.as_deref(), sharp, refresh)?;
            if dup && existing.and_then(|f| f.photo_id) != Some(photo_id) {
                report.duplicates += 1;
            } else if existing.is_some() {
                report.updated += 1;
            } else {
                report.added += 1;
            }
            catalog.upsert_file(volume_id, rel, size, mtime_ns, Some(photo_id), "ok", None, gen)?;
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

/// Rutas (relativas a la carpeta añadida) que no se miran: ocultas, del
/// sistema, datos de otras apps y las copias de la propia app.
pub fn is_hidden_or_system(path: &Path) -> bool {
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
