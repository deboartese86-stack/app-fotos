//! Mover fotos entre memoria interna y tarjeta SD (o cualquier par de unidades).

use std::path::Path;
use std::sync::atomic::AtomicBool;

use fotos_core::catalog::Catalog;
use fotos_core::moving;
use fotos_core::scanner::{scan, ScanOptions};
use fotos_core::volume::FakeVolumes;

fn jpeg(seed: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(30, 20, |x, y| image::Rgb([(x as u8) ^ seed, (y as u8).wrapping_add(seed), seed]));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out).encode_image(&img).unwrap();
    out
}

fn put(p: &Path, b: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b).unwrap();
}

#[test]
fn mover_de_memoria_interna_a_tarjeta_sin_perder_nada() {
    let t = tempfile::tempdir().unwrap();
    let internal = t.path().join("emulated/0");
    let sd = t.path().join("1A2B-3C4D");
    put(&internal.join("DCIM/Camera/a.jpg"), &jpeg(1));
    put(&internal.join("DCIM/Camera/b.jpg"), &jpeg(2));
    put(&internal.join("WhatsApp/Media/c.jpg"), &jpeg(3));
    // En la tarjeta ya hay una copia idéntica de b.jpg y otra foto distinta llamada a.jpg.
    put(&sd.join("DCIM/Camera/b.jpg"), &jpeg(2));
    put(&sd.join("DCIM/Camera/a.jpg"), &jpeg(9));
    std::fs::create_dir_all(&sd).unwrap();

    let vols = FakeVolumes::new();
    vols.connect("ANDROID-INTERNAL", "Memoria interna", &internal, false);
    vols.connect("ANDROID-SD-1A2B-3C4D", "Tarjeta SD", &sd, true);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &internal, &opts, &no, |_| {}).unwrap();
    scan(&cat, &vols, &sd, &opts, &no, |_| {}).unwrap();
    let photos_before = cat.timeline(None).unwrap().len();

    let a_mtime = std::fs::metadata(internal.join("DCIM/Camera/a.jpg")).unwrap().modified().unwrap();
    let vid_int = cat.volume_by_key("ANDROID-INTERNAL").unwrap().unwrap();
    let vid_sd = cat.volume_by_key("ANDROID-SD-1A2B-3C4D").unwrap().unwrap();

    // Mover todo lo de la memoria interna a la tarjeta.
    let files: Vec<i64> = cat
        .timeline(None)
        .unwrap()
        .iter()
        .flat_map(|p| cat.locations(p.id).unwrap())
        .filter(|l| l.full_path.starts_with(&*internal.to_string_lossy()))
        .map(|l| l.file_id)
        .collect();
    assert_eq!(files.len(), 3);
    let plan = moving::plan(&cat, &files, vid_sd, &moving::Layout::Same).unwrap();
    assert_eq!(plan.files, 3);
    assert!(plan.fits);

    let rep = moving::move_files(&cat, &files, vid_sd, &moving::Layout::Same, &no, |_| {}).unwrap();
    assert_eq!((rep.moved, rep.merged, rep.failed.len()), (2, 1, 0), "{rep:?}");

    // Ya no están en la memoria interna; sí en la tarjeta, idénticas y con su fecha.
    for f in ["DCIM/Camera/a.jpg", "DCIM/Camera/b.jpg", "WhatsApp/Media/c.jpg"] {
        assert!(!internal.join(f).exists(), "{f} sigue en la memoria interna");
    }
    assert_eq!(std::fs::read(sd.join("WhatsApp/Media/c.jpg")).unwrap(), jpeg(3));
    // La a.jpg distinta que ya había en la tarjeta no se pisa.
    assert_eq!(std::fs::read(sd.join("DCIM/Camera/a.jpg")).unwrap(), jpeg(9));
    assert_eq!(std::fs::read(sd.join("DCIM/Camera/a (1).jpg")).unwrap(), jpeg(1));
    assert_eq!(std::fs::metadata(sd.join("DCIM/Camera/a (1).jpg")).unwrap().modified().unwrap(), a_mtime);
    assert!(!std::fs::read_dir(sd.join("DCIM/Camera")).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("tmp")));

    // El catálogo apunta a la tarjeta y no hay duplicados ni fotos perdidas.
    assert_eq!(cat.timeline(None).unwrap().len(), photos_before);
    assert!(cat.timeline(Some(vid_int)).unwrap().is_empty());
    assert_eq!(cat.timeline(Some(vid_sd)).unwrap().len(), photos_before);

    // Volver a escanear ambas unidades no cambia nada.
    let r1 = scan(&cat, &vols, &internal, &opts, &no, |_| {}).unwrap();
    let r2 = scan(&cat, &vols, &sd, &opts, &no, |_| {}).unwrap();
    assert_eq!((r1.added, r1.duplicates, r2.added, r2.duplicates), (0, 0, 0, 0), "{r1:?} {r2:?}");
    assert_eq!(cat.timeline(None).unwrap().len(), photos_before);
    assert!(cat.review_duplicates().unwrap().is_empty());
}

