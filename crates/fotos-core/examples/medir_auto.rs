//! Mide la búsqueda automática de fotos nuevas en una biblioteca grande.
//! Uso: cargo run --release --example medir_auto -- <carpeta-de-fotos> <carpeta-de-datos>
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use fotos_core::catalog::Catalog;
use fotos_core::scanner::{hot_dirs, scan, scan_dirs, scan_quick, ScanOptions};
use fotos_core::volume::FakeVolumes;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let fotos = PathBuf::from(&args[1]);
    let datos = PathBuf::from(&args[2]);
    let fresh = !datos.join("catalogo.sqlite").exists();
    std::fs::create_dir_all(&datos).unwrap();
    let cat = Catalog::open(&datos.join("catalogo.sqlite")).unwrap();
    let vols = FakeVolumes::new();
    vols.connect("BENCH", "Prueba", fotos.parent().unwrap(), false);
    let opts = ScanOptions { thumbs_dir: datos.join("miniaturas") };
    let no = AtomicBool::new(false);
    if fresh {
        let t = Instant::now();
        let r = scan(&cat, &vols, &fotos, &opts, &no, |_| {}).unwrap();
        println!("primer escaneo: {:.2} s  ({} nuevas)", t.elapsed().as_secs_f64(), r.added);
    }
    for i in 0..2 {
        let t = Instant::now();
        let r = scan_quick(&cat, &vols, &fotos, &opts, &no, |_| {}).unwrap();
        println!("búsqueda automática {i}: {:.3} s  (+{} nuevas, {} sin cambios)", t.elapsed().as_secs_f64(), r.added, r.unchanged);
    }
    let nueva = fotos.join("DCIM").join(format!("Nueva{}", std::process::id()));
    std::fs::create_dir_all(&nueva).unwrap();
    for i in 0..20 {
        std::fs::write(nueva.join(format!("N{i}.jpg")), format!("nueva {i} {}", std::process::id())).unwrap();
    }
    let t = Instant::now();
    let hot = hot_dirs(&cat, &vols, &fotos);
    let r = scan_dirs(&cat, &vols, &hot, &opts, &no, |_| {}).unwrap();
    println!("primero las carpetas de la cámara y las recientes ({}): {:.3} s  (+{} nuevas)", hot.len(), t.elapsed().as_secs_f64(), r.added);
    for i in 20..40 {
        std::fs::write(nueva.join(format!("N{i}.jpg")), format!("nueva {i} {}", std::process::id())).unwrap();
    }
    let t = Instant::now();
    let r = scan_dirs(&cat, &vols, &[nueva.clone()], &opts, &no, |_| {}).unwrap();
    println!("aviso del sistema en una carpeta: {:.3} s  (+{} nuevas)", t.elapsed().as_secs_f64(), r.added);
    let t = Instant::now();
    let r = scan_quick(&cat, &vols, &fotos, &opts, &no, |_| {}).unwrap();
    println!("con 20 fotos nuevas: {:.3} s  (+{} nuevas)", t.elapsed().as_secs_f64(), r.added);
}
