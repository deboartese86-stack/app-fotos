use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fotos_core::catalog::{Catalog, Location, PhotoRow, VolumeRow};
use fotos_core::scanner::{scan, ScanOptions, ScanReport};
use fotos_core::volume::{SystemVolumes, VolumeInfo, VolumeResolver};
use fotos_core::paths;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

mod watch;

struct AppState {
    data_dir: PathBuf,
    catalog: Mutex<Catalog>,
    volumes: Arc<SystemVolumes>,
    scanning: Arc<AtomicBool>,
    /// El escaneo en curso es la búsqueda automática de fotos nuevas (sin barra).
    quiet_scan: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    /// Carpeta privada abierta (se cierra al salir de la app o con «Cerrar»).
    private_open: AtomicBool,
    /// Intentos de PIN fallidos seguidos y hasta cuándo esperar.
    /// Ordenador: recepción de fotos del teléfono activa.
    receiver: Mutex<Option<fotos_core::transfer::Receiver>>,
    /// Análisis de «qué sale en la foto» en marcha.
    content_running: Arc<AtomicBool>,
    /// Búsqueda de caras en marcha.
    faces_running: Arc<AtomicBool>,
    /// Copia en Telegram (subida o restauración) en marcha, y su cancelación.
    tg_running: Arc<AtomicBool>,
    tg_cancel: Arc<AtomicBool>,
    /// Copia en MEGA (subida o restauración) en marcha, y su cancelación.
    mega_running: Arc<AtomicBool>,
    mega_cancel: Arc<AtomicBool>,
    /// Se pidió buscar fotos nuevas mientras había otro escaneo: se repite al acabar.
    auto_again: Arc<AtomicBool>,
    /// Carpetas donde el sistema avisó de archivos nuevos durante otro escaneo.
    pending_dirs: Arc<Mutex<Vec<PathBuf>>>,
    /// Aviso del sistema cuando aparece un archivo en las carpetas añadidas.
    watch: watch::Watch,
}

type CmdResult<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

#[derive(Serialize)]
struct Overview {
    volumes: Vec<VolumeRow>,
    unreadable: Vec<(String, String)>,
    scanning: bool,
    data_dir: String,
}

