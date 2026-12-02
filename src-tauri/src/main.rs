// Sin ventana de consola en Windows (versión final).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fotos_core::catalog::{Catalog, Location, PhotoRow, VolumeRow};
use fotos_core::scanner::{scan, ScanOptions, ScanReport};
use fotos_core::volume::{SystemVolumes, VolumeInfo, VolumeResolver};
use fotos_core::paths;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

struct AppState {
    data_dir: PathBuf,
    catalog: Mutex<Catalog>,
    volumes: Arc<SystemVolumes>,
    scanning: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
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
        scanning: state.scanning.load(Ordering::Relaxed),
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
}

fn start_scan(app: AppHandle, state: &AppState, folders: Vec<PathBuf>) -> CmdResult<()> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("Ya hay un escaneo en curso.".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    let data_dir = state.data_dir.clone();
    let volumes = state.volumes.clone();
    let scanning = state.scanning.clone();
    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let mut done = ScanDone { reports: vec![], error: None };
        // Conexión propia para no bloquear la interfaz durante el escaneo.
        match Catalog::open(&paths::catalog_path(&data_dir)) {
            Ok(cat) => {
                let opts = ScanOptions { thumbs_dir: paths::thumbs_dir(&data_dir) };
                for folder in folders {
                    let r = scan(&cat, volumes.as_ref(), &folder, &opts, &cancel, |p| {
                        let _ = app.emit("scan-progress", p);
                    });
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
        scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("scan-done", done);
    });
    Ok(())
}

/// Añade una carpeta o unidad completa y la escanea.
#[tauri::command]
fn add_folder(app: AppHandle, state: State<AppState>, path: String) -> CmdResult<()> {
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err(format!("No se encuentra la carpeta {path}"));
    }
    start_scan(app, &state, vec![p])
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
    start_scan(app, &state, folders)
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

fn main() {
    let data_dir = paths::data_dir();
    let catalog = Catalog::open(&paths::catalog_path(&data_dir))
        .expect("no se pudo abrir el catálogo en la carpeta de datos del usuario");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            data_dir,
            catalog: Mutex::new(catalog),
            volumes: Arc::new(SystemVolumes),
            scanning: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
        })
        .invoke_handler(tauri::generate_handler![
            overview,
            timeline,
            locations,
            set_date,
            check_drives,
            add_folder,
            rescan_volume,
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
        ])
        .run(tauri::generate_context!())
        .expect("error al iniciar App Fotos");
}
