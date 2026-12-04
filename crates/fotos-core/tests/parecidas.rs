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
