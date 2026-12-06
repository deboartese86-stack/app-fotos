//! Fotos parecidas: ráfagas casi iguales se agrupan; fotos distintas o
//! separadas en el tiempo no.

use fotos_core::catalog::Catalog;
use fotos_core::thumbs::dhash;

fn add(cat: &Catalog, id: i64, date: &str, h: i64, sharp: f64) {
    cat.conn().execute(
        "INSERT INTO photos (id, hash, kind, taken_at, date_source, thumb, sharpness, dhash) VALUES (?1, ?2, 'image', ?3, 'exif', 't', ?4, ?5)",
        rusqlite::params![id, format!("h{id}"), date, sharp, h],
    ).unwrap();
    cat.conn().execute(
        "INSERT INTO files (volume_id, rel_path, size, mtime_ns, photo_id, status, scan_gen) VALUES (1, ?1, 1, 0, ?2, 'ok', 1)",
        rusqlite::params![format!("f{id}.jpg"), id],
    ).unwrap();
}

#[test]
fn agrupa_rafagas() {
    let cat = Catalog::open_in_memory().unwrap();
    cat.conn().execute("INSERT INTO volumes (id, key, label, mount_root, removable, connected) VALUES (1, 'k', 'C', '/', 0, 1)", []).unwrap();
    let a = 0x0F0F_0F0F_0F0F_0F0Fi64;
    add(&cat, 1, "2025-08-12T10:00:00", a, 10.0);
    add(&cat, 2, "2025-08-12T10:00:02", a ^ 0b111, 50.0); // casi igual, más nítida
    add(&cat, 3, "2025-08-12T10:00:05", a ^ 0b1, 20.0);
    add(&cat, 4, "2025-08-12T10:00:07", !a, 30.0); // otra cosa
    add(&cat, 5, "2025-08-12T18:00:00", a, 30.0); // mismo aspecto, otra hora
    let g = cat.similar_groups(90, 10).unwrap();
    assert_eq!(g, vec![vec![2, 3, 1]]);
    cat.mark_similar_ok(&[1, 2, 3]).unwrap();
    assert!(cat.similar_groups(90, 10).unwrap().is_empty());
}

#[test]
fn huella_parecida_en_imagenes_parecidas() {
    let base = image::RgbImage::from_fn(200, 150, |x, y| image::Rgb([(x + y) as u8, (x * 2) as u8, 90]));
    let mut otra = base.clone();
    for p in otra.pixels_mut() { p[0] = p[0].saturating_add(6); }
    let distinta = image::RgbImage::from_fn(200, 150, |x, y| image::Rgb([(255 - x) as u8, (y * 3) as u8, 10]));
    let (h1, h2, h3) = (dhash(&base.into()), dhash(&otra.into()), dhash(&distinta.into()));
    assert!(((h1 ^ h2) as u64).count_ones() <= 4);
    assert!(((h1 ^ h3) as u64).count_ones() > 10);
}

// ---------- la misma foto en otra calidad ----------

#[allow(clippy::too_many_arguments)]
fn add_v(cat: &Catalog, id: i64, date: &str, src: &str, d: i64, p: i64, w: i64, h: i64, size: i64) {
    cat.conn().execute(
        "INSERT INTO photos (id, hash, kind, taken_at, date_source, thumb, sharpness, dhash, phash, width, height)
         VALUES (?1, ?2, 'image', ?3, ?4, 't', 50, ?5, ?6, ?7, ?8)",
        rusqlite::params![id, format!("h{id}"), date, src, d, p, w, h],
    ).unwrap();
    cat.conn().execute(
        "INSERT INTO files (volume_id, rel_path, size, mtime_ns, photo_id, status, scan_gen) VALUES (1, ?1, ?2, 0, ?3, 'ok', 1)",
        rusqlite::params![format!("f{id}.jpg"), size, id],
    ).unwrap();
}

fn cat_v() -> Catalog {
    let cat = Catalog::open_in_memory().unwrap();
    cat.conn().execute("INSERT INTO volumes (id, key, label, mount_root, removable, connected) VALUES (1, 'k', 'C', '/', 0, 1)", []).unwrap();
    cat
}

