//! Copia de seguridad incremental: copia una vez cada foto, sin tocar originales.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use fotos_core::backup;
use fotos_core::catalog::Catalog;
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

fn files_under(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = walkdir::WalkDir::new(p)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.path().strip_prefix(p).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    v.sort();
    v
}

#[test]
fn copia_incremental_sin_duplicados() {
    let t = tempfile::tempdir().unwrap();
    let pc = t.path().join("pc");
    let usb = t.path().join("usb");
    std::fs::create_dir_all(&usb).unwrap();
    // IMG-20250812-WA0001: fecha por el nombre (12 agosto 2025)
    put(&pc.join("WhatsApp/IMG-20250812-WA0001.jpg"), &jpeg(1));
    put(&pc.join("Copias/IMG-20250812-WA0001.jpg"), &jpeg(1)); // misma foto en otro sitio
    put(&pc.join("Camara/IMG_20240105_101010.jpg"), &jpeg(2));

    let vols = FakeVolumes::new();
    vols.connect("PC", "PC", &pc, false);
    vols.connect("USB", "USB", &usb, true);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &pc, &opts, &no, |_| {}).unwrap();
    let before = files_under(&pc);

    let plan = backup::plan(&cat, &usb).unwrap();
    assert_eq!(plan.to_copy, 2);
    let rep = backup::run(&cat, &usb, &no, |_| {}).unwrap();
    assert_eq!(rep.copied, 2);
    let copied = files_under(&usb.join(backup::DIR));
    assert!(copied.contains(&"2025/08 agosto/IMG-20250812-WA0001.jpg".to_string()), "{copied:?}");
    assert!(copied.contains(&"2024/01 enero/IMG_20240105_101010.jpg".to_string()), "{copied:?}");
    assert_eq!(std::fs::read(usb.join(backup::DIR).join("2025/08 agosto/IMG-20250812-WA0001.jpg")).unwrap(), jpeg(1));
    // Originales intactos.
    assert_eq!(files_under(&pc), before);

    // Segunda vez: nada que copiar. Con una foto nueva: solo esa.
    assert_eq!(backup::plan(&cat, &usb).unwrap().to_copy, 0);
    put(&pc.join("Camara/IMG_20240106_101010.jpg"), &jpeg(3));
    scan(&cat, &vols, &pc, &opts, &no, |_| {}).unwrap();
    assert_eq!(backup::plan(&cat, &usb).unwrap().to_copy, 1);
    assert_eq!(backup::run(&cat, &usb, &no, |_| {}).unwrap().copied, 1);
    assert_eq!(files_under(&usb.join(backup::DIR)).len(), 4); // 3 fotos + la lista
}

/// Si alguien borra una foto de la copia, la siguiente vez se vuelve a copiar.
#[test]
fn copia_repone_lo_borrado_del_pendrive() {
    let t = tempfile::tempdir().unwrap();
    let pc = t.path().join("pc");
    let usb = t.path().join("usb");
    std::fs::create_dir_all(&usb).unwrap();
    put(&pc.join("Camara/IMG_20240105_101010.jpg"), &jpeg(2));
    put(&pc.join("Camara/IMG_20240106_101010.jpg"), &jpeg(3));
    let vols = FakeVolumes::new();
    vols.connect("PC", "PC", &pc, false);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &pc, &opts, &no, |_| {}).unwrap();
    assert_eq!(backup::run(&cat, &usb, &no, |_| {}).unwrap().copied, 2);
    std::fs::remove_file(usb.join(backup::DIR).join("2024/01 enero/IMG_20240105_101010.jpg")).unwrap();
    let plan = backup::plan(&cat, &usb).unwrap();
    assert_eq!((plan.to_copy, plan.already), (1, 1));
    assert_eq!(backup::run(&cat, &usb, &no, |_| {}).unwrap().copied, 1);
    assert_eq!(std::fs::read(usb.join(backup::DIR).join("2024/01 enero/IMG_20240105_101010.jpg")).unwrap(), jpeg(2));
    assert_eq!(backup::plan(&cat, &usb).unwrap().to_copy, 0);
}

