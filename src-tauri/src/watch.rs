//! Aviso del sistema cuando aparece una foto en las carpetas añadidas.
//!
//! En el ordenador se vigilan las carpetas añadidas enteras (Windows avisa
//! de cualquier cambio dentro). En el móvil, solo las carpetas donde llegan
//! las fotos nuevas (cámara, capturas, WhatsApp…), para no gastar. Cuando
//! llega un aviso, se espera a que la carpeta deje de cambiar dos segundos y
//! se añaden solo los archivos nuevos de esa carpeta. Solo se lee: los
//! originales no se tocan.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use notify::event::{AccessKind, AccessMode, EventKind, ModifyKind};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tauri::{AppHandle, Manager};

use super::AppState;

#[derive(Default)]
pub struct Watch {
    /// Lo que se vigila ahora (carpeta, con subcarpetas o no) y el vigilante.
    inner: Mutex<Option<(Vec<(PathBuf, bool)>, RecommendedWatcher)>>,
}

/// Qué vigilar: en el móvil, las carpetas habituales de fotos nuevas; en el
/// ordenador, las carpetas añadidas con todo lo que tienen dentro.
fn targets(app: &AppHandle) -> Vec<(PathBuf, bool)> {
    let st = app.state::<AppState>();
    let Ok(tops) = super::source_tops(&st) else { return vec![] };
    if cfg!(target_os = "android") {
        let cat = st.catalog.lock().unwrap();
        let mut out: Vec<(PathBuf, bool)> = Vec::new();
        for t in &tops {
            for d in fotos_core::scanner::hot_dirs(&cat, st.volumes.as_ref(), t) {
                if !out.iter().any(|(p, _)| p == &d) {
                    out.push((d, false));
                }
            }
        }
        out
    } else {
        tops.into_iter().map(|t| (t, true)).collect()
    }
}

fn interesting(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Modify(ModifyKind::Name(_))
            | EventKind::Modify(ModifyKind::Data(_))
            | EventKind::Modify(ModifyKind::Any)
            | EventKind::Access(AccessKind::Close(AccessMode::Write))
    )
}

/// Vuelve a mirar qué carpetas vigilar (si no ha cambiado nada, no hace nada).
pub fn refresh(app: &AppHandle) {
    let wanted = targets(app);
    let st = app.state::<AppState>();
    let mut guard = st.watch.inner.lock().unwrap();
    if guard.as_ref().is_some_and(|(t, _)| *t == wanted) {
        return;
    }
    // Al soltar el vigilante anterior, su hilo de espera también termina.
    *guard = None;
    if wanted.is_empty() {
        return;
    }
    let (tx, rx) = mpsc::channel::<PathBuf>();
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        if !interesting(&ev.kind) {
            return;
        }
        for p in ev.paths {
            if fotos_core::metadata::media_kind(&p).is_some() {
                if let Some(d) = p.parent() {
                    let _ = tx.send(d.to_path_buf());
                }
            }
        }
    });
    let Ok(mut watcher) = watcher else { return };
    let mut ok = Vec::new();
    for (p, rec) in &wanted {
        let mode = if *rec { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
        if watcher.watch(p, mode).is_ok() {
            ok.push(p.clone());
        }
    }
    if ok.is_empty() {
        return;
    }
    let app2 = app.clone();
    let data_dir = st.data_dir.clone();
    std::thread::spawn(move || wait_and_scan(app2, rx, ok, data_dir));
    *guard = Some((wanted, watcher));
}

fn wait_and_scan(app: AppHandle, rx: mpsc::Receiver<PathBuf>, roots: Vec<PathBuf>, data_dir: PathBuf) {
    // Termina cuando se suelta el vigilante (deja de haber quien mande).
    while let Ok(first) = rx.recv() {
        let mut dirs: HashSet<PathBuf> = HashSet::new();
        dirs.insert(first);
        // Esperar a que deje de cambiar (la cámara o una copia que aún escribe).
        loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(d) => {
                    dirs.insert(d);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
        let list: Vec<PathBuf> = dirs.into_iter().filter(|d| !d.starts_with(&data_dir) && wanted_dir(&roots, d)).collect();
        if !list.is_empty() {
            let st = app.state::<AppState>();
            super::start_dirs_scan(app.clone(), &st, list);
        }
    }
}

/// (Las miniaturas de la propia app no cuentan: si alguien añade el disco
/// entero, cada miniatura nueva avisaría de otra «foto».)
/// Dentro de lo vigilado y no en una carpeta oculta o del sistema (papelera,
/// miniaturas de otras apps, las copias de la propia app…).
fn wanted_dir(roots: &[PathBuf], dir: &Path) -> bool {
    roots.iter().any(|r| {
        dir.strip_prefix(r)
            .is_ok_and(|rel| !fotos_core::scanner::is_hidden_or_system(rel))
    })
}