#[tauri::command]
fn overview(state: State<AppState>) -> CmdResult<Overview> {
    let cat = state.catalog.lock().unwrap();
    Ok(Overview {
        volumes: cat.volumes().map_err(err)?,
        unreadable: cat.unreadable().map_err(err)?,
        scanning: state.scanning.load(Ordering::Relaxed) && !state.quiet_scan.load(Ordering::Relaxed),
        data_dir: state.data_dir.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
fn timeline(state: State<AppState>, volume_id: Option<i64>) -> CmdResult<Vec<PhotoRow>> {
    state.catalog.lock().unwrap().timeline(volume_id).map_err(err)
}

#[tauri::command]
fn locations(state: State<AppState>, photo_id: i64) -> CmdResult<Vec<Location>> {
    state.catalog.lock().unwrap().locations(photo_id).map_err(err)
}

/// Corrige la fecha solo en el catálogo. `date = null` vuelve a la detectada.
#[tauri::command]
fn set_date(state: State<AppState>, photo_id: i64, date: Option<String>) -> CmdResult<()> {
    state
        .catalog
        .lock()
        .unwrap()
        .set_user_date(photo_id, date.as_deref())
        .map_err(err)
}

#[tauri::command]
fn set_rotation(state: State<AppState>, photo_ids: Vec<i64>, delta: i64) -> CmdResult<()> {
    let cat = state.catalog.lock().unwrap();
    let all = cat.timeline(None).map_err(err)?;
    for id in photo_ids {
        let cur = all.iter().find(|p| p.id == id).map(|p| p.rotation).unwrap_or(0);
        cat.set_rotation(id, cur + delta).map_err(err)?;
    }
    Ok(())
}

#[derive(Serialize, Default)]
struct DeletePreview {
    /// Copias que se enviarán a la Papelera.
    files: usize,
    /// Copias en pendrives o discos externos (Windows las borra sin Papelera).
    removable: usize,
    /// Copias en unidades desconectadas (no se pueden borrar ahora).
    offline: usize,
}

#[tauri::command]
fn delete_preview(state: State<AppState>, photo_ids: Vec<i64>, file_ids: Vec<i64>) -> CmdResult<DeletePreview> {
    let cat = state.catalog.lock().unwrap();
    let mut prev = DeletePreview::default();
    let mut locs = Vec::new();
    for id in photo_ids {
        locs.extend(cat.locations(id).map_err(err)?);
    }
    for fid in file_ids {
        locs.extend(cat.location_of_file(fid).map_err(err)?);
    }
    for l in &locs {
        if !l.connected {
            prev.offline += 1;
        } else {
            prev.files += 1;
            if l.removable {
                prev.removable += 1;
            }
        }
    }
    Ok(prev)
}

/// Envía a la Papelera las fotos elegidas (todas sus copias) o copias sueltas.
/// Solo se llama después de que el usuario lo confirme en la app.
#[tauri::command]
fn delete_items(
    state: State<AppState>,
    photo_ids: Vec<i64>,
    file_ids: Vec<i64>,
) -> CmdResult<fotos_core::delete::DeleteReport> {
    let cat = state.catalog.lock().unwrap();
    let mut rep = fotos_core::delete::trash_photos(&cat, &photo_ids).map_err(err)?;
    let r2 = fotos_core::delete::trash_files(&cat, &file_ids).map_err(err)?;
    rep.deleted += r2.deleted;
    rep.failed.extend(r2.failed);
    Ok(rep)
}

/// Deja de mostrar una unidad. No borra ningún archivo.
#[tauri::command]
fn remove_volume(state: State<AppState>, volume_id: i64) -> CmdResult<()> {
    state.catalog.lock().unwrap().remove_volume(volume_id).map_err(err)
}

// ---------- lugares, álbumes y carpetas (todo solo en el catálogo) ----------

#[derive(Serialize)]
struct Places {
    albums: Vec<fotos_core::catalog::AlbumRow>,
    /// (álbum, foto)
    members: Vec<(i64, i64)>,
    /// (álbum, foto) sin GPS que se sugiere añadir; requiere confirmación.
    suggestions: Vec<(i64, i64)>,
}

#[tauri::command]
fn places(state: State<AppState>) -> CmdResult<Places> {
    let cat = state.catalog.lock().unwrap();
    Ok(Places {
        albums: cat.albums().map_err(err)?,
        members: cat.album_members().map_err(err)?,
        suggestions: fotos_core::places::suggestions(&cat).map_err(err)?,
    })
}

#[tauri::command]
fn rename_album(state: State<AppState>, album_id: i64, name: String) -> CmdResult<()> {
    state.catalog.lock().unwrap().rename_album(album_id, &name).map_err(err)
}

#[tauri::command]
fn merge_albums(state: State<AppState>, into: i64, from: i64) -> CmdResult<()> {
    state.catalog.lock().unwrap().merge_albums(into, from).map_err(err)
}

#[tauri::command]
fn split_album(state: State<AppState>, album_id: i64, from_photo_id: i64) -> CmdResult<i64> {
    state.catalog.lock().unwrap().split_album(album_id, from_photo_id).map_err(err)
}

#[tauri::command]
fn answer_suggestion(state: State<AppState>, album_id: i64, photo_id: i64, accept: bool) -> CmdResult<()> {
    state
        .catalog
        .lock()
        .unwrap()
        .answer_suggestion(album_id, photo_id, accept)
        .map_err(err)
}

#[tauri::command]
fn folders(state: State<AppState>) -> CmdResult<Vec<fotos_core::catalog::FolderRow>> {
    state.catalog.lock().unwrap().folders().map_err(err)
}

/// Fotos de varias carpetas a la vez (p. ej. Cámara + WhatsApp).
#[tauri::command]
fn timeline_folders(state: State<AppState>, folders: Vec<(i64, String)>) -> CmdResult<Vec<PhotoRow>> {
    let cat = state.catalog.lock().unwrap();
    let ids = cat.photo_ids_in_folders(&folders).map_err(err)?;
    Ok(cat.timeline(None).map_err(err)?.into_iter().filter(|p| ids.contains(&p.id)).collect())
}

/// Copias que están en esas carpetas (de ciertas fotos o de todas).
#[tauri::command]
fn folder_file_ids(state: State<AppState>, folders: Vec<(i64, String)>, photo_ids: Option<Vec<i64>>) -> CmdResult<Vec<i64>> {
    state
        .catalog
        .lock()
        .unwrap()
        .file_ids_in_folders(&folders, photo_ids.as_deref())
        .map_err(err)
}

#[derive(Serialize)]
struct DuplicateGroup {
    photo: PhotoRow,
    locations: Vec<Location>,
}

#[derive(Serialize)]
struct Review {
    duplicates: Vec<DuplicateGroup>,
    blurry: Vec<PhotoRow>,
}

/// Fotos para revisar. La app nunca las borra: solo las señala.
#[tauri::command]
fn review(state: State<AppState>) -> CmdResult<Review> {
    let cat = state.catalog.lock().unwrap();
    Ok(Review {
        duplicates: cat
            .review_duplicates()
            .map_err(err)?
            .into_iter()
            .map(|(photo, locations)| DuplicateGroup { photo, locations })
            .collect(),
        blurry: cat
            .review_blurry(fotos_core::thumbs::BLUR_THRESHOLD)
            .map_err(err)?,
    })
}

/// Fotos casi iguales: otras versiones de la misma foto (la de mejor calidad
/// primero) y ráfagas (la más nítida primero). Solo propone, nunca borra.
#[tauri::command]
fn similar(state: State<AppState>) -> CmdResult<Vec<fotos_core::catalog::SimilarGroup>> {
    state.catalog.lock().unwrap().similar().map_err(err)
}

#[tauri::command]
fn similar_ok(state: State<AppState>, photo_ids: Vec<i64>) -> CmdResult<()> {
    state.catalog.lock().unwrap().mark_similar_ok(&photo_ids).map_err(err)
}

#[tauri::command]
fn mark_review_ok(state: State<AppState>, photo_id: i64) -> CmdResult<()> {
    state.catalog.lock().unwrap().mark_review_ok(photo_id, true).map_err(err)
}

#[derive(Serialize)]
struct DriveCheck {
    /// Unidades ya conocidas que se acaban de conectar.
    reconnected: Vec<VolumeRow>,
    /// Pendrives o discos externos que nunca se han añadido.
    new_removable: Vec<VolumeInfo>,
}

/// Se llama cada pocos segundos: actualiza «conectada / desconectada».
#[tauri::command]
fn check_drives(state: State<AppState>) -> CmdResult<DriveCheck> {
    let present = state.volumes.connected();
    let cat = state.catalog.lock().unwrap();
    let (reconnected, unknown) = cat.sync_connected(&present).map_err(err)?;
    let all = cat.volumes().map_err(err)?;
    Ok(DriveCheck {
        reconnected: all.into_iter().filter(|v| reconnected.contains(&v.id)).collect(),
        new_removable: unknown.into_iter().filter(|v| v.removable).collect(),
    })
}

#[derive(Clone, Serialize)]
struct ScanDone {
    reports: Vec<ScanReport>,
    error: Option<String>,
    /// Búsqueda automática: la interfaz solo avisa si hay fotos nuevas.
    quiet: bool,
    /// Primera parte de la búsqueda automática (carpetas de la cámara y las
    /// recientes): la interfaz ya enseña las fotos, pero el resto sigue.
    partial: bool,
}

fn start_scan(app: AppHandle, state: &AppState, folders: Vec<PathBuf>, quiet: bool) -> CmdResult<()> {
    if !quiet && state.scanning.load(Ordering::SeqCst) && state.quiet_scan.load(Ordering::SeqCst) {
        // Lo pide el usuario mientras corre la búsqueda automática: se para
        // esa (se repetirá más tarde) y se hace lo que ha pedido.
        state.cancel.store(true, Ordering::SeqCst);
        for _ in 0..200 {
            if !state.scanning.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if state.scanning.swap(true, Ordering::SeqCst) {
        if quiet {
            return Ok(());
        }
        return Err("Ya hay un escaneo en curso.".into());
    }
    state.quiet_scan.store(quiet, Ordering::SeqCst);
    state.cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let volumes = state.volumes.clone();
    let scanning = state.scanning.clone();
    let quiet_flag = state.quiet_scan.clone();
    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let mut done = ScanDone { reports: vec![], error: None, quiet, partial: false };
        // Conexión propia para no bloquear la interfaz durante el escaneo.
        match Catalog::open(&paths::catalog_path(&data_dir)) {
            Ok(cat) => {
                let opts = ScanOptions { thumbs_dir: paths::thumbs_dir(&data_dir) };
                // Búsqueda automática: primero las carpetas donde suelen llegar
                // las fotos nuevas (cámara, capturas, WhatsApp, las últimas
                // usadas). Se enseñan ya, sin esperar a recorrer todo el disco.
                if quiet {
                    let mut hot: Vec<PathBuf> = Vec::new();
                    for f in &folders {
                        hot.extend(fotos_core::scanner::hot_dirs(&cat, volumes.as_ref(), f));
                    }
                    if let Ok(rep) = fotos_core::scanner::scan_dirs(&cat, volumes.as_ref(), &hot, &opts, &cancel, |_| {}) {
                        if rep.added + rep.updated + rep.duplicates > 0 {
                            let _ = app.emit("scan-done", ScanDone { reports: vec![rep], error: None, quiet, partial: true });
                        }
                    }
                }
                for folder in folders {
                    // El progreso se manda a la pantalla como mucho ~8 veces por
                    // segundo: mandarlo por cada archivo frenaba mucho la app.
                    let mut last: Option<std::time::Instant> = None;
                    let progress = |p: &fotos_core::scanner::ScanProgress| {
                        let due = last.map_or(true, |t| t.elapsed() >= std::time::Duration::from_millis(120));
                        if !quiet && (due || p.current.is_empty()) {
                            let _ = app.emit("scan-progress", p);
                            last = Some(std::time::Instant::now());
                        }
                    };
                    // La búsqueda automática es la rápida: solo archivos nuevos.
                    let r = if quiet {
                        fotos_core::scanner::scan_quick(&cat, volumes.as_ref(), &folder, &opts, &cancel, progress)
                    } else {
                        scan(&cat, volumes.as_ref(), &folder, &opts, &cancel, progress)
                    };
                    match r {
                        Ok(rep) => {
                            let stop = rep.cancelled;
                            done.reports.push(rep);
                            if stop {
                                break;
                            }
                        }
                        Err(e) => {
                            done.error = Some(format!("{}: {e}", folder.display()));
                            break;
                        }
                    }
                }
            }
            Err(e) => done.error = Some(e.to_string()),
        }
        quiet_flag.store(false, Ordering::SeqCst);
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("scan-done", done);
        after_scan(&app);
    });
    Ok(())
}

/// Al acabar un escaneo: lo que se pidió mientras tanto, y volver a mirar qué
/// carpetas vigilar (pueden haberse añadido o conectado otras).
fn after_scan(app: &AppHandle) {
    let st = app.state::<AppState>();
    let dirs = std::mem::take(&mut *st.pending_dirs.lock().unwrap());
    if !dirs.is_empty() {
        start_dirs_scan(app.clone(), &st, dirs);
        return;
    }
    if st.auto_again.swap(false, Ordering::SeqCst) {
        let _ = auto_scan_impl(app.clone(), &st);
        return;
    }
    watch::refresh(app);
}

/// Añade, sin molestar, los archivos nuevos de estas carpetas (el sistema
/// avisó de que han aparecido). Si hay otro escaneo, se hace al acabar.
fn start_dirs_scan(app: AppHandle, state: &AppState, dirs: Vec<PathBuf>) {
    if state.scanning.swap(true, Ordering::SeqCst) {
        let mut p = state.pending_dirs.lock().unwrap();
        for d in dirs {
            if !p.contains(&d) {
                p.push(d);
            }
        }
        return;
    }
    state.quiet_scan.store(true, Ordering::SeqCst);
    state.cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let volumes = state.volumes.clone();
    let scanning = state.scanning.clone();
    let quiet_flag = state.quiet_scan.clone();
    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let mut done = ScanDone { reports: vec![], error: None, quiet: true, partial: false };
        match Catalog::open(&paths::catalog_path(&data_dir)) {
            Ok(cat) => {
                let opts = ScanOptions { thumbs_dir: paths::thumbs_dir(&data_dir) };
                match fotos_core::scanner::scan_dirs(&cat, volumes.as_ref(), &dirs, &opts, &cancel, |_| {}) {
                    Ok(rep) => done.reports.push(rep),
                    Err(e) => done.error = Some(e.to_string()),
                }
            }
            Err(e) => done.error = Some(e.to_string()),
        }
        quiet_flag.store(false, Ordering::SeqCst);
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("scan-done", done);
        after_scan(&app);
    });
}

/// Añade una carpeta o unidad completa y la escanea.
#[tauri::command]
fn add_folder(app: AppHandle, state: State<AppState>, path: String) -> CmdResult<()> {
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err(format!("No se encuentra la carpeta {path}"));
    }
    start_scan(app, &state, vec![p], false)
}

/// Vuelve a escanear las carpetas ya añadidas de una unidad (solo cambia lo nuevo).
#[tauri::command]
fn rescan_volume(app: AppHandle, state: State<AppState>, volume_id: i64) -> CmdResult<()> {
    let folders = state
        .catalog
        .lock()
        .unwrap()
        .sources_of_volume(volume_id)
        .map_err(err)?
        .into_iter()
        .filter(|p| p.is_dir())
        .collect::<Vec<_>>();
    if folders.is_empty() {
        return Err("La unidad no está conectada.".into());
    }
    start_scan(app, &state, folders, false)
}

/// Busca fotos nuevas, sin molestar, en todas las carpetas ya añadidas de las
/// unidades conectadas. Solo lee lo que cambió: lo demás se salta.
#[tauri::command]
fn auto_scan(app: AppHandle, state: State<AppState>) -> CmdResult<bool> {
    auto_scan_impl(app, &state)
}

fn auto_scan_impl(app: AppHandle, state: &AppState) -> CmdResult<bool> {
    if state.scanning.load(Ordering::SeqCst) {
        // No se pierde: se hace en cuanto acabe el escaneo de ahora.
        state.auto_again.store(true, Ordering::SeqCst);
        return Ok(false);
    }
    let tops = source_tops(state)?;
    if tops.is_empty() {
        return Ok(false);
    }
    start_scan(app, state, tops, true)?;
    Ok(true)
}

/// Carpetas añadidas de las unidades conectadas (sin las que están dentro de otra).
fn source_tops(state: &AppState) -> CmdResult<Vec<PathBuf>> {
    let folders = {
        let cat = state.catalog.lock().unwrap();
        let mut v = Vec::new();
        for vol in cat.volumes().map_err(err)?.into_iter().filter(|v| v.connected) {
            v.extend(cat.sources_of_volume(vol.id).map_err(err)?);
        }
        v
    };
    let mut folders: Vec<PathBuf> = folders.into_iter().filter(|p| p.is_dir()).collect();
    // Si se añadió una carpeta y también una de sus subcarpetas, basta con la de arriba.
    folders.sort();
    folders.dedup();
    let tops: Vec<PathBuf> = folders
        .iter()
        .filter(|f| !folders.iter().any(|o| o != *f && f.starts_with(o)))
        .cloned()
        .collect();
    Ok(tops)
}