#[test]
fn reconoce_copias_de_whatsapp_google_y_editadas() {
    let cat = cat_v();
    let (d, p) = (0x5A3C_9F01_77E2_0B4Di64, 0x1234_5678_9ABC_DEF1i64);
    // Original de la cámara.
    add_v(&cat, 1, "2025-08-12T10:00:00", "exif", d, p, 4000, 3000, 4_000_000);
    // WhatsApp: sin EXIF (fecha del archivo, días después), más pequeña.
    add_v(&cat, 2, "2025-08-20T21:13:05", "file", d ^ 0b1011, p ^ 0b110, 1600, 1200, 180_000);
    // Google Fotos: misma hora con otra zona horaria, comprimida.
    add_v(&cat, 3, "2025-08-12T08:00:00", "google", d ^ 0b1, p ^ 0b1000, 4000, 3000, 1_200_000);
    // Editada en el móvil (más brillo), girada: medidas al revés.
    add_v(&cat, 4, "2025-08-12T10:00:00", "exif", d ^ (0b111 << 20), p ^ (0b11 << 40), 3000, 4000, 2_500_000);
    // Se parece en una huella pero no en la otra: otra foto.
    add_v(&cat, 5, "2023-01-01T12:00:00", "file", d ^ 0b10, !p, 4000, 3000, 3_000_000);
    // Misma escena, otra hora del mismo día: otra foto aunque se parezca.
    add_v(&cat, 6, "2025-08-12T13:20:00", "exif", d ^ (0b1111 << 30), p ^ (1 << 50), 4000, 3000, 4_100_000);
    // Recorte (otra proporción): otra foto.
    add_v(&cat, 7, "2025-09-01T09:00:00", "file", d, p, 3000, 3000, 900_000);
    let g = cat.similar().unwrap();
    let versions: Vec<_> = g.iter().filter(|x| x.kind == "version").collect();
    assert_eq!(versions.len(), 1, "{g:?}");
    // Mejor calidad primero: más píxeles y, si empatan, el archivo más grande.
    assert_eq!(versions[0].ids, vec![1, 4, 3, 2]);
    // «No son la misma»: desaparecen de la lista; las fotos no se tocan.
    cat.mark_similar_ok(&versions[0].ids).unwrap();
    assert!(cat.similar().unwrap().iter().all(|x| x.kind != "version"));
}

#[test]
fn una_foto_sin_huella_nunca_se_agrupa() {
    let cat = cat_v();
    add_v(&cat, 1, "2025-08-12T10:00:00", "exif", 0, 0, 4000, 3000, 1);
    add_v(&cat, 2, "2025-08-12T10:00:01", "exif", 0, 0, 4000, 3000, 1);
    assert!(cat.similar().unwrap().is_empty());
}

#[test]
fn copia_reducida_y_comprimida_da_huellas_cercanas() {
    use fotos_core::thumbs::{dhash, phash};
    use image::DynamicImage;
    let base = image::RgbImage::from_fn(1200, 900, |x, y| {
        let c = ((x as f32 / 70.0).sin() * 60.0 + (y as f32 / 45.0).cos() * 60.0 + 128.0) as u8;
        let r = if (x as i64 - 400).pow(2) + (y as i64 - 350).pow(2) < 150 * 150 { 230 } else { c };
        image::Rgb([r, c / 2 + (x / 10) as u8, 255 - c])
    });
    // «WhatsApp»: más pequeña y JPEG con mucha compresión.
    let small = DynamicImage::ImageRgb8(base.clone()).resize(640, 640, image::imageops::FilterType::Triangle);
    let mut jpg = Vec::new();
    small.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 45)).unwrap();
    let wa = image::load_from_memory(&jpg).unwrap();
    let otra = DynamicImage::ImageRgb8(image::RgbImage::from_fn(1200, 900, |x, y| image::Rgb([(y / 4) as u8, (x / 5) as u8, ((x * y) / 3000) as u8])));
    let base = DynamicImage::ImageRgb8(base);
    let bits = |a: i64, b: i64| ((a ^ b) as u64).count_ones();
    assert!(bits(dhash(&base), dhash(&wa)) <= 8 && bits(phash(&base), phash(&wa)) <= 8);
    assert!(bits(dhash(&base), dhash(&otra)) > 8 || bits(phash(&base), phash(&otra)) > 8);
    assert_ne!(phash(&base), 0);
}

#[test]
fn rapido_con_muchas_fotos() {
    let cat = cat_v();
    cat.conn().execute_batch("BEGIN").unwrap();
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as i64 };
    for id in 1..=20_000 {
        let (d, p) = (next(), next() | 1);
        add_v(&cat, id, &format!("2020-01-01T{:02}:{:02}:{:02}", (id / 3600) % 24, (id / 60) % 60, id % 60), "file", d, p, 4000, 3000, 1000);
    }
    cat.conn().execute_batch("COMMIT").unwrap();
    let t = std::time::Instant::now();
    let g = cat.similar().unwrap();
    assert!(g.iter().all(|x| x.kind != "version"), "huellas al azar no deberían parecerse");
    assert!(t.elapsed().as_secs() < 10, "{:?}", t.elapsed());
}
