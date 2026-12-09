//! Gatos y perros: el modelo carga, no ve animales donde no los hay, y con
//! FOTOS_TEST_MASCOTAS_DIR (archivos cat*.jpg y dog*.jpg) los encuentra y dice
//! bien si son gato o perro.

use fotos_core::faces::Clusterer;
use fotos_core::pets::{PetEngine, KIND_CAT, KIND_DOG};

#[test]
fn el_modelo_de_mascotas_carga_y_se_guardan_aparte() {
    let e = PetEngine::new().unwrap();
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(400, 300, image::Rgb([120, 120, 120])));
    assert!(e.pets(&img).unwrap().is_empty());

    let cat = fotos_core::catalog::Catalog::open_in_memory().unwrap();
    // Una cara y un gato en la misma foto: cada uno en su grupo.
    let face = vec![1.0f32; 128];
    let pet = fotos_core::faces::normalize(vec![1.0f32; 1280]);
    let fid = cat.add_faces(7, &[([0.1, 0.1, 0.2, 0.2], 0.9, fotos_core::faces::normalize(face.clone()))]).unwrap()[0];
    let pid = cat.add_pets(7, &[(KIND_CAT, [0.5, 0.5, 0.3, 0.3], 0.8, pet.clone())]).unwrap()[0];
    let mut people = Clusterer::load(&cat).unwrap();
    let mut pets = Clusterer::load_pets(&cat).unwrap();
    let person = people.assign(&cat, fid, &fotos_core::faces::normalize(face)).unwrap();
    let luna = pets.assign_kind(&cat, pid, &pet, KIND_CAT).unwrap();
    assert_ne!(person, luna);
    // Volver a mirar las caras de la foto no borra el gato, ni al revés.
    cat.add_faces(7, &[]).unwrap();
    assert_eq!(cat.assigned_faces_of(true).unwrap().len(), 1);
    // Otra foto del mismo gato va al mismo grupo.
    let pid2 = cat.add_pets(8, &[(KIND_CAT, [0.5, 0.5, 0.3, 0.3], 0.8, pet.clone())]).unwrap()[0];
    let mut pets = Clusterer::load_pets(&cat).unwrap();
    assert_eq!(pets.assign_kind(&cat, pid2, &pet, KIND_CAT).unwrap(), luna);
    // Un perro nuevo, a mano.
    let toby = cat.new_person_kind(KIND_DOG).unwrap();
    cat.rename_person(toby, Some("Toby")).unwrap();
    cat.add_photos_to_person(toby, None, &[9]).unwrap();
    let kinds: Vec<(i64, u8)> = cat.persons().unwrap().iter().map(|p| (p.id, p.kind)).collect();
    // (las fotos 7, 8, 9 no existen en este catálogo vacío: persons() solo
    // lista las que están; basta con que la consulta funcione)
    let _ = kinds;
    cat.clear_faces().unwrap();
    assert!(cat.assigned_faces_of(true).unwrap().is_empty());
}

#[test]
fn encuentra_gatos_y_perros() {
    let Ok(dir) = std::env::var("FOTOS_TEST_MASCOTAS_DIR") else { return };
    let e = PetEngine::new().unwrap();
    let (mut found, mut right, mut total) = (0, 0, 0);
    let mut embs = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let p = entry.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let want = if name.starts_with("cat") { KIND_CAT } else if name.starts_with("dog") { KIND_DOG } else { continue };
        total += 1;
        let img = fotos_core::faces::open_for_faces(&p).unwrap();
        let t = std::time::Instant::now();
        let pets = e.pets(&img).unwrap();
        eprintln!("{name}: {:?} en {:?}", pets.iter().map(|x| (x.kind, x.score)).collect::<Vec<_>>(), t.elapsed());
        if let Some(best) = pets.iter().max_by(|a, b| a.score.partial_cmp(&b.score).unwrap()) {
            found += 1;
            right += (best.kind == want) as i32;
            // La misma foto girada como espejo debe parecerse a sí misma.
            let flipped = e.pets(&img.fliph()).unwrap();
            if let Some(f) = flipped.iter().max_by(|a, b| a.score.partial_cmp(&b.score).unwrap()) {
                embs.push((name.clone(), best.embedding.clone(), f.embedding.clone()));
            }
        }
    }
    eprintln!("encontrados {found}/{total}, bien clasificados {right}/{found}");
    assert!(found * 10 >= total * 8, "pocos animales encontrados");
    assert!(right * 10 >= found * 9, "demasiados gatos/perros confundidos");
    let same = embs.iter().filter(|(_, a, b)| fotos_core::faces::cosine(a, b) >= fotos_core::pets::SAME_PET).count();
    let mut wrong = 0;
    let mut pairs = 0;
    for i in 0..embs.len() {
        for j in i + 1..embs.len() {
            pairs += 1;
            wrong += (fotos_core::faces::cosine(&embs[i].1, &embs[j].1) >= fotos_core::pets::SAME_PET) as usize;
        }
    }
    eprintln!("espejo reconocido {same}/{}, animales distintos juntados {wrong}/{pairs}", embs.len());
    assert!(same * 10 >= embs.len() * 9);
    assert!(wrong * 100 <= pairs * 3);
}
