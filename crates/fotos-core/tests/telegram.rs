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
}