#[tauri::command]
fn cancel_scan(state: State<AppState>) {
    state.cancel.store(true, Ordering::SeqCst);
}

/// Abre el Explorador de Windows con el archivo seleccionado. Solo abre una
/// ventana: no toca el archivo.
#[tauri::command]
fn reveal(path: String) -> CmdResult<()> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err("La unidad está desconectada o el archivo ya no está ahí.".into());
    }
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", p.display()))
            .spawn()
            .map_err(err)?;
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open")
            .arg(p.parent().unwrap_or(p))
            .spawn()
            .map_err(err)?;
    }
    Ok(())
}

/// Ruta para mostrar la foto a tamaño completo, si su unidad está conectada.
#[tauri::command]
fn original_path(state: State<AppState>, photo_id: i64) -> CmdResult<Option<String>> {
    let locs = state.catalog.lock().unwrap().locations(photo_id).map_err(err)?;
    Ok(locs
        .into_iter()
        .filter(|l| l.connected)
        .map(|l| l.full_path)
        .find(|p| Path::new(p).is_file()))
}


/// Copia JPEG grande para ver en el visor las fotos que la interfaz no sabe
/// mostrar (HEIC, TIFF, RAW…). Se guarda en la carpeta de datos, nunca junto
/// al original, y se reutiliza. `None` si la unidad está desconectada.
#[tauri::command]
async fn preview_path(state: State<'_, AppState>, photo_id: i64) -> CmdResult<Option<String>> {
    let (locs, hash) = {
        let cat = state.catalog.lock().unwrap();
        (cat.locations(photo_id).map_err(err)?, cat.photo_hash(photo_id).map_err(err)?.ok_or("No existe")?)
    };
    let Some(src) = locs.into_iter().filter(|l| l.connected).map(|l| PathBuf::from(l.full_path)).find(|p| p.is_file()) else {
        return Ok(None);
    };
    let dir = state.data_dir.join("vistas");
    let out = dir.join(format!("{hash}.jpg"));
    if out.is_file() {
        return Ok(Some(out.to_string_lossy().into_owned()));
    }
    tauri::async_runtime::spawn_blocking(move || -> CmdResult<Option<String>> {
        let bytes = std::fs::read(&src).map_err(err)?;
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let o = fotos_core::metadata::read_meta(&bytes, &name, std::time::SystemTime::UNIX_EPOCH).orientation;
        fotos_core::thumbs::make_preview(&bytes, o, &out, 4096)
            .map_err(|e| format!("No se puede abrir esta foto: {e}"))?;
        prune_previews(&dir, 150);
        Ok(Some(out.to_string_lossy().into_owned()))
    })
    .await
    .map_err(err)?
}

/// Deja solo las `keep` vistas más recientes (ocupan espacio y se pueden rehacer).
fn prune_previews(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(p);
    }
}

// ---------- Google Takeout ----------

#[derive(Clone, Serialize)]
struct TakeoutDone {
    report: Option<fotos_core::takeout::ExtractReport>,
    error: Option<String>,
}

/// Descomprime los .zip de Google Takeout en `dest` (una subcarpeta por
/// cuenta). Al terminar, la interfaz añade esas carpetas al catálogo.
#[tauri::command]
fn takeout_extract(app: AppHandle, state: State<AppState>, zips: Vec<String>, dest: String) -> CmdResult<()> {
    if zips.is_empty() {
        return Err("Elige al menos un archivo .zip".into());
    }
    if state.scanning.load(Ordering::SeqCst) && state.quiet_scan.load(Ordering::SeqCst) {
        // Se para la búsqueda automática de fotos nuevas (se repetirá más tarde).
        state.cancel.store(true, Ordering::SeqCst);
        for _ in 0..200 {
            if !state.scanning.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("Espera a que termine la tarea en curso.".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    let scanning = state.scanning.clone();
    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let zips: Vec<PathBuf> = zips.into_iter().map(PathBuf::from).collect();
        let done = match fotos_core::takeout::extract(&zips, Path::new(&dest), &cancel, |p| {
            let _ = app.emit("takeout-progress", p);
        }) {
            Ok(r) => TakeoutDone { report: Some(r), error: None },
            Err(e) => TakeoutDone { report: None, error: Some(e.to_string()) },
        };
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("takeout-done", done);
    });
    Ok(())
}

/// Añade varias carpetas a la vez (p. ej. una por cuenta de Google).
#[tauri::command]
fn add_folders(app: AppHandle, state: State<AppState>, paths: Vec<String>) -> CmdResult<()> {
    let list: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).filter(|p| p.is_dir()).collect();
    if list.is_empty() {
        return Err("No se encuentran las carpetas".into());
    }
    start_scan(app, &state, list, false)
}

// ---------- móvil y extras ----------

#[derive(Serialize)]
struct StorageRoot {
    label: String,
    path: String,
    removable: bool,
    /// Carpetas habituales que existen en esta unidad (Cámara, WhatsApp…).
    common: Vec<(String, String)>,
}

#[tauri::command]
fn platform() -> &'static str {
    if cfg!(target_os = "android") {
        "android"
    } else if cfg!(windows) {
        "windows"
    } else {
        "other"
    }
}

/// Memoria interna y tarjeta SD (en el móvil), con sus carpetas de fotos habituales.
#[tauri::command]
fn storage_roots(state: State<AppState>) -> Vec<StorageRoot> {
    const COMMON: &[(&str, &str)] = &[
        ("Cámara", "DCIM"),
        ("Imágenes", "Pictures"),
        ("WhatsApp", "Android/media/com.whatsapp/WhatsApp/Media"),
        ("WhatsApp (antiguo)", "WhatsApp/Media"),
        ("Descargas", "Download"),
        ("Telegram", "Telegram"),
        ("Películas", "Movies"),
    ];
    state
        .volumes
        .connected()
        .into_iter()
        .map(|v| StorageRoot {
            common: COMMON
                .iter()
                .map(|(l, rel)| (l.to_string(), paths::from_rel(&v.mount_root, rel)))
                .filter(|(_, p)| p.is_dir())
                .map(|(l, p)| (l, p.to_string_lossy().into_owned()))
                .collect(),
            label: v.label,
            path: v.mount_root.to_string_lossy().into_owned(),
            removable: v.removable,
        })
        .collect()
}

#[tauri::command]
fn set_favorite(state: State<AppState>, photo_ids: Vec<i64>, favorite: bool) -> CmdResult<()> {
    state.catalog.lock().unwrap().set_favorite(&photo_ids, favorite).map_err(err)
}

#[derive(Serialize)]
struct TrashInfo {
    /// `true` en el móvil: papelera propia con 30 días.
    own_trash: bool,
    items: Vec<fotos_core::catalog::TrashRow>,
}

#[tauri::command]
fn trash_list(state: State<AppState>) -> CmdResult<TrashInfo> {
    Ok(TrashInfo {
        own_trash: fotos_core::delete::USE_APP_TRASH,
        items: state.catalog.lock().unwrap().trash_rows().map_err(err)?,
    })
}

#[derive(Serialize, Default)]
struct TrashResult {
    done: usize,
    failed: Vec<String>,
    paths: Vec<String>,
}

#[tauri::command]
fn trash_restore(state: State<AppState>, file_ids: Vec<i64>) -> CmdResult<TrashResult> {
    let cat = state.catalog.lock().unwrap();
    let mut r = TrashResult::default();
    for fid in file_ids {
        match fotos_core::delete::app_trash::restore(&cat, fid) {
            Ok(p) => {
                r.done += 1;
                r.paths.push(p);
            }
            Err(e) => r.failed.push(e),
        }
    }
    Ok(r)
}

/// Borrado definitivo. Solo tras confirmación en la app.
#[tauri::command]
fn trash_purge(state: State<AppState>, file_ids: Option<Vec<i64>>) -> CmdResult<usize> {
    let cat = state.catalog.lock().unwrap();
    fotos_core::delete::app_trash::purge(&cat, file_ids.as_deref(), None)
}

#[derive(Serialize)]
struct Space {
    report: fotos_core::catalog::SpaceReport,
    screenshots: Vec<i64>,
    free: Vec<(String, Option<u64>)>,
}

#[tauri::command]
fn space(state: State<AppState>) -> CmdResult<Space> {
    let cat = state.catalog.lock().unwrap();
    Ok(Space {
        report: cat
            .space_report(fotos_core::thumbs::BLUR_THRESHOLD, 100 * 1024 * 1024)
            .map_err(err)?,
        screenshots: cat.screenshot_ids().map_err(err)?,
        free: state
            .volumes
            .connected()
            .into_iter()
            .map(|v| (v.label, fotos_core::space::available(&v.mount_root)))
            .collect(),
    })
}

/// Copias que se moverían: de las fotos elegidas, las que NO están ya en el destino.
fn files_for_move(cat: &Catalog, photo_ids: &[i64], file_ids: &[i64]) -> CmdResult<Vec<i64>> {
    let mut out: Vec<i64> = file_ids.to_vec();
    for &pid in photo_ids {
        out.extend(cat.locations(pid).map_err(err)?.into_iter().map(|l| l.file_id));
    }
    out.sort();
    out.dedup();
    Ok(out)
}

#[tauri::command]
fn move_plan(
    state: State<AppState>,
    photo_ids: Vec<i64>,
    file_ids: Vec<i64>,
    dest_volume: i64,
    layout: Option<fotos_core::moving::Layout>,
) -> CmdResult<fotos_core::moving::MovePlan> {
    let cat = state.catalog.lock().unwrap();
    let files = files_for_move(&cat, &photo_ids, &file_ids)?;
    fotos_core::moving::plan(&cat, &files, dest_volume, &layout.unwrap_or_default()).map_err(err)
}

