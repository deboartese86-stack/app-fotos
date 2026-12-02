//! Papelera propia de la app (la que usa el móvil), favoritas y liberar espacio.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use fotos_core::catalog::Catalog;
use fotos_core::delete::app_trash;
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
fn papelera_restaurar_vaciar_y_favoritas() {
    let t = tempfile::tempdir().unwrap();
    let internal = t.path().join("emulated/0");
    put(&internal.join("DCIM/Camera/a.jpg"), &jpeg(1));
    put(&internal.join("DCIM/Camera/b.jpg"), &jpeg(2));
    put(&internal.join("Pictures/Screenshots/Screenshot_1.jpg"), &jpeg(3));
    put(&internal.join("WhatsApp/Media/b-copia.jpg"), &jpeg(2));

    let vols = FakeVolumes::new();
    vols.connect("ANDROID-INTERNAL", "Memoria interna", &internal, false);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    let no = AtomicBool::new(false);
    scan(&cat, &vols, &internal, &opts, &no, |_| {}).unwrap();
    assert_eq!(cat.timeline(None).unwrap().len(), 3);

    // Liberar espacio: una copia repetida y una captura.
    let sp = cat.space_report(40.0, 1).unwrap();
    assert_eq!(sp.duplicates_files, 1);
    assert_eq!(sp.screenshots_count, 1);
    assert_eq!(cat.screenshot_ids().unwrap().len(), 1);

    // Favoritas.
    let a = cat.timeline(None).unwrap().into_iter().find(|p| p.name == "a.jpg").unwrap();
    cat.set_favorite(&[a.id], true).unwrap();
    assert!(cat.timeline(None).unwrap().iter().find(|p| p.id == a.id).unwrap().favorite);

    // A la papelera: desaparece de la vista y de su carpeta, pero sigue en el disco.
    let fid = cat.locations(a.id).unwrap()[0].file_id;
    app_trash::put(&cat, fid).unwrap();
    assert!(!internal.join("DCIM/Camera/a.jpg").exists());
    assert!(internal.join(".AppFotosPapelera/.nomedia").exists());
    assert!(internal.join(".AppFotosPapelera/DCIM/Camera/a.jpg").exists());
    assert_eq!(cat.timeline(None).unwrap().len(), 2);
    let rows = cat.trash_rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].days_left, 30);
    assert_eq!(rows[0].name, "a.jpg");

    // Un nuevo escaneo no la vuelve a meter ni la marca como perdida.
    scan(&cat, &vols, &internal, &opts, &no, |_| {}).unwrap();
    assert_eq!(cat.timeline(None).unwrap().len(), 2);
    assert_eq!(cat.trash_rows().unwrap().len(), 1);

    // Restaurar: vuelve a su sitio con el mismo contenido y sigue siendo favorita.
    app_trash::restore(&cat, fid).unwrap();
    assert_eq!(std::fs::read(internal.join("DCIM/Camera/a.jpg")).unwrap(), jpeg(1));
    assert_eq!(cat.timeline(None).unwrap().len(), 3);
    assert!(cat.timeline(None).unwrap().iter().find(|p| p.id == a.id).unwrap().favorite);
    assert!(cat.trash_rows().unwrap().is_empty());

    // La limpieza automática no borra lo que lleva menos de 30 días.
    app_trash::put(&cat, fid).unwrap();
    assert_eq!(app_trash::purge(&cat, None, Some(30)).unwrap(), 0);
    assert!(internal.join(".AppFotosPapelera/DCIM/Camera/a.jpg").exists());
    // Vaciar papelera: borrado definitivo solo de lo que estaba en la papelera.
    assert_eq!(app_trash::purge(&cat, None, None).unwrap(), 1);
    assert!(!internal.join(".AppFotosPapelera/DCIM/Camera/a.jpg").exists());
    assert!(internal.join("DCIM/Camera/b.jpg").exists());
    assert!(internal.join("WhatsApp/Media/b-copia.jpg").exists());
    assert_eq!(cat.timeline(None).unwrap().len(), 2);
    scan(&cat, &vols, &internal, &opts, &no, |_| {}).unwrap();
    assert_eq!(cat.timeline(None).unwrap().len(), 2);
}
