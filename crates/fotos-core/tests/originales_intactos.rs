//! Pruebas de la regla principal: los originales nunca cambian, y un pendrive
//! desconectado y reconectado con otra letra recupera su catálogo sin duplicados.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use fotos_core::catalog::Catalog;
use fotos_core::scanner::{hot_dirs, scan, scan_dirs, scan_quick, ScanOptions};
use fotos_core::volume::{FakeVolumes, VolumeResolver};

// ---------- fotos de ejemplo ----------

/// JPEG real de `w`×`h` con EXIF opcional (fecha de captura y GPS).
fn jpeg(w: u32, h: u32, seed: u8, date: Option<&str>, gps: Option<(f64, f64)>) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x as u8).wrapping_add(seed), (y as u8).wrapping_mul(seed), seed])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out).encode_image(&img).unwrap();
    if date.is_none() && gps.is_none() {
        return out;
    }

    use exif::experimental::Writer;
    use exif::{Field, In, Rational, Tag, Value};
    let mut fields = Vec::new();
    if let Some(d) = date {
        fields.push(Field {
            tag: Tag::DateTimeOriginal,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![d.as_bytes().to_vec()]),
        });
    }
    let dms = |v: f64| {
        let v = v.abs();
        let d = v.floor();
        let m = ((v - d) * 60.0).floor();
        let s = ((v - d) * 60.0 - m) * 60.0;
        Value::Rational(vec![
            Rational::from((d as u32, 1)),
            Rational::from((m as u32, 1)),
            Rational::from(((s * 1000.0) as u32, 1000)),
        ])
    };
    if let Some((lat, lon)) = gps {
        let r = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
        fields.push(Field { tag: Tag::GPSLatitudeRef, ifd_num: In::PRIMARY, value: r(if lat < 0.0 { "S" } else { "N" }) });
        fields.push(Field { tag: Tag::GPSLatitude, ifd_num: In::PRIMARY, value: dms(lat) });
        fields.push(Field { tag: Tag::GPSLongitudeRef, ifd_num: In::PRIMARY, value: r(if lon < 0.0 { "W" } else { "E" }) });
        fields.push(Field { tag: Tag::GPSLongitude, ifd_num: In::PRIMARY, value: dms(lon) });
    }
    let mut w = Writer::new();
    for f in &fields {
        w.push_field(f);
    }
    let mut tiff = std::io::Cursor::new(Vec::new());
    w.write(&mut tiff, false).unwrap();
    let tiff = tiff.into_inner();

    // Insertar segmento APP1 "Exif" justo después de SOI.
    let mut app1 = Vec::new();
    app1.extend_from_slice(b"Exif\0\0");
    app1.extend_from_slice(&tiff);
    let len = (app1.len() + 2) as u16;
    let mut res = vec![0xFF, 0xD8, 0xFF, 0xE1];
    res.extend_from_slice(&len.to_be_bytes());
    res.extend_from_slice(&app1);
    res.extend_from_slice(&out[2..]);
    res
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// Carpeta de un «teléfono Android» con casos variados.
fn sample_photos(root: &Path) {
    let belluno = Some((46.1407, 12.2165));
    write(&root.join("DCIM/Camera/IMG_20250812_101500.jpg"), &jpeg(64, 48, 1, Some("2025:08:12 10:15:00"), belluno));
    write(&root.join("DCIM/Camera/IMG_20250813_180000.jpg"), &jpeg(48, 64, 2, Some("2025:08:13 18:00:00"), belluno));
    // Sin EXIF pero con fecha en el nombre (WhatsApp).
    write(&root.join("WhatsApp/Media/IMG-20240105-WA0001.jpg"), &jpeg(32, 32, 3, None, None));
    // Sin EXIF ni fecha en el nombre: fecha del archivo, aproximada.
    write(&root.join("Varios/sin fecha.jpg"), &jpeg(40, 30, 4, None, None));
    // Copia exacta de otra foto en otra carpeta: no debe aparecer dos veces.
    write(&root.join("Copias/copia de belluno.jpg"), &jpeg(64, 48, 1, Some("2025:08:12 10:15:00"), belluno));
    // Archivo dañado y archivo vacío.
    write(&root.join("Varios/dañada.jpg"), b"esto no es un jpeg");
    write(&root.join("Varios/vacia.jpg"), b"");
    // Archivos que no son fotos: se ignoran.
    write(&root.join("Documentos/notas.txt"), b"hola");
}

