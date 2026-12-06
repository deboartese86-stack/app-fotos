//! Copia cifrada en MEGA, probada con un almacén falso en una carpeta local:
//! cifrada, sin duplicados, sin tocar originales, que sigue donde se quedó
//! tras un corte o al reabrir la app, que avisa cuando la cuenta se llena, y
//! que otro dispositivo con la misma contraseña restaura las mismas fotos.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use fotos_core::catalog::Catalog;
use fotos_core::mega::{self, DirRemote, Remote};
use fotos_core::scanner::{scan, ScanOptions};
use fotos_core::volume::FakeVolumes;

fn jpeg(seed: u8, w: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, 80, |x, y| {
        image::Rgb([(x as u8).wrapping_mul(seed), (y as u8).wrapping_add(seed), seed ^ (x as u8)])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out).encode_image(&img).unwrap();
    out
}

fn put(p: &Path, b: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b).unwrap();
}

fn files_under(p: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = walkdir::WalkDir::new(p)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.path().strip_prefix(p).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(e.path()).unwrap()))
        .collect();
    v.sort();
    v
}

fn datos(r: &DirRemote) -> usize {
    r.list(mega::Dir::Datos).unwrap().len()
}

#[test]
fn copia_cifrada_en_mega_reanudable_y_restaurable() {
    std::env::set_var("APPFOTOS_MEGA_PIECE", "500"); // trocear fotos pequeñas
    let no = AtomicBool::new(false);
    let nada = |_: &mega::Progress| {};
    let t = tempfile::tempdir().unwrap();
    let cloud = DirRemote::new(&t.path().join("nube"), 1 << 40);

    // ---- Dispositivo A (ordenador)
    let pc = t.path().join("pc");
    put(&pc.join("WhatsApp/IMG-20250812-WA0001.jpg"), &jpeg(1, 120));
    put(&pc.join("Copias/IMG-20250812-WA0001.jpg"), &jpeg(1, 120)); // la misma foto
    put(&pc.join("Camara/IMG_20240105_101010.jpg"), &jpeg(2, 120));
    let vols = FakeVolumes::new();
    vols.connect("PC", "PC", &pc, false);
    let data_a = t.path().join("datos-a");
    let cat_a = Catalog::open(&data_a.join("catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: data_a.join("miniaturas") };
    scan(&cat_a, &vols, &pc, &opts, &no, |_| {}).unwrap();
    let originals = files_under(&pc);
    let mtime_before = std::fs::metadata(pc.join("Camara/IMG_20240105_101010.jpg")).unwrap().modified().unwrap();

    let info = mega::login_with(&cloud, &data_a, "deb@example.com", "SESION").unwrap();
    assert!(!info.has_backup);
    // Sin contraseña de copia todavía no está lista.
    assert!(!mega::status(&cat_a, &data_a).unwrap().configured);
    assert!(mega::setup_with(&cloud, &data_a, "corta", true).is_err());
    mega::setup_with(&cloud, &data_a, "mi contraseña larga", true).unwrap();
    let st = mega::status(&cat_a, &data_a).unwrap();
    assert!(st.configured);
    assert_eq!((st.pending, st.uploaded), (2, 0));

    let rep = mega::upload_with(&cloud, &cat_a, &data_a, &no, &nada).unwrap();
    assert_eq!((rep.uploaded, rep.failed.len(), rep.in_cloud, rep.full), (2, 0, 2, false), "{:?}", rep.failed);
    assert_eq!(mega::status(&cat_a, &data_a).unwrap().pending, 0);

    // En la nube nada es legible: ni JPEG, ni nombres de archivo.
    for (name, data) in files_under(&cloud.root) {
        assert!(!name.contains("IMG"), "{name}");
        assert!(!data.windows(3).any(|w| w == [0xFF, 0xD8, 0xFF]), "{name}");
        assert!(!data.windows(3).any(|w| w == b"IMG"), "{name}");
        assert!(!data.windows(4).any(|w| w == b"JFIF"), "{name}");
    }
    assert!(datos(&cloud) > 2, "las fotos deben ir troceadas");
    // Originales intactos.
    assert_eq!(files_under(&pc), originals);
    assert_eq!(std::fs::metadata(pc.join("Camara/IMG_20240105_101010.jpg")).unwrap().modified().unwrap(), mtime_before);

    // «Reabrir la app»: nada nuevo, nada se sube otra vez.
    let puts = cloud.puts.load(Ordering::SeqCst);
    let n_datos = datos(&cloud);
    let rep = mega::upload_with(&cloud, &cat_a, &data_a, &no, &nada).unwrap();
    assert_eq!(rep.uploaded, 0);
    assert_eq!(cloud.puts.load(Ordering::SeqCst), puts);
    assert_eq!(datos(&cloud), n_datos);

    // ---- Corte de internet a mitad de un vídeo grande: al volver sigue
    // donde se quedó (no repite trozos) y no deja duplicados.
    let big = jpeg(9, 2000);
    let n_pieces = big.len().div_ceil(500);
    assert!(n_pieces >= 6, "{n_pieces}");
    put(&pc.join("Camara/VID_20240107.jpg"), &big);
    scan(&cat_a, &vols, &pc, &opts, &no, |_| {}).unwrap();
    let before = cloud.puts.load(Ordering::SeqCst);
    cloud.fail_put_at.store(before + 4, Ordering::SeqCst); // falla el 4.º trozo
    let rep = mega::upload_with(&cloud, &cat_a, &data_a, &no, &nada).unwrap();
    assert_eq!(rep.uploaded, 0);
    assert!(rep.failed[0].1.contains("No hay conexión"), "{:?}", rep.failed);
    assert_eq!(datos(&cloud), n_datos + 3);
    assert_eq!(mega::status(&cat_a, &data_a).unwrap().pending, 1);
    let before = cloud.puts.load(Ordering::SeqCst);
    let rep = mega::upload_with(&cloud, &cat_a, &data_a, &no, &nada).unwrap();
    assert_eq!(rep.uploaded, 1);
    // Solo los trozos que faltaban + el lote del índice.
    assert_eq!(cloud.puts.load(Ordering::SeqCst) - before, n_pieces - 3 + 1);
    assert_eq!(datos(&cloud), n_datos + n_pieces);

    // ---- Parar a mano y continuar después.
    for i in 0..4 {
        put(&pc.join(format!("Camara/IMG_2024010{i}_2.jpg")), &jpeg(20 + i, 200));
    }
    scan(&cat_a, &vols, &pc, &opts, &no, |_| {}).unwrap();
    let stop = AtomicBool::new(false);
    let rep = mega::upload_with(&cloud, &cat_a, &data_a, &stop, &|p: &mega::Progress| {
        if p.bytes_done > 0 {
            stop.store(true, Ordering::SeqCst);
        }
    })
    .unwrap();
    assert!(rep.cancelled);
    assert!(rep.uploaded < 4);
    let rep2 = mega::upload_with(&cloud, &cat_a, &data_a, &no, &nada).unwrap();
    assert_eq!(rep.uploaded + rep2.uploaded, 4);
    assert_eq!(mega::status(&cat_a, &data_a).unwrap().pending, 0);
    let in_cloud = rep2.in_cloud;
    assert_eq!(in_cloud, 7);

    // ---- Dispositivo B (otro teléfono, sin fotos): misma cuenta.
    let data_b = t.path().join("datos-b");
    let cat_b = Catalog::open(&data_b.join("catalogo.db")).unwrap();
    assert!(mega::login_with(&cloud, &data_b, "deb@example.com", "SESION2").unwrap().has_backup);
    let e = mega::setup_with(&cloud, &data_b, "otra contraseña mal", true).unwrap_err();
    assert!(e.to_string().contains("no coincide"), "{e}");
    mega::setup_with(&cloud, &data_b, "mi contraseña larga", true).unwrap();
    let plan = mega::restore_plan_with(&cloud, &cat_b, &data_b).unwrap();
    assert_eq!((plan.missing, plan.in_cloud), (7, 7));
    let dest = t.path().join("restaurar");
    let rep = mega::restore_with(&cloud, &cat_b, &data_b, &dest, false, &no, &nada).unwrap();
    assert_eq!((rep.restored, rep.failed.len()), (7, 0), "{:?}", rep.failed);
    let got = files_under(&dest.join(mega::RESTORE_DIR));
    let cam = got.iter().find(|(n, _)| n.ends_with("IMG_20240105_101010.jpg")).unwrap();
    assert!(cam.0.starts_with("2024/01 enero/"), "{}", cam.0);
    assert_eq!(cam.1, jpeg(2, 120));
    assert!(got.iter().any(|(_, b)| *b == big));
    // Misma fecha de modificación que el original.
    let restored = dest.join(mega::RESTORE_DIR).join(&cam.0);
    assert_eq!(std::fs::metadata(&restored).unwrap().modified().unwrap(), mtime_before);
    // Restaurar otra vez no duplica nada.
    let rep = mega::restore_with(&cloud, &cat_b, &data_b, &dest, false, &no, &nada).unwrap();
    assert_eq!(rep.restored, 7);
    assert_eq!(files_under(&dest.join(mega::RESTORE_DIR)).len(), 7);

    // B sube una foto suya; A la ve en su índice sin subirla otra vez.
    let tel = t.path().join("tel");
    put(&tel.join("DCIM/IMG_20251224_200000.jpg"), &jpeg(77, 120));
    let vols_b = FakeVolumes::new();
    vols_b.connect("TEL", "TEL", &tel, false);
    scan(&cat_b, &vols_b, &tel, &ScanOptions { thumbs_dir: data_b.join("miniaturas") }, &no, |_| {}).unwrap();
    assert_eq!(mega::upload_with(&cloud, &cat_b, &data_b, &no, &nada).unwrap().in_cloud, 8);
    put(&pc.join("De B/IMG_20251224_200000.jpg"), &jpeg(77, 120));
    scan(&cat_a, &vols, &pc, &opts, &no, |_| {}).unwrap();
    let rep = mega::upload_with(&cloud, &cat_a, &data_a, &no, &nada).unwrap();
    assert_eq!((rep.uploaded, rep.in_cloud), (0, 8));

    // Originales de A intactos después de todo.
    let now = files_under(&pc);
    for (n, b) in &originals {
        assert!(now.contains(&(n.clone(), b.clone())), "{n}");
    }
}

#[test]
fn cuenta_llena_avisa_y_no_borra_nada() {
    // Mismo tamaño de trozo que la otra prueba (la variable es de todo el proceso).
    std::env::set_var("APPFOTOS_MEGA_PIECE", "500");
    let no = AtomicBool::new(false);
    let t = tempfile::tempdir().unwrap();
    // 64 MB de margen + sitio para muy poco.
    let cloud = DirRemote::new(&t.path().join("nube"), 64 * 1024 * 1024 + 6000);
    let pc = t.path().join("pc");
    for i in 0..5u8 {
        put(&pc.join(format!("IMG_2025010{i}_1.jpg")), &jpeg(i + 1, 300));
    }
    let vols = FakeVolumes::new();
    vols.connect("PC", "PC", &pc, false);
    let data = t.path().join("datos");
    let cat = Catalog::open(&data.join("catalogo.db")).unwrap();
    scan(&cat, &vols, &pc, &ScanOptions { thumbs_dir: data.join("miniaturas") }, &no, |_| {}).unwrap();
    mega::login_with(&cloud, &data, "deb@example.com", "S").unwrap();
    mega::setup_with(&cloud, &data, "mi contraseña larga", false).unwrap();
    let originals = files_under(&pc);
    let rep = mega::upload_with(&cloud, &cat, &data, &no, &|_| {}).unwrap();
    assert!(rep.full);
    assert!(rep.left > 0);
    assert!(rep.uploaded < 5);
    assert_eq!(files_under(&pc), originals);
    let st = mega::status(&cat, &data).unwrap();
    assert_eq!(st.total, 64 * 1024 * 1024 + 6000);
    assert!(st.pending > 0);
}
