//! Fotos HEIC, RAW con vista previa, vídeos con fecha dentro y fotos de
//! Google Takeout con su `.json`: se leen bien y los originales no cambian.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use fotos_core::catalog::Catalog;
use fotos_core::scanner::{scan, ScanOptions};
use fotos_core::volume::FakeVolumes;

const HEIC: &[u8] = include_bytes!("fixtures/pequena.heic");
const JXL: &[u8] = include_bytes!("fixtures/pequena.jxl");

fn jpeg(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x as u8).wrapping_add(seed), (y as u8).wrapping_mul(3), seed]));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out).encode_image(&img).unwrap();
    out
}

fn write(p: &Path, b: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b).unwrap();
}

fn fingerprint(root: &Path) -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
    let mut v: Vec<_> = walkdir::WalkDir::new(root)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let md = e.metadata().unwrap();
            (e.path().display().to_string(), std::fs::read(e.path()).unwrap(), md.modified().unwrap())
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

fn mp4_with_date(unix: i64) -> Vec<u8> {
    fn bx(name: &[u8], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend(name);
        v.extend(body);
        v
    }
    let mut mvhd = vec![0u8; 4];
    mvhd.extend(((unix + 2_082_844_800) as u32).to_be_bytes());
    mvhd.extend([0u8; 92]);
    let mut f = bx(b"ftyp", b"isom\0\0\0\0isommp41");
    f.extend(bx(b"moov", &bx(b"mvhd", &mvhd)));
    f.extend(bx(b"mdat", &[1u8; 300]));
    f
}

fn local(unix: i64) -> String {
    let dt: chrono::DateTime<chrono::Local> = chrono::DateTime::from_timestamp(unix, 0).unwrap().into();
    dt.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string()
}

