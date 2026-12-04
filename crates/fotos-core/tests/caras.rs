//! Caras: el modelo carga y, con FOTOS_TEST_CARAS_DIR, reconoce a la misma
//! persona en fotos distintas (archivos <persona>-<algo>.jpg).

use fotos_core::faces::{cosine, open_for_faces, FaceEngine, SAME_PERSON};

#[test]
fn el_modelo_de_caras_carga() {
    let e = FaceEngine::new().unwrap();
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(400, 300, image::Rgb([120, 120, 120])));
    assert!(e.faces(&img).unwrap().is_empty());
    // Las consultas del catálogo funcionan.
    let cat = fotos_core::catalog::Catalog::open_in_memory().unwrap();
    assert!(cat.photos_without_faces(10).unwrap().is_empty());
    assert_eq!(cat.faces_progress().unwrap(), (0, 0));
    let p = cat.new_person().unwrap();
    let q = cat.new_person().unwrap();
    cat.rename_person(q, Some("Mamá")).unwrap();
    cat.merge_persons(p, q).unwrap();
    cat.hide_person(p, true).unwrap();
    cat.remove_photo_from_person(p, 1).unwrap();
    assert!(cat.persons().unwrap().is_empty());
    cat.clear_faces().unwrap();
}

#[test]
fn reconoce_a_la_misma_persona() {
    let Ok(dir) = std::env::var("FOTOS_TEST_CARAS_DIR") else { return };
    let e = FaceEngine::new().unwrap();
    let mut all = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let p = entry.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let Some(person) = name.split('-').next().map(str::to_string) else { continue };
        let img = open_for_faces(&p).unwrap();
        let t = std::time::Instant::now();
        let faces = e.faces(&img).unwrap();
        eprintln!("{name}: {} caras en {:?}", faces.len(), t.elapsed());
        if person == "grupo" {
            assert!(faces.len() >= 2, "{name} debería tener varias caras");
            continue;
        }
        assert!(!faces.is_empty(), "{name} sin caras");
        // La cara más grande de la foto.
        let f = faces.into_iter().max_by(|a, b| (a.bbox[2] * a.bbox[3]).partial_cmp(&(b.bbox[2] * b.bbox[3])).unwrap()).unwrap();
        all.push((person, name, f));
    }
    // Agrupar: las de la misma persona juntas, las de otras aparte.
    let cat = fotos_core::catalog::Catalog::open_in_memory().unwrap();
    let mut cl = fotos_core::faces::Clusterer::load(&cat).unwrap();
    let mut groups = Vec::new();
    for (person, _, f) in &all {
        let id = cat.add_faces(1, &[(f.bbox, f.score, f.embedding.clone())]).unwrap()[0];
        groups.push((person.clone(), cl.assign(&cat, id, &f.embedding).unwrap()));
    }
    for a in &groups {
        for b in &groups {
            assert_eq!(a.0 == b.0, a.1 == b.1, "agrupación: {groups:?}");
        }
    }
    for i in 0..all.len() {
        for j in i + 1..all.len() {
            let s = cosine(&all[i].2.embedding, &all[j].2.embedding);
            eprintln!("{} ~ {} = {s:.3}", all[i].1, all[j].1);
            if all[i].0 == all[j].0 {
                assert!(s >= SAME_PERSON, "{} y {} deberían ser la misma persona ({s})", all[i].1, all[j].1);
            } else {
                assert!(s < SAME_PERSON, "{} y {} no son la misma persona ({s})", all[i].1, all[j].1);
            }
        }
    }
}
