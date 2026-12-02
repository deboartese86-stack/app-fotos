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
