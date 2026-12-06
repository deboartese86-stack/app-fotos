//! Copia cifrada en Telegram, probada contra un Telegram falso en local:
//! sube cifrado y troceado, sin duplicados, sin tocar originales, y otro
//! dispositivo con la misma contraseña restaura exactamente las mismas fotos.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use fotos_core::catalog::Catalog;
use fotos_core::scanner::{scan, ScanOptions};
use fotos_core::telegram;
use fotos_core::volume::FakeVolumes;

fn jpeg(seed: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(120, 80, |x, y| {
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

#[derive(Default)]
struct Fake {
    files: Vec<(String, String, Vec<u8>)>, // file_id, nombre, bytes
    pinned: Option<usize>,
    throttled: bool,
    /// Simula que se corta la conexión tras tantos archivos guardados.
    fail_after: Option<usize>,
}

fn json(r: tiny_http::Request, v: serde_json::Value) {
    let _ = r.respond(tiny_http::Response::from_string(v.to_string()).with_header(
        "Content-Type: application/json".parse::<tiny_http::Header>().unwrap(),
    ));
}

fn query(url: &str, k: &str) -> Option<String> {
    url.split_once('?')?.1.split('&').find_map(|kv| {
        let (a, b) = kv.split_once('=')?;
        (a == k).then(|| b.to_string())
    })
}

fn start_fake() -> (String, Arc<Mutex<Fake>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", server.server_addr().to_ip().unwrap());
    let st = Arc::new(Mutex::new(Fake::default()));
    let s2 = st.clone();
    std::thread::spawn(move || {
        for mut r in server.incoming_requests() {
            let url = r.url().to_string();
            if let Some(rest) = url.strip_prefix("/file/botTOKEN:123456789abcdefghij/") {
                let id = rest.rsplit('/').next().unwrap().to_string();
                let data = s2.lock().unwrap().files.iter().find(|f| f.0 == id).map(|f| f.2.clone());
                let _ = match data {
                    Some(d) => r.respond(tiny_http::Response::from_data(d)),
                    None => r.respond(tiny_http::Response::empty(404)),
                };
                continue;
            }
            let Some(m) = url.strip_prefix("/botTOKEN:123456789abcdefghij/") else {
                json(r, serde_json::json!({"ok": false, "error_code": 401, "description": "Unauthorized"}));
                continue;
            };
            let method = m.split('?').next().unwrap().to_string();
            let mut f = s2.lock().unwrap();
            match method.as_str() {
                "getMe" => json(r, serde_json::json!({"ok": true, "result": {"username": "fotos_de_deb_bot", "first_name": "Fotos"}})),
                "getUpdates" => json(r, serde_json::json!({"ok": true, "result": [
                    {"update_id": 1, "message": {"chat": {"id": 42, "type": "private", "first_name": "Deb"}, "text": "/start"}}
                ]})),
                "sendMessage" => json(r, serde_json::json!({"ok": true, "result": {"message_id": 0}})),
                "sendDocument" => {
                    // Una vez, Telegram pide esperar: la app debe reintentar.
                    if !f.throttled {
                        f.throttled = true;
                        json(r, serde_json::json!({"ok": false, "error_code": 429, "description": "Too Many Requests", "parameters": {"retry_after": 0}}));
                        continue;
                    }
                    if f.fail_after.is_some_and(|n| f.files.len() >= n) {
                        let _ = r.respond(tiny_http::Response::empty(502));
                        continue;
                    }
                    let ct = r.headers().iter().find(|h| h.field.equiv("Content-Type")).unwrap().value.to_string();
                    let boundary = ct.split("boundary=").nth(1).unwrap().to_string();
                    let mut body = Vec::new();
                    r.as_reader().read_to_end(&mut body).unwrap();
                    let marker = b"name=\"document\"; filename=\"";
                    let pos = body.windows(marker.len()).position(|w| w == marker).unwrap() + marker.len();
                    let end_name = pos + body[pos..].iter().position(|&b| b == b'"').unwrap();
                    let name = String::from_utf8(body[pos..end_name].to_vec()).unwrap();
                    let start = end_name + body[end_name..].windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    let tail = format!("\r\n--{boundary}--\r\n");
                    let data = body[start..body.len() - tail.len()].to_vec();
                    let id = format!("f{}", f.files.len());
                    f.files.push((id.clone(), name.clone(), data));
                    json(r, serde_json::json!({"ok": true, "result": {"message_id": f.files.len() - 1, "document": {"file_id": id, "file_name": name}}}));
                }
                "pinChatMessage" => {
                    f.pinned = query(&url, "message_id").and_then(|m| m.parse().ok());
                    json(r, serde_json::json!({"ok": true, "result": true}));
                }
                "getChat" => {
                    let pm = f.pinned.map(|i| serde_json::json!({"document": {"file_id": f.files[i].0, "file_name": f.files[i].1}}));
                    json(r, serde_json::json!({"ok": true, "result": {"id": 42, "type": "private", "pinned_message": pm}}));
                }
                "getFile" => {
                    let id = query(&url, "file_id").unwrap();
                    json(r, serde_json::json!({"ok": true, "result": {"file_path": format!("documents/{id}")}}));
                }
                _ => json(r, serde_json::json!({"ok": false, "error_code": 400, "description": "?"})),
            }
        }
    });
    (addr, st)
}


#[test]
fn copia_cifrada_en_telegram_y_restaurar_en_otro_dispositivo() {
    let (addr, fake) = start_fake();
    std::env::set_var("APPFOTOS_TELEGRAM_API", &addr);
    std::env::set_var("APPFOTOS_TELEGRAM_CHUNK", "1500"); // trocear fotos pequeñas
    std::env::set_var("APPFOTOS_TELEGRAM_GAP_MS", "0");
    let token = "TOKEN:123456789abcdefghij";
    let no = AtomicBool::new(false);
    let t = tempfile::tempdir().unwrap();

    // ---- Dispositivo A (ordenador)
    let pc = t.path().join("pc");
    put(&pc.join("WhatsApp/IMG-20250812-WA0001.jpg"), &jpeg(1));
    put(&pc.join("Copias/IMG-20250812-WA0001.jpg"), &jpeg(1)); // la misma foto
    put(&pc.join("Camara/IMG_20240105_101010.jpg"), &jpeg(2));
    let vols = FakeVolumes::new();
    vols.connect("PC", "PC", &pc, false);
    let data_a = t.path().join("datos-a");
    let cat_a = Catalog::open(&data_a.join("catalogo.db")).unwrap();
    let opts = ScanOptions { thumbs_dir: data_a.join("miniaturas") };
    scan(&cat_a, &vols, &pc, &opts, &no, |_| {}).unwrap();
    let originals = files_under(&pc);
    let mtime_before = std::fs::metadata(pc.join("Camara/IMG_20240105_101010.jpg")).unwrap().modified().unwrap();

    assert!(telegram::check_token("hola").is_err());
    assert!(telegram::check_token("OTRO:123456789abcdefghij").is_err());
    let bot = telegram::check_token(token).unwrap();
    assert_eq!(bot.username, "fotos_de_deb_bot");
    let chat = telegram::find_chat(token).unwrap().unwrap();
    assert_eq!((chat.chat_id, chat.name.as_str(), chat.has_backup), (42, "Deb", false));
    assert!(telegram::setup(&data_a, token, 42, "Deb", "corta", true).is_err());
    telegram::setup(&data_a, token, 42, "Deb", "mi contraseña larga", true).unwrap();

    let st = telegram::status(&cat_a, &data_a).unwrap();
    assert!(st.configured);
    assert_eq!((st.pending, st.uploaded), (2, 0));
    let rep = telegram::upload(&cat_a, &data_a, &no, |_| {}).unwrap();
    assert_eq!((rep.uploaded, rep.failed.len(), rep.in_cloud), (2, 0, 2), "{:?}", rep.failed);
    assert_eq!(telegram::status(&cat_a, &data_a).unwrap().pending, 0);

    // En Telegram nada es legible: ni JPEG, ni nombres de archivo.
    {
        let f = fake.lock().unwrap();
        assert!(f.files.len() > 4, "las fotos deben ir troceadas");
        for (_, name, data) in &f.files {
            assert!(!name.contains("IMG"), "{name}");
            assert!(!data.windows(3).any(|w| w == [0xFF, 0xD8, 0xFF]));
            assert!(!data.windows(3).any(|w| w == b"IMG"));
            assert!(!data.windows(4).any(|w| w == b"JFIF"));
        }
    }
    // Originales intactos.
    assert_eq!(files_under(&pc), originals);
    assert_eq!(std::fs::metadata(pc.join("Camara/IMG_20240105_101010.jpg")).unwrap().modified().unwrap(), mtime_before);

    // Segunda vez: nada nuevo. Con una foto nueva: solo esa.
    let n_files = fake.lock().unwrap().files.len();
    assert_eq!(telegram::upload(&cat_a, &data_a, &no, |_| {}).unwrap().uploaded, 0);
    assert_eq!(fake.lock().unwrap().files.len(), n_files);
    put(&pc.join("Camara/IMG_20240106_101010.jpg"), &jpeg(3));
    scan(&cat_a, &vols, &pc, &opts, &no, |_| {}).unwrap();
    assert_eq!(telegram::upload(&cat_a, &data_a, &no, |_| {}).unwrap().uploaded, 1);

    // ---- Dispositivo B (otro teléfono, sin fotos): mismo bot
    let data_b = t.path().join("datos-b");
    let cat_b = Catalog::open(&data_b.join("catalogo.db")).unwrap();
    let chat = telegram::find_chat(token).unwrap().unwrap();
    assert!(chat.has_backup);
    let e = telegram::setup(&data_b, token, 42, "Deb", "otra contraseña mal", true).unwrap_err();
    assert!(e.to_string().contains("no coincide"), "{e}");
    telegram::setup(&data_b, token, 42, "Deb", "mi contraseña larga", true).unwrap();
    let plan = telegram::restore_plan(&cat_b, &data_b).unwrap();
    assert_eq!((plan.missing, plan.in_cloud), (3, 3));
    let dest = t.path().join("restaurar");
    let rr = telegram::restore(&cat_b, &data_b, &dest, false, &no, |_| {}).unwrap();
    assert_eq!((rr.restored, rr.failed.len()), (3, 0), "{:?}", rr.failed);
    let got = files_under(&dest.join(telegram::RESTORE_DIR));
    let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        ["2024/01 enero/IMG_20240105_101010.jpg", "2024/01 enero/IMG_20240106_101010.jpg", "2025/08 agosto/IMG-20250812-WA0001.jpg"]
    );
    assert_eq!(got[0].1, jpeg(2));
    assert_eq!(got[2].1, jpeg(1));
    // Fecha de modificación conservada.
    assert_eq!(
        std::fs::metadata(dest.join(telegram::RESTORE_DIR).join("2024/01 enero/IMG_20240105_101010.jpg")).unwrap().modified().unwrap(),
        mtime_before
    );
    // Restaurar otra vez no duplica nada.
    let rr = telegram::restore(&cat_b, &data_b, &dest, true, &no, |_| {}).unwrap();
    assert_eq!(rr.failed.len(), 0);
    assert_eq!(files_under(&dest.join(telegram::RESTORE_DIR)).len(), 3);

    // B añade las restauradas a su app: ya están en Telegram, no se suben otra vez.
    let vols_b = FakeVolumes::new();
    vols_b.connect("TEL", "TEL", &dest, false);
    scan(&cat_b, &vols_b, &dest, &ScanOptions { thumbs_dir: data_b.join("miniaturas") }, &no, |_| {}).unwrap();
    assert_eq!(telegram::status(&cat_b, &data_b).unwrap().uploaded, 3);
    assert_eq!(telegram::upload(&cat_b, &data_b, &no, |_| {}).unwrap().uploaded, 0);

    // ---- Dispositivo C: fotos pequeñas en paquetes, vídeo grande troceado,
    // corte de conexión a mitad y seguir donde se quedó.
    std::env::set_var("APPFOTOS_TELEGRAM_CHUNK", "20000");
    std::env::set_var("APPFOTOS_TELEGRAM_WORKERS", "1");
    let cel = t.path().join("cel");
    for i in 0..6u8 {
        put(&cel.join(format!("DCIM/IMG_2023010{}_101010.jpg", i + 1)), &jpeg(10 + i));
    }
    let big = noise_jpeg(77);
    assert!(big.len() > 60_000, "{}", big.len());
    put(&cel.join("DCIM/IMG_20220101_101010.jpg"), &big);
    let small_sizes: Vec<usize> = (0..6u8).map(|i| jpeg(10 + i).len()).collect();
    assert!(small_sizes.iter().all(|&n| n < 10_000), "{small_sizes:?}");
    let vols_c = FakeVolumes::new();
    vols_c.connect("CEL", "CEL", &cel, false);
    let data_c = t.path().join("datos-c");
    let cat_c = Catalog::open(&data_c.join("catalogo.db")).unwrap();
    scan(&cat_c, &vols_c, &cel, &ScanOptions { thumbs_dir: data_c.join("miniaturas") }, &no, |_| {}).unwrap();
    telegram::setup(&data_c, token, 42, "Deb", "mi contraseña larga", true).unwrap();
    assert_eq!(telegram::status(&cat_c, &data_c).unwrap().pending, 7);

    // Se corta Telegram cuando el archivo grande lleva 2 partes subidas
    // (es el más antiguo y va primero).
    let before = fake.lock().unwrap().files.len();
    fake.lock().unwrap().fail_after = Some(before + 2);
    let mut seen_progress = Vec::new();
    let r1 = telegram::upload(&cat_c, &data_c, &no, |p| seen_progress.push((p.done, p.total))).unwrap();
    assert_eq!(r1.uploaded, 0);
    // Sin conexión: un solo aviso, no uno por foto.
    assert_eq!(r1.failed.len(), 1, "{:?}", r1.failed);
    assert!(r1.failed[0].1.starts_with("No hay conexión"));
    // El avance empieza contando lo que ya estaba (3 de A sincronizadas).
    assert_eq!(seen_progress.first().unwrap(), &(0, 7));
    assert!(seen_progress.windows(2).all(|w| w[1].0 >= w[0].0));
    let after1 = fake.lock().unwrap().files.len();
    assert_eq!(after1, before + 2);
    assert_eq!(std::fs::read_dir(data_c.join("telegram-a-medias")).unwrap().count(), 1);

    // Vuelve la conexión: del grande solo se suben las partes que faltaban,
    // y las 6 pequeñas van juntas en paquetes.
    fake.lock().unwrap().fail_after = None;
    let r2 = telegram::upload(&cat_c, &data_c, &no, |_| {}).unwrap();
    assert_eq!((r2.uploaded, r2.failed.len()), (7, 0), "{:?}", r2.failed);
    let big_parts = big.len().div_ceil(20_000);
    let sent2: Vec<String> = fake.lock().unwrap().files[after1..].iter().map(|x| x.1.clone()).collect();
    let data_msgs = sent2.iter().filter(|n| n.starts_with("af-")).count();
    let pointers = sent2.iter().filter(|n| n.starts_with("appfotos-indice")).count();
    assert_eq!(pointers, 1);
    // partes que faltaban + paquetes + 1 parte del índice: 6 fotos en ≤ 2 mensajes.
    let packs = data_msgs - (big_parts - 2) - 1;
    assert!((1..=2).contains(&packs), "{data_msgs} {big_parts} {sent2:?}");
    assert_eq!(std::fs::read_dir(data_c.join("telegram-a-medias")).unwrap().count(), 0);
    assert_eq!(telegram::status(&cat_c, &data_c).unwrap().pending, 0);
    // Una tercera vez no sube nada.
    let n3 = fake.lock().unwrap().files.len();
    assert_eq!(telegram::upload(&cat_c, &data_c, &no, |_| {}).unwrap().uploaded, 0);
    assert_eq!(fake.lock().unwrap().files.len(), n3);

    // ---- Dispositivo D: recupera todo (paquetes y troceados) idéntico.
    let data_d = t.path().join("datos-d");
    let cat_d = Catalog::open(&data_d.join("catalogo.db")).unwrap();
    telegram::setup(&data_d, token, 42, "Deb", "mi contraseña larga", true).unwrap();
    let dest_d = t.path().join("restaurar-d");
    let rr = telegram::restore(&cat_d, &data_d, &dest_d, false, &no, |_| {}).unwrap();
    assert_eq!((rr.restored, rr.failed.len()), (10, 0), "{:?}", rr.failed);
    let root = dest_d.join(telegram::RESTORE_DIR);
    assert_eq!(std::fs::read(root.join("2022/01 enero/IMG_20220101_101010.jpg")).unwrap(), big);
    for i in 0..6u8 {
        assert_eq!(std::fs::read(root.join(format!("2023/01 enero/IMG_2023010{}_101010.jpg", i + 1))).unwrap(), jpeg(10 + i));
    }
    // Originales del teléfono intactos.
    assert_eq!(std::fs::read(cel.join("DCIM/IMG_20220101_101010.jpg")).unwrap(), big);
}

fn noise_jpeg(seed: u32) -> Vec<u8> {
    let mut x = seed;
    let img = image::RgbImage::from_fn(300, 220, |_, _| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        image::Rgb([x as u8, (x >> 8) as u8, (x >> 16) as u8])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95).encode_image(&img).unwrap();
    out
}