#[test]
fn heic_raw_video_y_takeout() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let data = base.join("perfil/AppFotos");
    let catalog = Catalog::open(&data.join("catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: data.join("miniaturas") };
    let fotos = base.join("D/Fotos");

    write(&fotos.join("movil/foto.HEIC"), HEIC);
    // Una HEIC con nombre .jpg (pasa al copiar desde algunos móviles).
    let mut heic2 = HEIC.to_vec();
    heic2.extend([0u8; 7]); // otro contenido, misma imagen
    write(&fotos.join("movil/disfrazada.jpg"), &heic2);
    // RAW inventado con vista previa JPEG dentro.
    let mut raw = b"II*\0RAW-DE-PRUEBA".to_vec();
    raw.extend(jpeg(320, 240, 9));
    write(&fotos.join("movil/raw.DNG"), &raw);
    write(&fotos.join("movil/clip.mp4"), &mp4_with_date(1_700_000_000));
    write(&fotos.join("movil/nueva.JXL"), JXL);
    write(&fotos.join("camara/MOV001.MOD"), &mp4_with_date(1_600_000_000));

    // Google Takeout: foto sin EXIF + .json con fecha y lugar; una repetida «(1)»
    // y una editada.
    let t = fotos.join("Takeout/Google Fotos/Photos from 2019");
    write(&t.join("playa.jpg"), &jpeg(80, 60, 1));
    write(&t.join("playa(1).jpg"), &jpeg(80, 60, 2));
    write(&t.join("playa-editado.jpg"), &jpeg(80, 60, 3));
    let js = |ts: i64, lat: f64| {
        format!(r#"{{"title":"playa.jpg","photoTakenTime":{{"timestamp":"{ts}"}},"geoData":{{"latitude":{lat},"longitude":-3.7}}}}"#)
    };
    write(&t.join("playa.jpg.supplemental-metadata.json"), js(1_560_000_000, 40.4).as_bytes());
    write(&t.join("playa.jpg.supplemental-metadata(1).json"), js(1_560_100_000, 41.4).as_bytes());

    let vols = FakeVolumes::new();
    vols.connect("USB-1", "Disco", &base.join("D"), true);
    let before = fingerprint(&fotos);
    let r = scan(&catalog, &vols, &fotos, &opts, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(r.unreadable, 0, "{r:?}");
    assert_eq!(r.added, 9, "{r:?}");

    let tl = catalog.timeline(None).unwrap();
    let by = |n: &str| tl.iter().find(|p| p.name == n).unwrap_or_else(|| panic!("falta {n}")).clone();

    let h = by("foto.HEIC");
    assert!(h.thumb.is_some(), "HEIC sin miniatura");
    assert_eq!((h.width, h.height), (Some(64), Some(96)), "el giro del HEIC se aplica una vez");
    assert_eq!(h.date.as_deref(), Some("2024-07-21T18:05:00"));
    assert_eq!(h.date_source, "exif");
    assert!(by("disfrazada.jpg").thumb.is_some());
    let rw = by("raw.DNG");
    assert!(rw.thumb.is_some());
    assert_eq!((rw.width, rw.height), (Some(320), Some(240)));

    let j = by("nueva.JXL");
    assert_eq!((j.width, j.height), (Some(80), Some(60)), "JPEG XL");
    let px = image::open(j.thumb.as_ref().unwrap()).unwrap().to_rgb8().get_pixel(40, 30).0;
    assert!(px[0] > 170 && px[1] < 80 && px[2] < 70, "colores del JPEG XL: {px:?}");
    assert_eq!(by("MOV001.MOD").kind, "video");

    let v = by("clip.mp4");
    assert_eq!(v.date.as_deref(), Some(local(1_700_000_000).as_str()));
    assert_eq!(v.date_source, "video");
    assert!(!v.date_approx);

    let p = by("playa.jpg");
    assert_eq!(p.date.as_deref(), Some(local(1_560_000_000).as_str()));
    assert_eq!(p.date_source, "google");
    assert!(!p.date_approx);
    assert_eq!(p.lat, Some(40.4));
    assert_eq!(by("playa(1).jpg").lat, Some(41.4));
    assert_eq!(by("playa-editado.jpg").lat, Some(40.4));

    // Los originales no cambian.
    assert_eq!(before, fingerprint(&fotos));

    // Re-escanear no añade nada.
    let r2 = scan(&catalog, &vols, &fotos, &opts, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!((r2.added, r2.updated, r2.duplicates), (0, 0, 0), "{r2:?}");
}

#[test]
fn una_version_antigua_sin_miniatura_se_repara() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let data = base.join("perfil/AppFotos");
    let catalog = Catalog::open(&data.join("catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: data.join("miniaturas") };
    let fotos = base.join("D/Fotos");
    write(&fotos.join("foto.heic"), HEIC);
    let vols = FakeVolumes::new();
    vols.connect("USB-1", "Disco", &base.join("D"), true);
    scan(&catalog, &vols, &fotos, &opts, &AtomicBool::new(false), |_| {}).unwrap();

    // Simular un catálogo de la versión anterior: HEIC sin miniatura.
    catalog
        .conn()
        .execute_batch("UPDATE photos SET thumb = NULL, width = NULL, height = NULL; UPDATE files SET meta_ver = 0;")
        .unwrap();
    let r = scan(&catalog, &vols, &fotos, &opts, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(r.added, 0, "{r:?}");
    let tl = catalog.timeline(None).unwrap();
    assert!(tl[0].thumb.is_some());
    assert_eq!(tl[0].width, Some(64));

    // Y solo una vez: el siguiente escaneo ya no lo vuelve a leer.
    let r = scan(&catalog, &vols, &fotos, &opts, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!((r.unchanged, r.updated), (1, 0), "{r:?}");
}

#[test]
fn takeout_mejora_la_fecha_de_una_copia_ya_catalogada() {
    // La misma foto ya estaba en el PC sin fecha; luego llega por Takeout con su .json.
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let data = base.join("perfil/AppFotos");
    let catalog = Catalog::open(&data.join("catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: data.join("miniaturas") };
    let img = jpeg(50, 40, 7);
    write(&base.join("C/Fotos/vieja.jpg"), &img);
    write(&base.join("C/Takeout/vieja.jpg"), &img);
    write(
        &base.join("C/Takeout/vieja.jpg.json"),
        br#"{"title":"vieja.jpg","photoTakenTime":{"timestamp":"1400000000"},"geoData":{"latitude":45.0,"longitude":9.0}}"#,
    );
    let vols = FakeVolumes::new();
    vols.connect("NTFS-1", "Windows", &base.join("C"), false);
    scan(&catalog, &vols, &base.join("C/Fotos"), &opts, &AtomicBool::new(false), |_| {}).unwrap();
    assert!(catalog.timeline(None).unwrap()[0].date_approx);
    let r = scan(&catalog, &vols, &base.join("C/Takeout"), &opts, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(r.duplicates, 1, "{r:?}");
    let tl = catalog.timeline(None).unwrap();
    assert_eq!(tl.len(), 1, "sin duplicados");
    assert_eq!(tl[0].date_source, "google");
    assert_eq!(tl[0].date.as_deref(), Some(local(1_400_000_000).as_str()));
    assert_eq!(tl[0].lat, Some(45.0));
}

#[test]
fn fechas_ya_catalogadas_se_corrigen_sin_perder_las_manuales() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let data = base.join("perfil/AppFotos");
    let db = data.join("catalogo.db");
    let opts = ScanOptions { thumbs_dir: data.join("miniaturas") };
    let fotos = base.join("D/Fotos");
    write(&fotos.join("Screenshot_2023-11-05-14-30-22.png"), &{
        let mut v = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(40, 30))
            .write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png)
            .unwrap();
        v
    });
    write(&fotos.join("corregida 2020-01-01.jpg"), &jpeg(30, 20, 4));
    // Vídeo cuyo móvil guardó la hora local como si fuera UTC: dentro pone 2 h más.
    let name_time = chrono::NaiveDateTime::parse_from_str("2023-11-05 14:30:22", "%Y-%m-%d %H:%M:%S").unwrap();
    use chrono::TimeZone;
    let shifted = chrono::Local.from_local_datetime(&name_time).unwrap().timestamp() + 7200;
    write(&fotos.join("VID_20231105_143022.mp4"), &mp4_with_date(shifted));
    let vols = FakeVolumes::new();
    vols.connect("USB-1", "Disco", &base.join("D"), true);
    {
        let catalog = Catalog::open(&db).unwrap();
        scan(&catalog, &vols, &fotos, &opts, &AtomicBool::new(false), |_| {}).unwrap();
        let tl = catalog.timeline(None).unwrap();
        let by = |n: &str| tl.iter().find(|p| p.name == n).unwrap().clone();
        assert_eq!(by("Screenshot_2023-11-05-14-30-22.png").date.as_deref(), Some("2023-11-05T14:30:22"));
        assert_eq!(by("VID_20231105_143022.mp4").date.as_deref(), Some("2023-11-05T14:30:22"));
        // Simular lo que guardó una versión anterior: fechas mal y una corrección manual.
        let c = catalog.conn();
        c.execute_batch(
            "UPDATE photos SET taken_at = '2026-12-01T10:00:00', date_source = 'file' WHERE kind = 'image';
             UPDATE photos SET taken_at = '2023-11-05T16:30:22', date_source = 'video' WHERE kind = 'video';
             UPDATE files SET meta_ver = 2; DELETE FROM meta WHERE k = 'redate_videos';",
        )
        .unwrap();
        let id = by("corregida 2020-01-01.jpg").id;
        catalog.set_user_date(id, Some("2019-05-05T12:00:00")).unwrap();
    }
    let catalog = Catalog::open(&db).unwrap(); // al abrir: vídeos corregidos
    scan(&catalog, &vols, &fotos, &opts, &AtomicBool::new(false), |_| {}).unwrap(); // fotos releídas
    let tl = catalog.timeline(None).unwrap();
    let by = |n: &str| tl.iter().find(|p| p.name == n).unwrap().clone();
    assert_eq!(by("Screenshot_2023-11-05-14-30-22.png").date.as_deref(), Some("2023-11-05T14:30:22"));
    assert_eq!(by("VID_20231105_143022.mp4").date.as_deref(), Some("2023-11-05T14:30:22"));
    let m = by("corregida 2020-01-01.jpg");
    assert_eq!(m.date.as_deref(), Some("2019-05-05T12:00:00"), "la corrección manual se respeta");
    assert_eq!(m.date_source, "manual");
}
