//! «Qué sale en la foto»: el modelo carga y reconoce fotos reales.
//! Con FOTOS_TEST_IMG_DIR (lo usa GitHub Actions) se prueban fotos de verdad:
//! cada archivo se llama <concepto>-<algo>.jpg (gato, perro, playa, camper).

use fotos_core::content::Tagger;

fn expected(concept: &str) -> Vec<u16> {
    match concept {
        "gato" => vec![281, 282, 283, 284, 285],
        "perro" => (151..=268).collect(),
        "playa" => vec![977, 978, 975, 972, 976],
        "camper" => vec![656, 675, 757, 867],
        _ => vec![],
    }
}

#[test]
fn el_modelo_carga_y_responde() {
    let t = Tagger::new().unwrap();
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(300, 200, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])));
    let start = std::time::Instant::now();
    let tags = t.tags(&img).unwrap();
    eprintln!("etiquetas de prueba: {tags:?} en {:?}", start.elapsed());
    assert!(tags.len() <= 5);
}

#[test]
fn reconoce_fotos_reales() {
    let Ok(dir) = std::env::var("FOTOS_TEST_IMG_DIR") else { return };
    let t = Tagger::new().unwrap();
    let mut fails = Vec::new();
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let concept = name.split('-').next().unwrap().to_string();
        let img = image::open(e.path()).unwrap();
        let tags = t.tags(&img).unwrap();
        let exp = expected(&concept);
        let score: f32 = tags.iter().filter(|(l, _)| exp.contains(l)).map(|(_, s)| s).sum();
        eprintln!("{name}: {tags:?} → {concept} {score:.2}");
        if score < 0.2 {
            fails.push(name);
        }
    }
    assert!(fails.is_empty(), "no reconocidas: {fails:?}");
}
