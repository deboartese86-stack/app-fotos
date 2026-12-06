//! Carpeta privada: las fotos privadas no se ven en ninguna otra parte de la
//! app (ni como portada de una carpeta o lugar, ni en los recuentos) y los
//! archivos no se tocan.

use std::path::Path;
use std::sync::atomic::AtomicBool;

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

#[test]
fn privadas_no_se_ven_ni_en_portadas_ni_en_recuentos() {
    let t = tempfile::tempdir().unwrap();
    let pc = t.path().join("pc");
    put(&pc.join("Camara/IMG_20240105_101010.jpg"), &jpeg(1));
    put(&pc.join("Camara/IMG_20250105_101010.jpg"), &jpeg(2)); // la más nueva: sería la portada
    let mtime = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
    let orig = pc.join("Camara/IMG_20250105_101010.jpg");
    let before = (std::fs::read(&orig).unwrap(), mtime(&orig));

    let vols = FakeVolumes::new();
    vols.connect("PC", "PC", &pc, false);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &pc, &opts, &no, |_| {}).unwrap();

    let tl = cat.timeline(None).unwrap();
    assert_eq!(tl.len(), 2);
    let newest = tl.iter().find(|p| p.name == "IMG_20250105_101010.jpg").unwrap().clone();
    let folders = cat.folders().unwrap();
    assert_eq!(folders[0].cover, newest.thumb, "antes, la portada es la más nueva");

    cat.set_private(&[newest.id], true).unwrap();

    let tl = cat.timeline(None).unwrap();
    assert_eq!(tl.len(), 1);
    assert!(tl.iter().all(|p| p.id != newest.id));
    assert_eq!(cat.private_timeline().unwrap().len(), 1);
    let folders = cat.folders().unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].count, 1, "el recuento de la carpeta no cuenta la privada");
    assert_ne!(folders[0].cover, newest.thumb, "la portada no puede ser la foto privada");
    assert_eq!(cat.volumes().unwrap()[0].photo_count, 1);
    for a in cat.albums().unwrap() {
        assert_ne!(a.cover, newest.thumb);
    }

    // El archivo original sigue igual.
    assert_eq!((std::fs::read(&orig).unwrap(), mtime(&orig)), before);

    // Sacarla de privada: vuelve a verse.
    cat.set_private(&[newest.id], false).unwrap();
    assert_eq!(cat.timeline(None).unwrap().len(), 2);
    assert_eq!(cat.folders().unwrap()[0].count, 2);
}
