//! Mide cuánto tarda el primer escaneo y el segundo (sin cambios).
//! Uso: cargo run --release --example medir_escaneo -- <carpeta-de-fotos> <carpeta-de-datos>
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use fotos_core::catalog::Catalog;
use fotos_core::scanner::{scan, scan_quick, ScanOptions};
use fotos_core::volume::FakeVolumes;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let fotos = PathBuf::from(&args[1]);
    let datos = PathBuf::from(&args[2]);
    let _ = std::fs::remove_dir_all(&datos);
    std::fs::create_dir_all(&datos).unwrap();
    let cat = Catalog::open(&datos.join("catalogo.sqlite")).unwrap();
    let vols = FakeVolumes::new();
    vols.connect("BENCH", "Prueba", fotos.parent().unwrap(), false);
    let opts = ScanOptions { thumbs_dir: datos.join("miniaturas") };
    let no = AtomicBool::new(false);
    let t = Instant::now();
    let r = scan(&cat, &vols, &fotos, &opts, &no, |_| {}).unwrap();
    println!("primer escaneo: {:.2} s  ({} nuevas)", t.elapsed().as_secs_f64(), r.added);
    let t = Instant::now();
    let r = scan(&cat, &vols, &fotos, &opts, &no, |_| {}).unwrap();
    println!("buscar cambios: {:.3} s  ({} sin cambios)", t.elapsed().as_secs_f64(), r.unchanged);
    let t = Instant::now();
    scan_quick(&cat, &vols, &fotos, &opts, &no, |_| {}).unwrap();
    println!("búsqueda automática: {:.3} s", t.elapsed().as_secs_f64());
    let t = Instant::now();
    let n = cat.timeline(None).unwrap().len();
    println!("lista de fotos ({n}): {:.3} s", t.elapsed().as_secs_f64());
}
