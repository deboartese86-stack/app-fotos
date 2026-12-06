fn main() {
    let p = std::env::args().nth(1).unwrap();
    let cat = fotos_core::catalog::Catalog::open(std::path::Path::new(&p)).unwrap();
    for _ in 0..2 {
        let t = std::time::Instant::now();
        let v = cat.timeline(None).unwrap();
        let ms = t.elapsed().as_millis();
        let t = std::time::Instant::now();
        let j = serde_json::to_string(&v).unwrap();
        println!("{} fotos: consulta {} ms, JSON {} ms ({} KB)", v.len(), ms, t.elapsed().as_millis(), j.len() / 1024);
    }
    let t = std::time::Instant::now();
    let v = cat.volumes().unwrap();
    println!("unidades: {} ms ({})", t.elapsed().as_millis(), v.len());
}
