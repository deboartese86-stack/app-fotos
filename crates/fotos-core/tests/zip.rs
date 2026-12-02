use std::path::Path;
use std::sync::atomic::AtomicBool;

use fotos_core::catalog::Catalog;
use fotos_core::scanner::{scan, ScanOptions};
use fotos_core::volume::FakeVolumes;
use fotos_core::zipper;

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
fn comprimir_fotos_elegidas() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("tel");
    put(&root.join("DCIM/Camera/a.jpg"), &jpeg(1));
    put(&root.join("WhatsApp/b.jpg"), &jpeg(2));
    put(&root.join("WhatsApp/copia-a.jpg"), &jpeg(1));
    let vols = FakeVolumes::new();
    vols.connect("T", "Tel", &root, false);
    let cat = Catalog::open(&t.path().join("d/c.db")).unwrap();
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &root, &ScanOptions { thumbs_dir: t.path().join("d/m") }, &no, |_| {}).unwrap();
    let ids: Vec<i64> = cat.timeline(None).unwrap().iter().map(|p| p.id).collect();
    assert_eq!(ids.len(), 2);
    let dest = t.path().join("out/Fotos.zip");
    let rep = zipper::zip_photos(&cat, &ids, &dest, &no, |_, _, _| {}).unwrap();
    assert_eq!(rep.files, 2);
    let mut z = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
    assert_eq!(z.len(), 2);
    let names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().to_string()).collect();
    assert!(names.iter().any(|n| n == "WhatsApp/b.jpg"), "{names:?}");
    let mut data = Vec::new();
    std::io::Read::read_to_end(&mut z.by_name("WhatsApp/b.jpg").unwrap(), &mut data).unwrap();
    assert_eq!(data, jpeg(2));
    assert!(root.join("DCIM/Camera/a.jpg").exists(), "originales intactos");
    // Otro con el mismo nombre no pisa el primero.
    let rep2 = zipper::zip_photos(&cat, &ids, &dest, &no, |_, _, _| {}).unwrap();
    assert!(rep2.path.ends_with("Fotos (2).zip"));
}
