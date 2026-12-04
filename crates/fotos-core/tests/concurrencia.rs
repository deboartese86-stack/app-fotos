//! Varias conexiones al mismo catálogo a la vez (escaneo + interfaz) no deben
//! fallar con «database is locked»: la segunda espera su turno.
use std::time::Duration;

use fotos_core::Catalog;

#[test]
fn dos_conexiones_escriben_sin_bloqueo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalogo.db");
    let escaneo = Catalog::open(&path).unwrap();
    let interfaz = Catalog::open(&path).unwrap();

    // El «escaneo» abre un lote y de momento solo lee (como al mirar si un
    // archivo ya está en el catálogo).
    escaneo.begin().unwrap();
    let _: i64 = escaneo
        .conn()
        .query_row("SELECT count(*) FROM meta", [], |r| r.get(0))
        .unwrap();

    // Mientras, la «interfaz» escribe desde otro hilo: debe esperar, no fallar.
    let h = std::thread::spawn(move || {
        for _ in 0..5 {
            interfaz.next_scan_gen().unwrap();
        }
    });
    std::thread::sleep(Duration::from_millis(500));
    escaneo.next_scan_gen().unwrap();
    escaneo.commit().unwrap();

    // Y el escaneo puede volver a escribir después de que la interfaz lo haya hecho.
    h.join().unwrap();
    escaneo.begin().unwrap();
    escaneo.next_scan_gen().unwrap();
    escaneo.commit().unwrap();
}