#[derive(Clone, Serialize)]
struct MoveDone {
    report: Option<fotos_core::moving::MoveReport>,
    error: Option<String>,
}

/// Mueve las fotos a otra unidad (p. ej. memoria interna → tarjeta SD). Cada
/// archivo se copia, se comprueba y solo entonces se quita el original.
#[tauri::command]
fn move_start(
    app: AppHandle,
    state: State<AppState>,
    photo_ids: Vec<i64>,
    file_ids: Vec<i64>,
    dest_volume: i64,
    layout: Option<fotos_core::moving::Layout>,
) -> CmdResult<()> {
    let layout = layout.unwrap_or_default();
    let files = files_for_move(&state.catalog.lock().unwrap(), &photo_ids, &file_ids)?;
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("Espera a que termine la tarea en curso.".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let scanning = state.scanning.clone();
    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let done = match Catalog::open(&paths::catalog_path(&data_dir)) {
            Ok(cat) => match fotos_core::moving::move_files(&cat, &files, dest_volume, &layout, &cancel, |p| {
                let _ = app.emit("move-progress", p);
            }) {
                Ok(r) => MoveDone { report: Some(r), error: None },
                Err(e) => MoveDone { report: None, error: Some(e.to_string()) },
            },
            Err(e) => MoveDone { report: None, error: Some(e.to_string()) },
        };
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("move-done", done);
    });
    Ok(())
}

/// Guarda la miniatura de un vídeo, sacada de un fotograma por la interfaz
/// (el vídeo original no se toca).
#[tauri::command]
fn save_video_thumb(state: State<AppState>, photo_id: i64, jpeg: Vec<u8>, width: u32, height: u32) -> CmdResult<String> {
    let cat = state.catalog.lock().unwrap();
    let hash = cat.photo_hash(photo_id).map_err(err)?.ok_or("No existe")?;
    let path = fotos_core::thumbs::thumb_path(&paths::thumbs_dir(&state.data_dir), &hash);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(err)?;
    }
    std::fs::write(&path, &jpeg).map_err(err)?;
    let p = path.to_string_lossy().into_owned();
    cat.set_thumb(photo_id, &p, Some(width), Some(height)).map_err(err)?;
    Ok(p)
}

// ---------- copia de seguridad ----------

/// Calcula qué falta por copiar. Con su propia conexión al catálogo y fuera del
/// hilo de la ventana: mirar miles de archivos no debe congelar la app.
#[tauri::command]
async fn backup_plan(state: State<'_, AppState>, dest: String) -> CmdResult<fotos_core::backup::BackupPlan> {
    let cat = Catalog::open(&paths::catalog_path(&state.data_dir)).map_err(err)?;
    fotos_core::backup::plan(&cat, Path::new(&dest)).map_err(err)
}

#[derive(Clone, Serialize)]
struct BackupDone {
    report: Option<fotos_core::backup::BackupReport>,
    error: Option<String>,
    /// La copia la empezó la app sola (copia automática).
    auto: bool,
}

/// Copia (nunca mueve) cada foto una vez a la carpeta elegida; solo lo nuevo.
#[tauri::command]
fn backup_start(app: AppHandle, state: State<AppState>, dest: String, auto: Option<bool>) -> CmdResult<()> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("Espera a que termine la tarea en curso.".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let scanning = state.scanning.clone();
    let cancel = state.cancel.clone();
    let vol = state.volumes.resolve(Path::new(&dest)).ok();
    let auto = auto.unwrap_or(false);
    std::thread::spawn(move || {
        let done = match Catalog::open(&paths::catalog_path(&data_dir)) {
            Ok(cat) => match fotos_core::backup::run(&cat, Path::new(&dest), &cancel, |p| {
                let _ = app.emit("backup-progress", p);
            }) {
                Ok(r) => {
                    // Si es un destino automático, apuntar cuándo se hizo la última copia.
                    if !r.cancelled {
                        if let Some(v) = &vol {
                            if let Ok(Some((key, rel))) = fotos_core::backup::auto_target_for(&cat, v, Path::new(&dest)) {
                                let _ = fotos_core::backup::mark_auto_done(&cat, &key, &rel, &fotos_core::backup::now_iso(), r.copied);
                            }
                        }
                    }
                    BackupDone { report: Some(r), error: None, auto }
                }
                Err(e) => BackupDone { report: None, error: Some(e.to_string()), auto },
            },
            Err(e) => BackupDone { report: None, error: Some(e.to_string()), auto },
        };
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("backup-done", done);
    });
    Ok(())
}

/// Pantalla completa para la presentación (en el ordenador).
#[tauri::command]
fn set_fullscreen(window: tauri::WebviewWindow, on: bool) -> CmdResult<()> {
    // En el teléfono no hay ventanas: allí lo hace el puente de Android.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    return window.set_fullscreen(on).map_err(err);
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (window, on);
        Ok(())
    }
}

#[derive(Serialize)]
struct AutoTargetView {
    #[serde(flatten)]
    target: fotos_core::backup::AutoTarget,
    /// Carpeta real ahora mismo (si la unidad está conectada).
    dest: Option<String>,
}

/// Destinos de copia automática y si están conectados ahora.
#[tauri::command]
fn backup_auto_list(state: State<AppState>) -> CmdResult<Vec<AutoTargetView>> {
    let present = state.volumes.connected();
    let list = fotos_core::backup::auto_targets(&state.catalog.lock().unwrap()).map_err(err)?;
    Ok(list
        .into_iter()
        .map(|t| {
            let dest = fotos_core::backup::auto_dest(&t, &present).map(|d| d.to_string_lossy().into_owned());
            AutoTargetView { target: t, dest }
        })
        .collect())
}

/// ¿Se copia sola cada vez que se conecta? Activa o desactiva ese destino.
#[tauri::command]
fn backup_auto_set(state: State<AppState>, dest: String, on: bool) -> CmdResult<()> {
    let vol = state.volumes.resolve(Path::new(&dest)).map_err(err)?;
    fotos_core::backup::set_auto(&state.catalog.lock().unwrap(), &vol, Path::new(&dest), on).map_err(err)
}

#[tauri::command]
fn backup_auto_remove(state: State<AppState>, key: String, rel: String) -> CmdResult<()> {
    fotos_core::backup::remove_auto(&state.catalog.lock().unwrap(), &key, &rel).map_err(err)
}

#[derive(Serialize)]
struct AutoDue {
    key: String,
    label: String,
    dest: String,
    plan: fotos_core::backup::BackupPlan,
}

/// Destinos automáticos conectados ahora y lo que les falta por copiar.
#[tauri::command]
async fn backup_auto_due(state: State<'_, AppState>) -> CmdResult<Vec<AutoDue>> {
    let present = state.volumes.connected();
    let cat = Catalog::open(&paths::catalog_path(&state.data_dir)).map_err(err)?;
    let mut out = Vec::new();
    for t in fotos_core::backup::auto_targets(&cat).map_err(err)? {
        let Some(dest) = fotos_core::backup::auto_dest(&t, &present) else { continue };
        let plan = fotos_core::backup::plan(&cat, &dest).map_err(err)?;
        out.push(AutoDue { key: t.key, label: t.label, dest: dest.to_string_lossy().into_owned(), plan });
    }
    Ok(out)
}

// ---------- copia cifrada en Telegram ----------

use fotos_core::telegram as tg;

#[tauri::command(async)]
fn tg_check_token(token: String) -> CmdResult<tg::BotInfo> {
    tg::check_token(&token).map_err(err)
}

#[tauri::command(async)]
fn tg_find_chat(token: String) -> CmdResult<Option<tg::ChatInfo>> {
    tg::find_chat(&token).map_err(err)
}

#[tauri::command(async)]
fn tg_setup(state: State<'_, AppState>, token: String, chat_id: i64, chat_name: String, password: String, auto: bool) -> CmdResult<()> {
    tg::setup(&state.data_dir, &token, chat_id, &chat_name, &password, auto).map_err(err)
}

#[derive(Serialize)]
struct TgStatus {
    #[serde(flatten)]
    status: tg::Status,
    running: bool,
}

#[tauri::command(async)]
fn tg_status(state: State<'_, AppState>) -> CmdResult<TgStatus> {
    let cat = Catalog::open(&paths::catalog_path(&state.data_dir)).map_err(err)?;
    Ok(TgStatus { status: tg::status(&cat, &state.data_dir).map_err(err)?, running: state.tg_running.load(Ordering::Relaxed) })
}

#[tauri::command]
fn tg_set_auto(state: State<AppState>, auto: bool) -> CmdResult<()> {
    tg::set_auto(&state.data_dir, auto).map_err(err)
}

#[tauri::command]
fn tg_forget(state: State<AppState>) -> CmdResult<()> {
    if state.tg_running.load(Ordering::Relaxed) {
        return Err("Espera a que termine la copia en Telegram.".into());
    }
    tg::forget(&state.data_dir).map_err(err)
}

#[tauri::command]
fn tg_cancel(state: State<AppState>) {
    state.tg_cancel.store(true, Ordering::SeqCst);
}

#[derive(Clone, Serialize)]
struct TgDone {
    kind: &'static str,
    quiet: bool,
    upload: Option<tg::UploadReport>,
    restore: Option<tg::RestoreReport>,
    error: Option<String>,
}

