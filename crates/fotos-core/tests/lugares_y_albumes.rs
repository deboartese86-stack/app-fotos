//! Álbumes por lugar y fecha, sugerencias de fotos sin GPS, renombrar,
//! dividir y unir, y vista por carpetas. Nada de esto toca los originales.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use fotos_core::catalog::Catalog;
use fotos_core::places;
use fotos_core::scanner::{scan, ScanOptions};
use fotos_core::volume::FakeVolumes;

fn jpeg(seed: u8, date: &str, gps: Option<(f64, f64)>) -> Vec<u8> {
    use exif::experimental::Writer;
    use exif::{Field, In, Rational, Tag, Value};
    let img = image::RgbImage::from_fn(40, 30, |x, y| image::Rgb([(x as u8) ^ seed, (y as u8).wrapping_add(seed), seed]));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out).encode_image(&img).unwrap();
    let mut fields = vec![Field { tag: Tag::DateTimeOriginal, ifd_num: In::PRIMARY, value: Value::Ascii(vec![date.as_bytes().to_vec()]) }];
    let dms = |v: f64| {
        let v = v.abs();
        let d = v.floor();
        let m = ((v - d) * 60.0).floor();
        let s = ((v - d) * 60.0 - m) * 60.0;
        Value::Rational(vec![Rational::from((d as u32, 1)), Rational::from((m as u32, 1)), Rational::from(((s * 1000.0) as u32, 1000))])
    };
    if let Some((lat, lon)) = gps {
        let r = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
        fields.push(Field { tag: Tag::GPSLatitudeRef, ifd_num: In::PRIMARY, value: r("N") });
        fields.push(Field { tag: Tag::GPSLatitude, ifd_num: In::PRIMARY, value: dms(lat) });
        fields.push(Field { tag: Tag::GPSLongitudeRef, ifd_num: In::PRIMARY, value: r("E") });
        fields.push(Field { tag: Tag::GPSLongitude, ifd_num: In::PRIMARY, value: dms(lon) });
    }
    let mut w = Writer::new();
    for f in &fields {
        w.push_field(f);
    }
    let mut tiff = std::io::Cursor::new(Vec::new());
    w.write(&mut tiff, false).unwrap();
    let tiff = tiff.into_inner();
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&tiff);
    let mut res = vec![0xFF, 0xD8, 0xFF, 0xE1];
    res.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    res.extend_from_slice(&app1);
    res.extend_from_slice(&out[2..]);
    res
}

fn put(root: &Path, rel: &str, bytes: Vec<u8>) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

const BELLUNO: (f64, f64) = (46.1407, 12.2165);
const BELLUNO_CERCA: (f64, f64) = (46.15, 12.23);
const VENECIA: (f64, f64) = (45.4375, 12.3358);

fn fixture(root: &Path) {
    put(root, "DCIM/Camera/a.jpg", jpeg(1, "2025:08:12 10:00:00", Some(BELLUNO)));
    put(root, "DCIM/Camera/b.jpg", jpeg(2, "2025:08:13 10:00:00", Some(BELLUNO_CERCA)));
    // Sin GPS, entre dos fotos de Belluno separadas por 2 h: se sugiere.
    put(root, "WhatsApp/Media/c.jpg", jpeg(3, "2025:08:13 11:00:00", None));
    put(root, "DCIM/Camera/d.jpg", jpeg(4, "2025:08:13 12:00:00", Some(BELLUNO)));
    put(root, "DCIM/Camera/e.jpg", jpeg(5, "2025:08:14 18:00:00", Some(BELLUNO)));
    // Otro lugar justo después.
    put(root, "DCIM/Camera/f.jpg", jpeg(6, "2025:08:15 09:00:00", Some(VENECIA)));
    put(root, "DCIM/Camera/g.jpg", jpeg(7, "2025:08:15 19:00:00", Some(VENECIA)));
    // Sin GPS y lejos de cualquier álbum: se queda solo en la cronología.
    put(root, "WhatsApp/Media/h.jpg", jpeg(8, "2025:09:01 12:00:00", None));
    // Vuelta a Belluno meses después: otro álbum.
    put(root, "DCIM/Camera/i.jpg", jpeg(9, "2026:01:03 12:00:00", Some(BELLUNO)));
}

fn fingerprint(root: &Path) -> BTreeMap<PathBuf, (u64, std::time::SystemTime, String)> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let md = std::fs::metadata(e.path()).unwrap();
            (
                e.path().to_path_buf(),
                (md.len(), md.modified().unwrap(), blake3::hash(&std::fs::read(e.path()).unwrap()).to_hex().to_string()),
            )
        })
        .collect()
}

struct Env {
    _t: tempfile::TempDir,
    root: PathBuf,
    cat: Catalog,
}

fn setup() -> Env {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("C/Telefono");
    fixture(&root);
    let cat = Catalog::open(&t.path().join("datos/catalogo.db")).unwrap();
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &t.path().join("C"), false);
    let opts = ScanOptions { thumbs_dir: t.path().join("datos/miniaturas") };
    scan(&cat, &vols, &root, &opts, &AtomicBool::new(false), |_| {}).unwrap();
    Env { _t: t, root, cat }
}