#[test]
fn no_mueve_si_no_cabe() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("A");
    let b = t.path().join("B");
    put(&a.join("x.jpg"), &jpeg(1));
    std::fs::create_dir_all(&b).unwrap();
    let vols = FakeVolumes::new();
    vols.connect("A", "A", &a, false);
    vols.connect("B", "B", &b, true);
    let cat = Catalog::open(&t.path().join("c.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("m") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &a, &opts, &no, |_| {}).unwrap();
    // Registrar B como unidad (vacía).
    cat.upsert_volume(&fotos_core::VolumeInfo { key: "B".into(), label: "B".into(), mount_root: b.clone(), removable: true }).unwrap();
    let p = cat.timeline(None).unwrap()[0].id;
    let fid = cat.locations(p).unwrap()[0].file_id;
    let vid_b = cat.volume_by_key("B").unwrap().unwrap();
    let plan = moving::plan(&cat, &[fid], vid_b, &moving::Layout::Same).unwrap();
    assert!(plan.dest_free.is_some());
    assert_eq!(plan.files, 1);
}

#[test]
fn mover_a_una_carpeta_elegida_y_por_fecha() {
    let t = tempfile::tempdir().unwrap();
    let internal = t.path().join("emulated/0");
    let sd = t.path().join("SD");
    put(&internal.join("DCIM/Camera/a.jpg"), &jpeg(11));
    put(&internal.join("WhatsApp/b.jpg"), &jpeg(12));
    std::fs::create_dir_all(&sd).unwrap();
    let vols = FakeVolumes::new();
    vols.connect("ANDROID-INTERNAL", "Memoria interna", &internal, false);
    vols.connect("ANDROID-SD-X", "Tarjeta SD", &sd, true);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &internal, &opts, &no, |_| {}).unwrap();
    scan(&cat, &vols, &sd, &opts, &no, |_| {}).unwrap();
    let vid_int = cat.volume_by_key("ANDROID-INTERNAL").unwrap().unwrap();
    let vid_sd = cat.volume_by_key("ANDROID-SD-X").unwrap().unwrap();
    let files: Vec<i64> = cat.timeline(None).unwrap().iter().flat_map(|p| cat.locations(p.id).unwrap()).map(|l| l.file_id).collect();
    assert_eq!(files.len(), 2);

    // 1) Dentro de la misma memoria, a una carpeta nueva (con un nombre «peligroso» que se limpia).
    let lay = moving::Layout::Folder { path: "Pictures/../Viaje: Canarias".into() };
    let plan = moving::plan(&cat, &files, vid_int, &lay).unwrap();
    assert_eq!(plan.files, 2);
    let rep = moving::move_files(&cat, &files, vid_int, &lay, &no, |_| {}).unwrap();
    assert_eq!(rep.moved, 2, "{:?}", rep.failed);
    assert!(internal.join("Pictures/Viaje Canarias/a.jpg").exists());
    assert!(internal.join("Pictures/Viaje Canarias/b.jpg").exists());
    assert!(!internal.join("DCIM/Camera/a.jpg").exists());
    // Repetir no hace nada: ya están ahí.
    let plan = moving::plan(&cat, &files, vid_int, &lay).unwrap();
    assert_eq!((plan.files, plan.already_there), (0, 2));

    // 2) A la tarjeta, ordenadas por año y mes.
    let months: Vec<String> = (1..=12).map(|m| format!("{m:02} mes")).collect();
    let lay = moving::Layout::Bydate { base: "Fotos ordenadas".into(), months };
    let rep = moving::move_files(&cat, &files, vid_sd, &lay, &no, |_| {}).unwrap();
    assert_eq!(rep.moved, 2, "{:?}", rep.failed);
    let mut found = Vec::new();
    for e in walk(&sd.join("Fotos ordenadas")) { found.push(e); }
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(cat.timeline(None).unwrap().len(), 2);
    assert_eq!(moving::clean_rel("../a/./b<>/ c. "), "a/b/c");
}

fn walk(p: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() { out.extend(walk(&path)); } else { out.push(path.to_string_lossy().into_owned()); }
        }
    }
    out
}