/// Sube, cifrado, lo que falte en Telegram. Va en segundo plano y no bloquea
/// el resto de la app. Los originales solo se leen.
#[tauri::command]
fn tg_upload_start(app: AppHandle, state: State<AppState>, quiet: bool) -> CmdResult<()> {
    if state.tg_running.swap(true, Ordering::SeqCst) {
        return Err("La copia en Telegram ya está en marcha.".into());
    }
    state.tg_cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let running = state.tg_running.clone();
    let cancel = state.tg_cancel.clone();
    std::thread::spawn(move || {
        let r = Catalog::open(&paths::catalog_path(&data_dir)).and_then(|cat| {
            tg::upload(&cat, &data_dir, &cancel, |p| {
                let _ = app.emit("tg-progress", (p, "upload", quiet));
            })
        });
        running.store(false, Ordering::SeqCst);
        let (upload, error) = match r {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let _ = app.emit("tg-done", TgDone { kind: "upload", quiet, upload, restore: None, error });
    });
    Ok(())
}

#[tauri::command(async)]
fn tg_restore_plan(state: State<'_, AppState>) -> CmdResult<tg::RestorePlan> {
    let cat = Catalog::open(&paths::catalog_path(&state.data_dir)).map_err(err)?;
    tg::restore_plan(&cat, &state.data_dir).map_err(err)
}

/// Descarga y descifra en `dest` (o, en el teléfono, en Imágenes) lo que falte.
#[tauri::command]
fn tg_restore_start(app: AppHandle, state: State<AppState>, dest: Option<String>, all: bool) -> CmdResult<()> {
    let dest = match dest {
        Some(d) => PathBuf::from(d),
        None => state
            .volumes
            .connected()
            .into_iter()
            .find(|v| !v.removable)
            .map(|v| v.mount_root.join("Pictures"))
            .ok_or("No encuentro dónde guardar las fotos.")?,
    };
    if state.tg_running.swap(true, Ordering::SeqCst) {
        return Err("La copia en Telegram ya está en marcha. Espera a que termine.".into());
    }
    state.tg_cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let running = state.tg_running.clone();
    let cancel = state.tg_cancel.clone();
    std::thread::spawn(move || {
        let r = Catalog::open(&paths::catalog_path(&data_dir)).and_then(|cat| {
            tg::restore(&cat, &data_dir, &dest, all, &cancel, |p| {
                let _ = app.emit("tg-progress", (p, "restore", false));
            })
        });
        running.store(false, Ordering::SeqCst);
        let (restore, error) = match r {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let _ = app.emit("tg-done", TgDone { kind: "restore", quiet: false, upload: None, restore, error });
    });
    Ok(())
}

// ---------- copia cifrada en MEGA (20 GB gratis; se cifra en la app antes de subir) ----------

use fotos_core::mega as mg;

#[tauri::command(async)]
fn mega_login(state: State<'_, AppState>, email: String, password: String, mfa: Option<String>) -> CmdResult<mg::LoginInfo> {
    if state.mega_running.load(Ordering::Relaxed) {
        return Err("Espera a que termine la copia en MEGA.".into());
    }
    mg::login(&state.data_dir, &email, &password, mfa.as_deref()).map_err(err)
}

#[tauri::command(async)]
fn mega_setup(state: State<'_, AppState>, password: String, auto: bool) -> CmdResult<()> {
    mg::setup(&state.data_dir, &password, auto).map_err(err)
}

#[derive(Serialize)]
struct MegaStatus {
    #[serde(flatten)]
    status: mg::Status,
    running: bool,
}

#[tauri::command(async)]
fn mega_status(state: State<'_, AppState>) -> CmdResult<MegaStatus> {
    let cat = Catalog::open(&paths::catalog_path(&state.data_dir)).map_err(err)?;
    Ok(MegaStatus { status: mg::status(&cat, &state.data_dir).map_err(err)?, running: state.mega_running.load(Ordering::Relaxed) })
}

#[tauri::command]
fn mega_set_auto(state: State<AppState>, auto: bool) -> CmdResult<()> {
    mg::set_auto(&state.data_dir, auto).map_err(err)
}

#[tauri::command(async)]
fn mega_forget(state: State<'_, AppState>) -> CmdResult<()> {
    if state.mega_running.load(Ordering::Relaxed) {
        return Err("Espera a que termine la copia en MEGA.".into());
    }
    mg::forget(&state.data_dir).map_err(err)
}

#[tauri::command]
fn mega_cancel(state: State<AppState>) {
    state.mega_cancel.store(true, Ordering::SeqCst);
}

#[derive(Clone, Serialize)]
struct MegaDone {
    kind: &'static str,
    quiet: bool,
    upload: Option<mg::UploadReport>,
    restore: Option<mg::RestoreReport>,
    error: Option<String>,
}

/// Sube, cifrado, lo que falte en MEGA. Va en segundo plano y no bloquea el
/// resto de la app. Los originales solo se leen.
#[tauri::command]
fn mega_upload_start(app: AppHandle, state: State<AppState>, quiet: bool) -> CmdResult<()> {
    if state.mega_running.swap(true, Ordering::SeqCst) {
        return Err("La copia en MEGA ya está en marcha.".into());
    }
    state.mega_cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let running = state.mega_running.clone();
    let cancel = state.mega_cancel.clone();
    std::thread::spawn(move || {
        let r = Catalog::open(&paths::catalog_path(&data_dir)).and_then(|cat| {
            mg::upload(&cat, &data_dir, &cancel, &|p| {
                let _ = app.emit("mega-progress", (p, "upload", quiet));
            })
        });
        running.store(false, Ordering::SeqCst);
        let (upload, error) = match r {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let _ = app.emit("mega-done", MegaDone { kind: "upload", quiet, upload, restore: None, error });
    });
    Ok(())
}

#[tauri::command(async)]
fn mega_restore_plan(state: State<'_, AppState>) -> CmdResult<mg::RestorePlan> {
    let cat = Catalog::open(&paths::catalog_path(&state.data_dir)).map_err(err)?;
    mg::restore_plan(&cat, &state.data_dir).map_err(err)
}

/// Descarga y descifra en `dest` (o, en el teléfono, en Imágenes) lo que falte.
#[tauri::command]
fn mega_restore_start(app: AppHandle, state: State<AppState>, dest: Option<String>, all: bool) -> CmdResult<()> {
    let dest = match dest {
        Some(d) => PathBuf::from(d),
        None => state
            .volumes
            .connected()
            .into_iter()
            .find(|v| !v.removable)
            .map(|v| v.mount_root.join("Pictures"))
            .ok_or("No encuentro dónde guardar las fotos.")?,
    };
    if state.mega_running.swap(true, Ordering::SeqCst) {
        return Err("La copia en MEGA ya está en marcha. Espera a que termine.".into());
    }
    state.mega_cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let running = state.mega_running.clone();
    let cancel = state.mega_cancel.clone();
    std::thread::spawn(move || {
        let r = Catalog::open(&paths::catalog_path(&data_dir)).and_then(|cat| {
            mg::restore(&cat, &data_dir, &dest, all, &cancel, &|p| {
                let _ = app.emit("mega-progress", (p, "restore", false));
            })
        });
        running.store(false, Ordering::SeqCst);
        let (restore, error) = match r {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let _ = app.emit("mega-done", MegaDone { kind: "restore", quiet: false, upload: None, restore, error });
    });
    Ok(())
}

// ---------- pasar fotos del teléfono al ordenador ----------

#[derive(Serialize)]
struct ReceiveInfo {
    code: String,
    name: String,
    ips: Vec<String>,
    port: u16,
}

/// Ordenador: empieza a recibir fotos en `dest`. Devuelve el código a escribir en el teléfono.
#[tauri::command]
fn receive_start(app: AppHandle, state: State<AppState>, dest: String) -> CmdResult<ReceiveInfo> {
    let code = fotos_core::transfer::new_code();
    let mut slot = state.receiver.lock().unwrap();
    *slot = None; // cierra uno anterior
    let rx = fotos_core::transfer::start_receiver(PathBuf::from(&dest), code.clone(), move |r| {
        let _ = app.emit("receive-file", r);
    })
    .map_err(|e| format!("No se pudo empezar a recibir: {e}"))?;
    *slot = Some(rx);
    Ok(ReceiveInfo {
        code,
        name: fotos_core::transfer::computer_name(),
        ips: fotos_core::transfer::local_ips(),
        port: fotos_core::transfer::PORT,
    })
}

#[tauri::command]
fn receive_stop(state: State<AppState>) {
    *state.receiver.lock().unwrap() = None;
}

#[tauri::command]
async fn find_computers() -> Vec<fotos_core::transfer::Computer> {
    tauri::async_runtime::spawn_blocking(|| fotos_core::transfer::discover(std::time::Duration::from_secs(3)))
        .await
        .unwrap_or_default()
}

#[tauri::command]
async fn computer_hello(addr: String, code: String) -> CmdResult<String> {
    tauri::async_runtime::spawn_blocking(move || fotos_core::transfer::hello(&addr, &code))
        .await
        .map_err(err)?
}

#[derive(Serialize, Default)]
struct SendPlan {
    to_send: usize,
    bytes: u64,
    already: usize,
}

fn photos_to_send(cat: &Catalog, photo_ids: &[i64]) -> CmdResult<(Vec<(PathBuf, String, Option<String>, u64)>, usize)> {
    let sent = cat.sent_hashes().map_err(err)?;
    let mut all = cat.timeline(None).map_err(err)?;
    if !photo_ids.is_empty() {
        all.retain(|p| photo_ids.contains(&p.id));
    }
    let mut out = Vec::new();
    let mut already = 0;
    for p in all {
        if sent.contains(&p.hash) {
            already += 1;
            continue;
        }
        if let Some(l) = cat.locations(p.id).map_err(err)?.into_iter().find(|l| l.connected) {
            let path = PathBuf::from(&l.full_path);
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            out.push((path, p.hash, p.date, size));
        }
    }
    Ok((out, already))
}

/// Cuántas fotos faltan por pasar al ordenador (de las elegidas o de todas).
#[tauri::command]
fn send_plan(state: State<AppState>, photo_ids: Vec<i64>) -> CmdResult<SendPlan> {
    let (list, already) = photos_to_send(&state.catalog.lock().unwrap(), &photo_ids)?;
    Ok(SendPlan { to_send: list.len(), bytes: list.iter().map(|x| x.3).sum(), already })
}

#[derive(Clone, Serialize)]
struct SendDone {
    sent: usize,
    already: usize,
    failed: Vec<String>,
    cancelled: bool,
    error: Option<String>,
}

/// Teléfono: envía las fotos al ordenador. Copia: nada se borra del teléfono.
#[tauri::command]
fn send_start(app: AppHandle, state: State<AppState>, addr: String, code: String, photo_ids: Vec<i64>) -> CmdResult<()> {
    let (list, _) = photos_to_send(&state.catalog.lock().unwrap(), &photo_ids)?;
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("Espera a que termine la tarea en curso.".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let scanning = state.scanning.clone();
    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let mut done = SendDone { sent: 0, already: 0, failed: vec![], cancelled: false, error: None };
        match Catalog::open(&paths::catalog_path(&data_dir)) {
            Ok(cat) => {
                let total = list.len();
                for (i, (path, hash, date, _)) in list.iter().enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        done.cancelled = true;
                        break;
                    }
                    let _ = app.emit("send-progress", fotos_core::moving::MoveProgress {
                        done: i,
                        total,
                        current: path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                    });
                    match fotos_core::transfer::send_file(&addr, &code, path, hash, date.as_deref()) {
                        Ok(new) => {
                            let _ = cat.mark_sent(hash);
                            if new { done.sent += 1 } else { done.already += 1 }
                        }
                        Err(e) => {
                            // Si el ordenador ya no responde, no seguir intentando una a una.
                            let stop = e.contains("conectar") || e.contains("refused") || e.contains("código");
                            done.failed.push(e);
                            if stop || done.failed.len() >= 5 {
                                done.error = done.failed.last().cloned();
                                break;
                            }
                        }
                    }
                }
            }
            Err(e) => done.error = Some(e.to_string()),
        }
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("send-done", done);
    });
    Ok(())
}

/// Fotos que ya están a salvo en el ordenador (para poder liberar espacio).
#[tauri::command]
fn sent_photo_ids(state: State<AppState>) -> CmdResult<Vec<i64>> {
    let cat = state.catalog.lock().unwrap();
    let sent = cat.sent_hashes().map_err(err)?;
    Ok(cat.timeline(None).map_err(err)?.into_iter().filter(|p| sent.contains(&p.hash)).map(|p| p.id).collect())
}

// ---------- álbumes propios ----------

#[tauri::command]
fn my_albums(state: State<AppState>) -> CmdResult<Vec<(i64, String, Vec<i64>)>> {
    state.catalog.lock().unwrap().my_albums().map_err(err)
}

#[tauri::command]
fn my_album_create(state: State<AppState>, name: String, photo_ids: Vec<i64>) -> CmdResult<i64> {
    let cat = state.catalog.lock().unwrap();
    let id = cat.my_album_create(&name).map_err(err)?;
    cat.my_album_add(id, &photo_ids).map_err(err)?;
    Ok(id)
}

#[tauri::command]
fn my_album_edit(
    state: State<AppState>,
    id: i64,
    name: Option<String>,
    add: Vec<i64>,
    remove: Vec<i64>,
    delete: bool,
) -> CmdResult<()> {
    let cat = state.catalog.lock().unwrap();
    if delete {
        return cat.my_album_delete(id).map_err(err);
    }
    if let Some(n) = name {
        cat.my_album_rename(id, &n).map_err(err)?;
    }
    cat.my_album_add(id, &add).map_err(err)?;
    cat.my_album_remove(id, &remove).map_err(err)
}

// ---------- editar (recortar y mejorar) como copia ----------

/// Bytes de la foto original para el editor (sin tocarla).
#[tauri::command]
fn read_original(state: State<AppState>, photo_id: i64) -> CmdResult<tauri::ipc::Response> {
    let locs = state.catalog.lock().unwrap().locations(photo_id).map_err(err)?;
    let path = locs
        .into_iter()
        .filter(|l| l.connected)
        .map(|l| PathBuf::from(l.full_path))
        .find(|p| p.is_file())
        .ok_or("La foto está en una unidad desconectada.")?;
    Ok(tauri::ipc::Response::new(std::fs::read(path).map_err(err)?))
}

/// Guarda la versión editada como «nombre (editada).jpg» junto a la original
/// y la añade al catálogo. La original no se modifica.
#[tauri::command]
fn save_edited_copy(app: AppHandle, state: State<AppState>, request: tauri::ipc::Request<'_>) -> CmdResult<String> {
    let tauri::ipc::InvokeBody::Raw(jpeg) = request.body() else {
        return Err("Datos no válidos".into());
    };
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return Err("Datos no válidos".into());
    }
    let photo_id: i64 = request
        .headers()
        .get("x-photo-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or("Falta la foto")?;
    let original = {
        let locs = state.catalog.lock().unwrap().locations(photo_id).map_err(err)?;
        locs.into_iter()
            .filter(|l| l.connected)
            .map(|l| PathBuf::from(l.full_path))
            .find(|p| p.is_file())
            .ok_or("La foto está en una unidad desconectada.")?
    };
    let dest = fotos_core::edit::save_copy(&original, jpeg).map_err(err)?;
    if let Some(dir) = dest.parent() {
        let _ = start_scan(app, &state, vec![dir.to_path_buf()], false);
    }
    Ok(dest.to_string_lossy().into_owned())
}

// ---------- documentos, exportar álbum, aviso de espacio ----------

/// Fotos que parecen documentos (tickets, papeles, DNI…). Calcula las que faltan
/// a partir de las miniaturas (rápido; las fotos originales no se leen).
#[tauri::command]
async fn documents(state: State<'_, AppState>) -> CmdResult<Vec<i64>> {
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || -> CmdResult<Vec<i64>> {
        let cat = Catalog::open(&paths::catalog_path(&data_dir)).map_err(err)?;
        for (id, thumb) in cat.photos_without_doc_score().map_err(err)? {
            let score = image::open(&thumb).map(|i| fotos_core::thumbs::document_score(&i)).unwrap_or(0.0);
            cat.set_doc_score(id, score).map_err(err)?;
        }
        cat.document_ids(fotos_core::thumbs::DOC_THRESHOLD).map_err(err)
    })
    .await
    .map_err(err)?
}