fn names(cat: &Catalog) -> Vec<String> {
    let mut v: Vec<String> = cat.albums().unwrap().into_iter().map(|a| a.name).collect();
    v.sort();
    v
}

#[test]
fn albumes_por_lugar_y_fecha() {
    let e = setup();
    assert_eq!(
        names(&e.cat),
        vec!["Belluno · 12–14 agosto 2025", "Belluno · 3 enero 2026", "Venice · 15 agosto 2025"]
    );
    // Las fotos con GPS tienen lugar; las demás no inventan ninguno.
    let tl = e.cat.timeline(None).unwrap();
    assert!(tl.iter().filter(|p| p.lat.is_some()).all(|p| p.place.is_some()));
    assert!(tl.iter().filter(|p| p.lat.is_none()).all(|p| p.place.is_none()));
}

#[test]
fn sugerir_foto_sin_gps_y_pedir_confirmacion() {
    let e = setup();
    let sug = places::suggestions(&e.cat).unwrap();
    assert_eq!(sug.len(), 1, "{sug:?}");
    let (album, photo) = sug[0];
    let tl = e.cat.timeline(None).unwrap();
    assert_eq!(tl.iter().find(|p| p.id == photo).unwrap().name, "c.jpg");

    // Sin confirmación no se añade.
    assert!(!e.cat.album_members().unwrap().contains(&(album, photo)));
    e.cat.answer_suggestion(album, photo, true).unwrap();
    assert!(e.cat.album_members().unwrap().contains(&(album, photo)));
    assert!(places::suggestions(&e.cat).unwrap().is_empty());
    // Sigue sin ubicación inventada.
    assert!(e.cat.timeline(None).unwrap().iter().find(|p| p.id == photo).unwrap().place.is_none());
}

#[test]
fn descartar_sugerencia() {
    let e = setup();
    let (album, photo) = places::suggestions(&e.cat).unwrap()[0];
    e.cat.answer_suggestion(album, photo, false).unwrap();
    assert!(places::suggestions(&e.cat).unwrap().is_empty());
    assert!(!e.cat.album_members().unwrap().contains(&(album, photo)));
}

#[test]
fn renombrar_dividir_y_unir_sin_tocar_originales() {
    let e = setup();
    let before = fingerprint(&e.root);
    let find = |cat: &Catalog, n: &str| cat.albums().unwrap().into_iter().find(|a| a.name == n).unwrap();

    let bel = find(&e.cat, "Belluno · 12–14 agosto 2025");
    // Dividir en la foto del día 14.
    let tl = e.cat.timeline(None).unwrap();
    let day14 = tl.iter().find(|p| p.name == "e.jpg").unwrap();
    e.cat.split_album(bel.id, day14.id).unwrap();
    assert!(names(&e.cat).contains(&"Belluno · 12–13 agosto 2025".to_string()));
    assert!(names(&e.cat).contains(&"Belluno · 14 agosto 2025".to_string()));

    // Unir de nuevo.
    let a = find(&e.cat, "Belluno · 12–13 agosto 2025");
    let b = find(&e.cat, "Belluno · 14 agosto 2025");
    e.cat.merge_albums(a.id, b.id).unwrap();
    assert!(names(&e.cat).contains(&"Belluno · 12–14 agosto 2025".to_string()));

    // Unir con Venecia y renombrar.
    let ven = find(&e.cat, "Venice · 15 agosto 2025");
    e.cat.merge_albums(a.id, ven.id).unwrap();
    e.cat.rename_album(a.id, "Vacaciones Véneto").unwrap();
    assert!(names(&e.cat).contains(&"Vacaciones Véneto".to_string()));

    // Un nuevo escaneo no deshace los cambios del usuario.
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", e.root.parent().unwrap(), false);
    let opts = ScanOptions { thumbs_dir: e._t.path().join("datos/miniaturas") };
    scan(&e.cat, &vols, &e.root, &opts, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(names(&e.cat), vec!["Belluno · 3 enero 2026", "Vacaciones Véneto"]);

    assert_eq!(before, fingerprint(&e.root), "los originales han cambiado");
}

#[test]
fn carpetas_y_seleccion_de_varias() {
    let e = setup();
    let folders = e.cat.folders().unwrap();
    let names: Vec<_> = folders.iter().map(|f| (f.folder.as_str(), f.count)).collect();
    assert_eq!(names, vec![("Telefono/DCIM/Camera", 7), ("Telefono/WhatsApp/Media", 2)]);
    let vid = folders[0].volume_id;
    let one = e.cat.photo_ids_in_folders(&[(vid, "Telefono/WhatsApp/Media".into())]).unwrap();
    assert_eq!(one.len(), 2);
    let both = e
        .cat
        .photo_ids_in_folders(&[(vid, "Telefono/WhatsApp/Media".into()), (vid, "Telefono/DCIM/Camera".into())])
        .unwrap();
    assert_eq!(both.len(), 9);
}