/// Copia automática: el destino se recuerda por la unidad (no por la letra) y
/// al reconectar el pendrive con otra letra se encuentra su carpeta.
#[test]
fn copia_automatica_reconoce_el_pendrive_con_otra_letra() {
    use fotos_core::volume::VolumeResolver;
    let t = tempfile::tempdir().unwrap();
    let pc = t.path().join("pc");
    let e = t.path().join("E");
    let f = t.path().join("F");
    std::fs::create_dir_all(e.join("Copias/Fotos")).unwrap();
    put(&pc.join("Camara/IMG_20240105_101010.jpg"), &jpeg(2));
    let vols = FakeVolumes::new();
    vols.connect("PC", "PC", &pc, false);
    vols.connect("USB-1234", "PENDRIVE", &e, true);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &pc, &opts, &no, |_| {}).unwrap();

    let dest = e.join("Copias/Fotos");
    let vol = vols.resolve(&dest).unwrap();
    backup::set_auto(&cat, &vol, &dest, true).unwrap();
    backup::set_auto(&cat, &vol, &dest, true).unwrap(); // dos veces: no se repite
    let list = backup::auto_targets(&cat).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].key.as_str(), list[0].rel.as_str(), list[0].label.as_str()), ("USB-1234", "Copias/Fotos", "PENDRIVE"));
    assert_eq!(backup::auto_dest(&list[0], &vols.connected()), Some(dest.clone()));

    // Se desconecta: no hay destino. Se conecta con otra letra (F:): se encuentra.
    vols.disconnect("USB-1234");
    assert_eq!(backup::auto_dest(&list[0], &vols.connected()), None);
    std::fs::rename(&e, &f).unwrap();
    vols.connect("USB-1234", "PENDRIVE", &f, true);
    let dest_f = backup::auto_dest(&list[0], &vols.connected()).unwrap();
    assert_eq!(dest_f, f.join("Copias/Fotos"));
    let rep = backup::run(&cat, &dest_f, &no, |_| {}).unwrap();
    assert_eq!(rep.copied, 1);
    let v = vols.resolve(&dest_f).unwrap();
    let (key, rel) = backup::auto_target_for(&cat, &v, &dest_f).unwrap().unwrap();
    backup::mark_auto_done(&cat, &key, &rel, "2026-12-06T11:00:00", rep.copied).unwrap();
    let list = backup::auto_targets(&cat).unwrap();
    assert_eq!(list[0].last.as_deref(), Some("2026-12-06T11:00:00"));
    assert_eq!(list[0].last_copied, 1);

    // Desactivar.
    backup::set_auto(&cat, &v, &dest_f, false).unwrap();
    assert!(backup::auto_targets(&cat).unwrap().is_empty());
}

/// Si el pendrive de las copias también se añade como fuente de fotos, su
/// carpeta «AppFotos Copia» no se cataloga (no son fotos nuevas ni repetidas).
#[test]
fn la_carpeta_de_copias_no_se_cataloga() {
    let t = tempfile::tempdir().unwrap();
    let pc = t.path().join("pc");
    let usb = t.path().join("usb");
    put(&pc.join("Camara/IMG_20240105_101010.jpg"), &jpeg(2));
    put(&usb.join("Vacaciones/IMG_20230701_101010.jpg"), &jpeg(4));
    let vols = FakeVolumes::new();
    vols.connect("PC", "PC", &pc, false);
    vols.connect("USB", "USB", &usb, true);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &pc, &opts, &no, |_| {}).unwrap();
    backup::run(&cat, &usb, &no, |_| {}).unwrap();
    scan(&cat, &vols, &usb, &opts, &no, |_| {}).unwrap();
    let tl = cat.timeline(None).unwrap();
    assert_eq!(tl.len(), 2);
    for p in &tl {
        let locs = cat.locations(p.id).unwrap();
        assert_eq!(locs.len(), 1, "{:?}", locs.iter().map(|l| &l.full_path).collect::<Vec<_>>());
    }
}