// ---------- trabajo pesado en segundo plano ----------

/// «Qué sale en la foto» y «caras» se turnan tanda a tanda: así avanzan las dos
/// a la vez (Personas no espera a que termine lo otro) sin usar el doble de
/// memoria y procesador, que en teléfonos modestos cerraría la app.
static HEAVY_TURN: Mutex<()> = Mutex::new(());

fn heavy_turn() -> std::sync::MutexGuard<'static, ()> {
    HEAVY_TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Ejecuta `f` y, si falla por dentro (por ejemplo, una foto dañada que el
/// lector no sabe abrir), devuelve `None` en vez de parar todo.
fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

fn panic_text(p: Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "fallo interno".into())
}

// ---------- qué sale en la foto (gato, perro, playa…) ----------

#[derive(Clone, Serialize)]
struct ContentStatus {
    done: i64,
    total: i64,
    running: bool,
}

/// Analiza en segundo plano las fotos que aún no se han mirado. Se pausa
/// mientras hay un escaneo u otra tarea en curso.
#[tauri::command]
fn content_start(app: AppHandle, state: State<AppState>) -> CmdResult<()> {
    if state.content_running.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let data_dir = state.data_dir.clone();
    let running = state.content_running.clone();
    let busy = state.scanning.clone();
    std::thread::spawn(move || {
        let work = || -> Result<(), String> {
            let cat = Catalog::open(&paths::catalog_path(&data_dir)).map_err(err)?;
            // Primero las huellas para encontrar fotos parecidas: son rápidas y no
            // dependen del modelo de contenido.
            loop {
                let batch = cat.photos_without_dhash(64).map_err(err)?;
                if batch.is_empty() {
                    break;
                }
                while busy.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                for (id, thumb) in batch {
                    let (d, p) = guarded(|| {
                        image::open(&thumb)
                            .map(|i| (fotos_core::thumbs::dhash(&i), fotos_core::thumbs::phash(&i)))
                            .unwrap_or((0, 0))
                    })
                    .unwrap_or((0, 0));
                    cat.set_hashes(id, d, p).map_err(err)?;
                }
                // Pausa corta: en el móvil no se nota mientras se usa la app.
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let mut tagger: Option<fotos_core::content::Tagger> = None;
            loop {
                while busy.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                let batch = cat.photos_without_content(32).map_err(err)?;
                if batch.is_empty() {
                    break;
                }
                if tagger.is_none() {
                    tagger = Some(fotos_core::content::Tagger::new().map_err(err)?);
                }
                let t = tagger.as_ref().unwrap();
                {
                    let _turn = heavy_turn();
                    for (id, thumb) in batch {
                        let tags = guarded(|| image::open(&thumb).ok().and_then(|img| t.tags(&img).ok()))
                            .flatten()
                            .unwrap_or_default();
                        cat.set_content(id, &tags).map_err(err)?;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
                if let Ok((done, total)) = cat.content_progress() {
                    let _ = app.emit("content-progress", ContentStatus { done, total, running: true });
                }
            }
            Ok(())
        };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|p| Err(panic_text(p)));
        running.store(false, Ordering::SeqCst);
        let _ = app.emit("content-done", r.err());
    });
    Ok(())
}

#[tauri::command]
fn content_status(state: State<AppState>) -> CmdResult<ContentStatus> {
    let (done, total) = state.catalog.lock().unwrap().content_progress().map_err(err)?;
    Ok(ContentStatus { done, total, running: state.content_running.load(Ordering::SeqCst) })
}

#[tauri::command]
fn content_search(state: State<AppState>, labels: Vec<u16>) -> CmdResult<Vec<i64>> {
    let labels: Vec<u16> = labels.into_iter().filter(|l| *l < 1000).take(1000).collect();
    state.catalog.lock().unwrap().photos_with_labels(&labels, 0.2).map_err(err)
}

// ---------- caras ----------

#[derive(Clone, Serialize)]
struct FacesStatus {
    enabled: bool,
    done: i64,
    total: i64,
    running: bool,
    /// Por qué se paró la última búsqueda, si se paró por un problema.
    error: Option<String>,
}

/// Se guarda en el catálogo para que el aviso siga ahí aunque se cierre la app.
const FACES_ERROR: &str = "caras_error";

fn faces_enabled(cat: &Catalog) -> bool {
    cat.meta_get("caras").ok().flatten().as_deref() == Some("1")
}

#[tauri::command]
fn faces_status(state: State<AppState>) -> CmdResult<FacesStatus> {
    let cat = state.catalog.lock().unwrap();
    let (done, total) = cat.faces_progress().map_err(err)?;
    let error = cat.meta_get(FACES_ERROR).ok().flatten();
    Ok(FacesStatus { enabled: faces_enabled(&cat), done, total, running: state.faces_running.load(Ordering::SeqCst), error })
}

/// Activa o desactiva la agrupación por caras. Al desactivarla se borra todo lo
/// que se había guardado de las caras (las fotos no se tocan).
#[tauri::command]
fn faces_enable(app: AppHandle, state: State<AppState>, on: bool) -> CmdResult<()> {
    {
        let cat = state.catalog.lock().unwrap();
        cat.meta_set("caras", if on { Some("1") } else { None }).map_err(err)?;
        let _ = cat.meta_set(FACES_ERROR, None);
        if !on {
            cat.clear_faces().map_err(err)?;
            let _ = std::fs::remove_dir_all(paths::faces_dir(&state.data_dir));
        }
    }
    if on {
        faces_start(app, state)?;
    }
    Ok(())
}

/// Busca caras en segundo plano en las fotos que aún no se han mirado.
#[tauri::command]
fn faces_start(app: AppHandle, state: State<AppState>) -> CmdResult<()> {
    if !faces_enabled(&state.catalog.lock().unwrap()) || state.faces_running.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let data_dir = state.data_dir.clone();
    let running = state.faces_running.clone();
    let busy = state.scanning.clone();
    std::thread::spawn(move || {
        let work = || -> Result<(), String> {
            let cat = Catalog::open(&paths::catalog_path(&data_dir)).map_err(err)?;
            let _ = cat.meta_set(FACES_ERROR, None);
            let faces_dir = paths::faces_dir(&data_dir);
            std::fs::create_dir_all(&faces_dir).map_err(|e| format!("No se pudo crear la carpeta de caras: {e}"))?;
            let mut engine: Option<fotos_core::faces::FaceEngine> = None;
            // Gatos y perros: si su modelo no carga, las caras siguen igual.
            let mut pet_engine: Option<Option<fotos_core::pets::PetEngine>> = None;
            loop {
                // Mientras se añaden fotos, se espera (el escaneo va primero).
                while busy.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                if !faces_enabled(&cat) {
                    break;
                }
                let batch = cat.photos_to_look(8).map_err(err)?;
                if batch.is_empty() {
                    break;
                }
                if engine.is_none() {
                    let e = guarded(fotos_core::faces::FaceEngine::new)
                        .unwrap_or_else(|| Err(fotos_core::Error::Other("fallo interno al cargar el modelo".into())))
                        .map_err(|e| format!("Este teléfono no ha podido preparar el reconocimiento de caras ({e})."))?;
                    engine = Some(e);
                }
                if pet_engine.is_none() && batch.iter().any(|b| b.4) {
                    pet_engine = Some(guarded(fotos_core::pets::PetEngine::new).and_then(|r| r.ok()));
                }
                let e = engine.as_ref().unwrap();
                let pe = pet_engine.as_ref().and_then(|p| p.as_ref());
                // Se recarga en cada tanda por si mientras tanto se juntaron personas.
                let mut clusters = fotos_core::faces::Clusterer::load(&cat).map_err(err)?;
                let mut pet_clusters = fotos_core::faces::Clusterer::load_pets(&cat).map_err(err)?;
                {
                    let _turn = heavy_turn();
                    for (id, path, thumb, need_faces, need_pets) in batch {
                        // Una foto dañada o rara no debe parar la búsqueda: se salta
                        // (queda mirada, sin caras) y se sigue con la siguiente.
                        let img = guarded(|| {
                            path.as_deref()
                                .and_then(|p| fotos_core::faces::open_for_faces(std::path::Path::new(p)))
                                .or_else(|| image::open(&thumb).ok())
                        })
                        .flatten();
                        if need_faces {
                            let faces = guarded(|| img.as_ref().and_then(|i| e.faces(i).ok()).unwrap_or_default()).unwrap_or_default();
                            let rows: Vec<_> = faces.iter().map(|f| (f.bbox, f.score, f.embedding.clone())).collect();
                            let ids = cat.add_faces(id, &rows).map_err(err)?;
                            for (fid, f) in ids.into_iter().zip(&faces) {
                                let _ = f.crop.save_with_format(faces_dir.join(format!("{fid}.jpg")), image::ImageFormat::Jpeg);
                                clusters.assign(&cat, fid, &f.embedding).map_err(err)?;
                            }
                        }
                        if need_pets {
                            let pets = guarded(|| match (pe, img.as_ref()) {
                                (Some(pe), Some(i)) => pe.pets(i).unwrap_or_default(),
                                _ => Vec::new(),
                            })
                            .unwrap_or_default();
                            let rows: Vec<_> = pets.iter().map(|p| (p.kind, p.bbox, p.score, p.embedding.clone())).collect();
                            let ids = cat.add_pets(id, &rows).map_err(err)?;
                            for (fid, p) in ids.into_iter().zip(&pets) {
                                let _ = p.crop.save_with_format(faces_dir.join(format!("{fid}.jpg")), image::ImageFormat::Jpeg);
                                pet_clusters.assign_kind(&cat, fid, &p.embedding, p.kind).map_err(err)?;
                            }
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
                if let Ok((done, total)) = cat.faces_progress() {
                    let _ = app.emit("faces-progress", FacesStatus { enabled: true, done, total, running: true, error: None });
                }
            }
            Ok(())
        };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|p| Err(panic_text(p)));
        if let Err(msg) = &r {
            if let Ok(cat) = Catalog::open(&paths::catalog_path(&data_dir)) {
                let _ = cat.meta_set(FACES_ERROR, Some(msg));
            }
        }
        running.store(false, Ordering::SeqCst);
        let _ = app.emit("faces-done", r.err());
    });
    Ok(())
}

#[derive(Serialize)]
struct PersonOut {
    id: i64,
    name: Option<String>,
    hidden: bool,
    /// 0 persona, 1 gato, 2 perro.
    kind: u8,
    cover: String,
    cover_thumb: Option<String>,
    photo_ids: Vec<i64>,
}

/// Personas con al menos 2 fotos (o con nombre).
#[tauri::command]
fn persons(state: State<AppState>) -> CmdResult<Vec<PersonOut>> {
    let dir = paths::faces_dir(&state.data_dir);
    let mut out: Vec<PersonOut> = state
        .catalog
        .lock()
        .unwrap()
        .persons()
        .map_err(err)?
        .into_iter()
        .filter(|p| p.photo_ids.len() >= 2 || p.name.is_some())
        .map(|p| PersonOut {
            id: p.id,
            name: p.name,
            hidden: p.hidden,
            kind: p.kind,
            cover: dir.join(format!("{}.jpg", p.cover_face)).to_string_lossy().into_owned(),
            cover_thumb: p.cover_thumb,
            photo_ids: p.photo_ids,
        })
        .collect();
    out.sort_by(|a, b| b.name.is_some().cmp(&a.name.is_some()).then(b.photo_ids.len().cmp(&a.photo_ids.len())));
    Ok(out)
}

#[tauri::command]
fn person_rename(state: State<AppState>, id: i64, name: Option<String>) -> CmdResult<()> {
    let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
    state.catalog.lock().unwrap().rename_person(id, name.as_deref()).map_err(err)
}

#[tauri::command]
fn person_hide(state: State<AppState>, id: i64, hidden: bool) -> CmdResult<()> {
    state.catalog.lock().unwrap().hide_person(id, hidden).map_err(err)
}

#[tauri::command]
fn person_merge(state: State<AppState>, into: i64, from: i64) -> CmdResult<()> {
    state.catalog.lock().unwrap().merge_persons(into, from).map_err(err)
}

#[tauri::command]
fn person_add_photos(state: State<AppState>, to: i64, from: Option<i64>, photo_ids: Vec<i64>) -> CmdResult<()> {
    state.catalog.lock().unwrap().add_photos_to_person(to, from, &photo_ids).map_err(err)
}

/// Persona nueva (con nombre) para pasarle fotos.
#[tauri::command]
fn person_create(state: State<AppState>, name: String, kind: Option<u8>) -> CmdResult<i64> {
    let cat = state.catalog.lock().unwrap();
    let id = cat.new_person_kind(kind.unwrap_or(0).min(2)).map_err(err)?;
    let name = name.trim();
    cat.rename_person(id, if name.is_empty() { None } else { Some(name) }).map_err(err)?;
    Ok(id)
}

#[tauri::command]
fn person_remove_photo(state: State<AppState>, id: i64, photo_id: i64) -> CmdResult<()> {
    state.catalog.lock().unwrap().remove_photo_from_person(id, photo_id).map_err(err)
}

#[derive(Clone, Serialize)]
struct ExportDone {
    copied: usize,
    failed: usize,
    folder: String,
    error: Option<String>,
}

/// Copia las fotos (p. ej. de un álbum) a una carpeta nueva dentro de `dest`.
#[tauri::command]
fn export_start(app: AppHandle, state: State<AppState>, photo_ids: Vec<i64>, dest: String, name: String) -> CmdResult<()> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("Espera a que termine la tarea en curso.".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let scanning = state.scanning.clone();
    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let done = match Catalog::open(&paths::catalog_path(&data_dir)).map_err(err).and_then(|cat| {
            fotos_core::backup::export_photos(&cat, &photo_ids, Path::new(&dest), &name, &cancel, |p| {
                let _ = app.emit("backup-progress", p);
            })
            .map_err(err)
        }) {
            Ok((c, f, folder)) => ExportDone { copied: c, failed: f.len(), folder, error: None },
            Err(e) => ExportDone { copied: 0, failed: 0, folder: String::new(), error: Some(e) },
        };
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("export-done", done);
    });
    Ok(())
}

#[derive(Serialize)]
struct LowSpace {
    label: String,
    free: u64,
}

/// Unidades conectadas con poco espacio libre (menos de 2 GB o del 8 %).
#[tauri::command]
fn low_space(state: State<AppState>) -> Vec<LowSpace> {
    state
        .volumes
        .connected()
        .into_iter()
        .filter_map(|v| {
            let free = fotos_core::space::available(&v.mount_root)?;
            let total = fotos_core::space::total(&v.mount_root).unwrap_or(0);
            let low = free < 2 * 1024 * 1024 * 1024 || (total > 0 && free * 100 < total * 8);
            low.then_some(LowSpace { label: v.label, free })
        })
        .collect()
}

// ---------- comprimir a ZIP ----------

#[derive(Clone, Serialize)]
struct ZipDone {
    report: Option<fotos_core::zipper::ZipReport>,
    error: Option<String>,
}

#[tauri::command]
fn zip_start(app: AppHandle, state: State<AppState>, photo_ids: Vec<i64>, dest: String) -> CmdResult<()> {
    if !dest.to_lowercase().ends_with(".zip") {
        return Err("El archivo debe terminar en .zip".into());
    }
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("Espera a que termine la tarea en curso.".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let scanning = state.scanning.clone();
    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let done = match Catalog::open(&paths::catalog_path(&data_dir)) {
            Ok(cat) => match fotos_core::zipper::zip_photos(&cat, &photo_ids, Path::new(&dest), &cancel, |d, t, c| {
                let _ = app.emit("zip-progress", fotos_core::moving::MoveProgress { done: d, total: t, current: c.to_string() });
            }) {
                Ok(r) => ZipDone { report: Some(r), error: None },
                Err(e) => ZipDone { report: None, error: Some(e.to_string()) },
            },
            Err(e) => ZipDone { report: None, error: Some(e.to_string()) },
        };
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("zip-done", done);
    });
    Ok(())
}

// ---------- carpeta privada ----------

#[derive(Serialize)]
struct PrivateStatus {
    has_pin: bool,
    open: bool,
}

#[tauri::command]
fn private_status(state: State<AppState>) -> CmdResult<PrivateStatus> {
    Ok(PrivateStatus {
        has_pin: fotos_core::private::has_pin(&state.catalog.lock().unwrap()).map_err(err)?,
        open: state.private_open.load(Ordering::SeqCst),
    })
}

#[tauri::command]
async fn private_set_pin(state: State<'_, AppState>, current: Option<String>, pin: String) -> CmdResult<()> {
    fotos_core::private::set_pin(&state.catalog.lock().unwrap(), current.as_deref(), &pin)?;
    state.private_open.store(true, Ordering::SeqCst);
    Ok(())
}

/// Abre la carpeta privada. Los fallos y la espera se guardan en el catálogo
/// (siguen aunque se cierre la app).
#[tauri::command]
async fn private_unlock(state: State<'_, AppState>, pin: String) -> CmdResult<bool> {
    let ok = fotos_core::private::unlock(&state.catalog.lock().unwrap(), &pin)?;
    if ok {
        state.private_open.store(true, Ordering::SeqCst);
    }
    Ok(ok)
}

#[tauri::command]
fn private_lock(state: State<AppState>) {
    state.private_open.store(false, Ordering::SeqCst);
}

#[tauri::command]
fn private_timeline(state: State<AppState>) -> CmdResult<Vec<PhotoRow>> {
    if !state.private_open.load(Ordering::SeqCst) {
        return Err("La carpeta privada está cerrada.".into());
    }
    state.catalog.lock().unwrap().private_timeline().map_err(err)
}

/// Mete o saca fotos de la carpeta privada (solo cambia el catálogo).
#[tauri::command]
fn set_private(state: State<AppState>, photo_ids: Vec<i64>, private: bool) -> CmdResult<()> {
    let cat = state.catalog.lock().unwrap();
    if !fotos_core::private::has_pin(&cat).map_err(err)? {
        return Err("Primero crea un PIN para la carpeta privada.".into());
    }
    if !private && !state.private_open.load(Ordering::SeqCst) {
        return Err("La carpeta privada está cerrada.".into());
    }
    cat.set_private(&photo_ids, private).map_err(err)
}

#[tauri::command]
fn version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // En Windows: %LOCALAPPDATA%\AppFotos (como siempre). En el móvil:
            // la carpeta privada de la app.
            let data_dir = if cfg!(mobile) {
                app.path().app_data_dir()?
            } else {
                paths::data_dir()
            };
            std::fs::create_dir_all(&data_dir)?;
            // Icono de la ventana (barra de tareas): la espiral verde, puesto a mano
            // para no depender de lo que Windows tenga guardado.
            #[cfg(desktop)]
            if let Ok(img) = image::load_from_memory(include_bytes!("../icons/icon.png")) {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                let icon = tauri::image::Image::new_owned(rgba.into_raw(), w, h);
                for win in app.webview_windows().values() {
                    let _ = win.set_icon(icon.clone());
                }
            }
            let catalog = Catalog::open(&paths::catalog_path(&data_dir))?;
            // Lo que lleva más de 30 días en la papelera se borra ya.
            let _ = fotos_core::delete::app_trash::purge(&catalog, None, Some(fotos_core::delete::TRASH_DAYS));
            app.manage(AppState {
                data_dir,
                catalog: Mutex::new(catalog),
                volumes: Arc::new(SystemVolumes),
                scanning: Arc::new(AtomicBool::new(false)),
                quiet_scan: Arc::new(AtomicBool::new(false)),
                cancel: Arc::new(AtomicBool::new(false)),
                private_open: AtomicBool::new(false),
                receiver: Mutex::new(None),
                content_running: Arc::new(AtomicBool::new(false)),
                faces_running: Arc::new(AtomicBool::new(false)),
                tg_running: Arc::new(AtomicBool::new(false)),
                tg_cancel: Arc::new(AtomicBool::new(false)),
                mega_running: Arc::new(AtomicBool::new(false)),
                mega_cancel: Arc::new(AtomicBool::new(false)),
                auto_again: Arc::new(AtomicBool::new(false)),
                pending_dirs: Arc::new(Mutex::new(Vec::new())),
                watch: watch::Watch::default(),
            });
            // Vigilar las carpetas añadidas: una foto nueva sale en segundos.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(4));
                watch::refresh(&handle);
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            content_start,
            content_status,
            faces_enable,
            faces_start,
            faces_status,
            persons,
            person_rename,
            person_hide,
            person_merge,
            person_remove_photo,
            person_add_photos,
            person_create,
            content_search,
            similar,
            similar_ok,
            overview,
            timeline,
            locations,
            set_date,
            check_drives,
            add_folder,
            rescan_volume,
            auto_scan,
            cancel_scan,
            reveal,
            original_path,
            review,
            mark_review_ok,
            set_rotation,
            delete_preview,
            delete_items,
            remove_volume,
            places,
            rename_album,
            merge_albums,
            split_album,
            answer_suggestion,
            folders,
            timeline_folders,
            folder_file_ids,
            platform,
            storage_roots,
            set_favorite,
            trash_list,
            trash_restore,
            trash_purge,
            space,
            move_plan,
            move_start,
            version,
            save_video_thumb,
            preview_path,
            takeout_extract,
            add_folders,
            private_status,
            private_set_pin,
            private_unlock,
            private_lock,
            private_timeline,
            set_private,
            backup_plan,
            backup_start,
            backup_auto_list,
            backup_auto_set,
            backup_auto_remove,
            backup_auto_due,
            set_fullscreen,
            tg_check_token,
            tg_find_chat,
            tg_setup,
            tg_status,
            tg_set_auto,
            tg_forget,
            tg_cancel,
            tg_upload_start,
            tg_restore_plan,
            tg_restore_start,
            mega_login,
            mega_setup,
            mega_status,
            mega_set_auto,
            mega_forget,
            mega_cancel,
            mega_upload_start,
            mega_restore_plan,
            mega_restore_start,
            receive_start,
            receive_stop,
            find_computers,
            computer_hello,
            send_plan,
            send_start,
            sent_photo_ids,
            my_albums,
            my_album_create,
            my_album_edit,
            read_original,
            save_edited_copy,
            zip_start,
            documents,
            export_start,
            low_space,
        ])
        .run(tauri::generate_context!())
        .expect("error al iniciar App Fotos");
}