// ---------- huella de los originales ----------

#[derive(Debug, PartialEq, Eq)]
struct Fingerprint {
    size: u64,
    mtime: std::time::SystemTime,
    hash: String,
    readonly: bool,
}

/// Ruta → (tamaño, fecha de modificación, hash del contenido, solo lectura).
fn fingerprint(root: &Path) -> BTreeMap<PathBuf, Fingerprint> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(|e| e.unwrap())
        .map(|e| {
            let md = std::fs::metadata(e.path()).unwrap();
            let hash = if md.is_file() {
                blake3::hash(&std::fs::read(e.path()).unwrap()).to_hex().to_string()
            } else {
                String::from("dir")
            };
            (
                e.path().strip_prefix(root).unwrap().to_path_buf(),
                Fingerprint { size: md.len(), mtime: md.modified().unwrap(), hash, readonly: md.permissions().readonly() },
            )
        })
        .collect()
}

struct Env {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    catalog: Catalog,
    opts: ScanOptions,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().to_path_buf();
    let data = base.join("perfil/AppData/Local/AppFotos");
    let catalog = Catalog::open(&data.join("catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: data.join("miniaturas") };
    Env { _tmp: tmp, base, catalog, opts }
}

fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}

// ---------- pruebas ----------

#[test]
fn escanear_y_organizar_no_modifica_los_originales() {
    let e = env();
    let phone = e.base.join("C/Users/deb/Pictures/Telefono");
    sample_photos(&phone);
    let vols = FakeVolumes::new();
    vols.connect("NTFS-0000C0DE", "Windows", &e.base.join("C"), false);

    let before = fingerprint(&phone);

    let r = scan(&e.catalog, &vols, &phone, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!(r.added, 5, "{r:?}"); // 4 fotos distintas + la dañada (registrada sin miniatura)
    assert_eq!(r.duplicates, 1, "{r:?}");
    assert_eq!(r.unreadable, 1, "{r:?}"); // la vacía

    // Organizar: corregir una fecha solo en el catálogo.
    let tl = e.catalog.timeline(None).unwrap();
    let sin_fecha = tl.iter().find(|p| p.name == "sin fecha.jpg").unwrap();
    assert!(sin_fecha.date_approx);
    e.catalog.set_user_date(sin_fecha.id, Some("2023-07-01T12:00:00")).unwrap();

    // Re-escanear.
    let r2 = scan(&e.catalog, &vols, &phone, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!(r2.added, 0);

    // Los originales: mismas rutas, mismo contenido, mismas fechas de modificación.
    assert_eq!(before, fingerprint(&phone), "los originales han cambiado");

    // Catálogo y miniaturas están en el perfil, no junto a las fotos.
    assert!(e.base.join("perfil/AppData/Local/AppFotos/catalogo.db").exists());
    assert!(std::fs::read_dir(e.base.join("perfil/AppData/Local/AppFotos/miniaturas")).unwrap().count() > 0);
}

#[test]
fn fechas_exif_nombre_y_archivo() {
    let e = env();
    let phone = e.base.join("C/Telefono");
    sample_photos(&phone);
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    scan(&e.catalog, &vols, &phone, &e.opts, &no_cancel(), |_| {}).unwrap();

    let tl = e.catalog.timeline(None).unwrap();
    let by = |n: &str| tl.iter().find(|p| p.name == n).unwrap().clone();

    // Esta foto tiene una copia en otra carpeta: se busca por contenido, no por nombre.
    let a = tl.iter().find(|p| p.date.as_deref() == Some("2025-08-12T10:15:00")).unwrap().clone();
    assert_eq!(a.date.as_deref(), Some("2025-08-12T10:15:00"));
    assert_eq!(a.date_source, "exif");
    assert!(!a.date_approx);
    assert!((a.lat.unwrap() - 46.1407).abs() < 1e-3 && (a.lon.unwrap() - 12.2165).abs() < 1e-3);
    assert_eq!((a.width, a.height), (Some(64), Some(48)));

    let w = by("IMG-20240105-WA0001.jpg");
    assert_eq!(w.date.as_deref(), Some("2024-01-05T00:00:00"));
    assert!(w.date_approx);

    let s = by("sin fecha.jpg");
    assert_eq!(s.date_source, "file");
    assert!(s.date_approx);

    // Corrección manual, y volver a la detectada.
    e.catalog.set_user_date(s.id, Some("2020-01-01T00:00:00")).unwrap();
    let s2 = e.catalog.timeline(None).unwrap().into_iter().find(|p| p.id == s.id).unwrap();
    assert_eq!(s2.date.as_deref(), Some("2020-01-01T00:00:00"));
    assert_eq!(s2.date_source, "manual");
    e.catalog.set_user_date(s.id, None).unwrap();
    let s3 = e.catalog.timeline(None).unwrap().into_iter().find(|p| p.id == s.id).unwrap();
    assert_eq!(s3.date, s.date);
}

#[test]
fn pendrive_desconectado_y_reconectado_con_otra_letra_sin_duplicados() {
    let e = env();
    let e_drive = e.base.join("E");
    sample_photos(&e_drive.join("Fotos"));
    let vols = FakeVolumes::new();
    vols.connect("FAT32-1A2B3C4D", "PENDRIVE", &e_drive, true);

    let r1 = scan(&e.catalog, &vols, &e_drive.join("Fotos"), &e.opts, &no_cancel(), |_| {}).unwrap();
    assert!(r1.added > 0);
    let photos = e.catalog.count("photos").unwrap();
    let files = e.catalog.count("files").unwrap();
    let before = fingerprint(&e_drive);

    // Desconectar: las fotos siguen en la línea de tiempo con sus miniaturas.
    vols.disconnect("FAT32-1A2B3C4D");
    e.catalog.sync_connected(&vols.connected()).unwrap();
    let v = &e.catalog.volumes().unwrap()[0];
    assert!(!v.connected, "debe verse como «Unidad desconectada»");
    let tl = e.catalog.timeline(None).unwrap();
    assert_eq!(tl.len() as i64, photos);
    assert!(tl.iter().all(|p| p.offline));
    assert!(tl.iter().filter(|p| p.thumb.is_some()).all(|p| Path::new(p.thumb.as_ref().unwrap()).exists()));

    // Reconectar con otra letra (E: → F:).
    let f_drive = e.base.join("F");
    std::fs::rename(&e_drive, &f_drive).unwrap();
    vols.connect("FAT32-1A2B3C4D", "PENDRIVE", &f_drive, true);
    let (reconnected, unknown) = e.catalog.sync_connected(&vols.connected()).unwrap();
    assert_eq!(reconnected.len(), 1, "debe reconocer el pendrive");
    assert!(unknown.is_empty());

    // Actualizar: nada cambió, nada se duplica.
    let vid = reconnected[0];
    let sources = e.catalog.sources_of_volume(vid).unwrap();
    assert_eq!(sources, vec![f_drive.join("Fotos")]);
    let r2 = scan(&e.catalog, &vols, &sources[0], &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!((r2.added, r2.updated, r2.duplicates, r2.missing), (0, 0, 0, 0), "{r2:?}");
    assert_eq!(e.catalog.count("photos").unwrap(), photos);
    assert_eq!(e.catalog.count("files").unwrap(), files);
    assert_eq!(e.catalog.count("volumes").unwrap(), 1);

    // Las rutas mostradas apuntan a la nueva letra.
    let p = &e.catalog.timeline(None).unwrap()[0];
    assert!(e.catalog.locations(p.id).unwrap()[0].full_path.starts_with(&*f_drive.to_string_lossy()));
    assert!(!e.catalog.timeline(None).unwrap()[0].offline);

    assert_eq!(before, fingerprint(&f_drive), "los originales del pendrive han cambiado");
}

#[test]
fn misma_foto_en_pc_y_pendrive_se_ve_una_vez() {
    let e = env();
    sample_photos(&e.base.join("C/Fotos"));
    sample_photos(&e.base.join("E/Copia"));
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    vols.connect("FAT32-2", "PENDRIVE", &e.base.join("E"), true);
    scan(&e.catalog, &vols, &e.base.join("C/Fotos"), &e.opts, &no_cancel(), |_| {}).unwrap();
    let n = e.catalog.timeline(None).unwrap().len();
    let r = scan(&e.catalog, &vols, &e.base.join("E/Copia"), &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!(r.added, 0);
    assert_eq!(e.catalog.timeline(None).unwrap().len(), n);
    // La foto de Belluno: 2 copias en el PC + 2 en el pendrive, una sola foto.
    let max = e.catalog.timeline(None).unwrap().iter()
        .map(|p| e.catalog.locations(p.id).unwrap().len()).max().unwrap();
    assert_eq!(max, 4);
}

#[test]
fn escaneo_incremental_y_archivos_borrados() {
    let e = env();
    let dir = e.base.join("C/Fotos");
    sample_photos(&dir);
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();

    // El usuario (fuera de la app) añade una foto y borra otra.
    write(&dir.join("DCIM/Camera/nueva.jpg"), &jpeg(20, 20, 9, Some("2026:01:01 09:00:00"), None));
    std::fs::remove_file(dir.join("Varios/sin fecha.jpg")).unwrap();

    let r = scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!(r.added, 1, "{r:?}");
    assert_eq!(r.missing, 1, "{r:?}");
    assert!(r.unchanged >= 4, "{r:?}");
    assert!(e.catalog.timeline(None).unwrap().iter().all(|p| p.name != "sin fecha.jpg"));
}

#[test]
fn cancelar_no_marca_nada_como_borrado() {
    let e = env();
    let dir = e.base.join("C/Fotos");
    sample_photos(&dir);
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    let n = e.catalog.count("files_ok").unwrap();

    let cancel = AtomicBool::new(false);
    let r = scan(&e.catalog, &vols, &dir, &e.opts, &cancel, |p| {
        if p.done >= 2 {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    })
    .unwrap();
    assert!(r.cancelled);
    assert_eq!(r.missing, 0);
    assert_eq!(e.catalog.count("files_ok").unwrap(), n);
}

#[test]
fn archivos_ilegibles_se_registran_sin_romper_el_escaneo() {
    let e = env();
    let dir = e.base.join("C/Fotos");
    sample_photos(&dir);
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    let r = scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!(r.unreadable, 1);
    let bad = e.catalog.unreadable().unwrap();
    assert_eq!(bad.len(), 1);
    assert!(bad[0].0.ends_with("vacia.jpg"));
    // La dañada se cataloga, pero sin miniatura.
    let tl = e.catalog.timeline(None).unwrap();
    assert!(tl.iter().find(|p| p.name == "dañada.jpg").unwrap().thumb.is_none());
}

#[test]
fn revisar_duplicadas_y_borrosas_sin_borrar_nada() {
    use fotos_core::thumbs::BLUR_THRESHOLD;
    let e = env();
    let dir = e.base.join("C/Fotos");
    sample_photos(&dir);
    // Una foto nítida con detalle y la misma, movida/desenfocada.
    let sharp = image::RgbImage::from_fn(1200, 900, |x, y| {
        let v = if ((x / 6) + (y / 6)) % 2 == 0 { 230 } else { 25 };
        image::Rgb([v, v, (x % 255) as u8])
    });
    let blurry = image::imageops::blur(&sharp, 9.0);
    let enc = |img: &image::RgbImage| {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(img).unwrap();
        out
    };
    write(&dir.join("DCIM/nitida.jpg"), &enc(&sharp));
    write(&dir.join("DCIM/borrosa.jpg"), &enc(&blurry));
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    let before = fingerprint(&dir);
    scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();

    let dups = e.catalog.review_duplicates().unwrap();
    assert_eq!(dups.len(), 1);
    assert_eq!(dups[0].1.len(), 2);

    let blur = e.catalog.review_blurry(BLUR_THRESHOLD).unwrap();
    let names: Vec<_> = blur.iter().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"borrosa.jpg"), "{names:?}");
    assert!(!names.contains(&"nitida.jpg"), "{names:?}");

    // «Está bien»: sale de la lista.
    let b = blur.iter().find(|p| p.name == "borrosa.jpg").unwrap();
    e.catalog.mark_review_ok(b.id, true).unwrap();
    assert!(e.catalog.review_blurry(BLUR_THRESHOLD).unwrap().iter().all(|p| p.id != b.id));

    assert_eq!(before, fingerprint(&dir), "revisar no debe tocar los originales");
}

#[test]
fn girar_solo_cambia_el_catalogo() {
    let e = env();
    let dir = e.base.join("C/Fotos");
    sample_photos(&dir);
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    let before = fingerprint(&dir);
    let p = e.catalog.timeline(None).unwrap()[0].clone();
    e.catalog.set_rotation(p.id, 90).unwrap();
    e.catalog.set_rotation(p.id, 90 + 180 + 360).unwrap();
    let r = e.catalog.timeline(None).unwrap().into_iter().find(|x| x.id == p.id).unwrap();
    assert_eq!(r.rotation, 270);
    assert_eq!(before, fingerprint(&dir));
}

#[test]
fn eliminar_solo_lo_elegido_y_quitar_unidad_no_borra() {
    let e = env();
    let dir = e.base.join("C/Fotos");
    sample_photos(&dir);
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();

    // Eliminar una copia de la foto duplicada: la otra se queda.
    let (photo, locs) = e.catalog.review_duplicates().unwrap().remove(0);
    let victim = locs.iter().find(|l| l.full_path.contains("Copias")).unwrap();
    let mut before = fingerprint(&dir);
    let rep = fotos_core::delete::trash_files(&e.catalog, &[victim.file_id]).unwrap();
    assert_eq!(rep.deleted, 1, "{rep:?}");
    assert!(!Path::new(&victim.full_path).exists());
    before.remove(Path::new("Copias/copia de belluno.jpg"));
    // La carpeta que la contenía cambia su fecha (normal al quitar un archivo).
    before.remove(Path::new("Copias"));
    let mut after = fingerprint(&dir);
    after.remove(Path::new("Copias"));
    assert_eq!(before, after, "solo debe desaparecer la copia elegida");
    assert_eq!(e.catalog.locations(photo.id).unwrap().len(), 1);
    assert!(e.catalog.review_duplicates().unwrap().is_empty());

    // Re-escanear no la «resucita» ni cuenta nada raro.
    let r = scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!((r.added, r.duplicates), (0, 0), "{r:?}");

    // Quitar la unidad del catálogo no toca ningún archivo.
    let before = fingerprint(&dir);
    let vid = e.catalog.volumes().unwrap()[0].id;
    e.catalog.remove_volume(vid).unwrap();
    assert!(e.catalog.timeline(None).unwrap().is_empty());
    assert_eq!(before, fingerprint(&dir));
}

#[test]
fn busqueda_automatica_encuentra_fotos_nuevas_sin_duplicar() {
    let e = env();
    let dir = e.base.join("C/Fotos");
    sample_photos(&dir);
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    let n = e.catalog.timeline(None).unwrap().len();
    let before = fingerprint(&dir);

    // Sin novedades: nada cambia.
    let r = scan_quick(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!((r.added, r.missing), (0, 0), "{r:?}");
    assert_eq!(e.catalog.timeline(None).unwrap().len(), n);

    // Se hace una foto nueva y se borra otra fuera de la app.
    write(&dir.join("DCIM/Camera/nueva.jpg"), &jpeg(20, 20, 9, Some("2026:01:01 09:00:00"), None));
    std::fs::remove_file(dir.join("Varios/sin fecha.jpg")).unwrap();
    let r = scan_quick(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!(r.added, 1, "{r:?}");
    assert_eq!(r.missing, 1, "{r:?}");
    assert_eq!(e.catalog.timeline(None).unwrap().len(), n);
    assert!(e.catalog.timeline(None).unwrap().iter().any(|p| p.name == "nueva.jpg"));

    // Otra vez: la nueva no se cuenta dos veces.
    let r = scan_quick(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!((r.added, r.duplicates), (0, 0), "{r:?}");

    // Los originales que ya estaban siguen intactos.
    let after = fingerprint(&dir);
    for (k, v) in before.iter().filter(|(k, v)| v.hash != "dir" && !k.to_string_lossy().contains("sin fecha")) {
        let a = after.get(k).unwrap();
        assert!(a.size == v.size && a.mtime == v.mtime && a.hash == v.hash, "{}", k.display());
    }
}

#[test]
fn fotos_recientes_primero_y_sin_duplicar() {
    let e = env();
    let dir = e.base.join("C/Fotos");
    sample_photos(&dir);
    // Carpetas ocultas con «fotos» (miniaturas de otra app): no se miran.
    write(&dir.join(".thumbnails/basura.jpg"), &jpeg(20, 20, 3, None, None));
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &e.base.join("C"), false);
    scan(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    let n = e.catalog.timeline(None).unwrap().len();
    assert!(!e.catalog.timeline(None).unwrap().iter().any(|p| p.name == "basura.jpg"));
    let before = fingerprint(&dir);

    // La carpeta de la cámara está entre las que se miran primero.
    let hot = hot_dirs(&e.catalog, &vols, &dir);
    assert!(hot.contains(&dir.join("DCIM/Camera")), "{hot:?}");

    // Foto nueva en la cámara: la encuentra mirando solo esa carpeta.
    write(&dir.join("DCIM/Camera/recien.jpg"), &jpeg(20, 20, 11, Some("2026:02:01 09:00:00"), None));
    // (En Windows, lo que se acaba de escribir espera un segundo.)
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let r = scan_dirs(&e.catalog, &vols, &hot, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!(r.added, 1, "{r:?}");
    assert_eq!(e.catalog.timeline(None).unwrap().len(), n + 1);
    // Otra vez, y luego la búsqueda completa: no se cuenta dos veces ni falta nada.
    let r = scan_dirs(&e.catalog, &vols, &hot, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!((r.added, r.updated, r.duplicates), (0, 0, 0), "{r:?}");
    let r = scan_quick(&e.catalog, &vols, &dir, &e.opts, &no_cancel(), |_| {}).unwrap();
    assert_eq!((r.added, r.missing, r.duplicates), (0, 0, 0), "{r:?}");
    assert_eq!(e.catalog.timeline(None).unwrap().len(), n + 1);

    // Las que había siguen intactas.
    let after = fingerprint(&dir);
    for (k, v) in before.iter().filter(|(_, v)| v.hash != "dir") {
        let a = after.get(k).unwrap();
        assert!(a.size == v.size && a.mtime == v.mtime && a.hash == v.hash, "{}", k.display());
    }
}
