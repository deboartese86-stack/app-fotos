//! Copia de seguridad cifrada en Telegram (gratis y sin límite de espacio).
//!
//! Cómo funciona:
//! - El usuario crea su propio bot de Telegram (con @BotFather) y le escribe
//!   «/start». La copia se guarda en ese chat privado entre el usuario y su bot.
//! - Cada foto o vídeo se **cifra dentro de la app** con la contraseña del
//!   usuario (Argon2id + XChaCha20-Poly1305) antes de salir del dispositivo.
//!   En Telegram solo hay archivos ilegibles con nombres al azar.
//! - Los archivos se trocean en partes de 19 MB (límite de descarga de los
//!   bots de Telegram), así caben vídeos de cualquier tamaño.
//! - Una lista cifrada («índice») dice qué hay subido. Se sube al terminar y
//!   se fija (pin) en el chat; así otro dispositivo con el mismo bot y la misma
//!   contraseña puede ver y restaurar la copia, y nada se sube dos veces.
//! - Los originales solo se LEEN. Nunca se mueven, cambian ni borran.
//!
//! Si se pierde la contraseña, la copia no se puede descifrar.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::{Catalog, PhotoRow};
use crate::{Error, Result};

/// Tamaño de cada parte sin cifrar. Telegram deja a los bots descargar hasta
/// 20 MB por archivo; dejamos margen.
pub const CHUNK: usize = 19 * 1024 * 1024;
const MAGIC_CHUNK: &[u8; 4] = b"AFT1";
const MAGIC_POINTER: &[u8; 4] = b"AFP1";
const CONFIG: &str = "telegram.json";
const LOCAL_INDEX: &str = "telegram-indice.json";
/// Cada cuántos archivos subidos se guarda el índice en Telegram (por si se
/// corta la luz o se cierra la app a mitad).
const INDEX_EVERY: usize = 200;
const M_COST: u32 = 64 * 1024; // 64 MiB
const T_COST: u32 = 3;
const API: &str = "https://api.telegram.org";

fn other<S: Into<String>>(s: S) -> Error {
    Error::Other(s.into())
}

// ---------------------------------------------------------------- cifrado

/// Deriva la clave de 32 bytes a partir de la contraseña.
pub fn derive_key(password: &str, salt: &[u8], m_cost: u32, t_cost: u32) -> Result<[u8; 32]> {
    let params = argon2::Params::new(m_cost, t_cost, 1, Some(32)).map_err(|e| other(e.to_string()))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut key = [0u8; 32];
    a.hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| other(e.to_string()))?;
    Ok(key)
}

fn seal(key: &[u8; 32], aad: &[u8], plain: &[u8], magic: &[u8; 4]) -> Result<Vec<u8>> {
    let c = XChaCha20Poly1305::new(key.into());
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ct = c
        .encrypt(&nonce, Payload { msg: plain, aad })
        .map_err(|_| other("No se pudo cifrar."))?;
    let mut out = Vec::with_capacity(4 + 24 + ct.len());
    out.extend_from_slice(magic);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

fn open(key: &[u8; 32], aad: &[u8], blob: &[u8], magic: &[u8; 4]) -> Result<Vec<u8>> {
    if blob.len() < 4 + 24 + 16 || &blob[..4] != magic {
        return Err(other("El archivo de la copia no es válido."));
    }
    let c = XChaCha20Poly1305::new(key.into());
    let nonce = XNonce::from_slice(&blob[4..28]);
    c.decrypt(nonce, Payload { msg: &blob[28..], aad })
        .map_err(|_| other("Contraseña incorrecta o archivo dañado."))
}

fn chunk_aad(obj: &str, index: usize, last: bool) -> Vec<u8> {
    format!("{obj}:{index}:{}", if last { 1 } else { 0 }).into_bytes()
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    use chacha20poly1305::aead::rand_core::RngCore;
    OsRng.fill_bytes(&mut b);
    hex(&b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// Cabecera del «puntero» (sin cifrar): sal y parámetros de Argon2. El resto
/// va cifrado y dice dónde está el índice.
fn pointer_header(blob: &[u8]) -> Result<(Vec<u8>, u32, u32, &[u8])> {
    if blob.len() < 4 + 16 + 8 || &blob[..4] != MAGIC_POINTER {
        return Err(other("No hay una copia de App Fotos en este chat."));
    }
    let salt = blob[4..20].to_vec();
    let m = u32::from_le_bytes(blob[20..24].try_into().unwrap());
    let t = u32::from_le_bytes(blob[24..28].try_into().unwrap());
    Ok((salt, m, t, &blob[28..]))
}

// ---------------------------------------------------------------- configuración

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    pub token: String,
    pub chat_id: i64,
    pub chat_name: String,
    pub bot_username: String,
    pub salt: String,
    pub key: String,
    pub m_cost: u32,
    pub t_cost: u32,
    /// Subir lo nuevo solo al abrir la app.
    pub auto: bool,
}

impl Config {
    fn key(&self) -> Result<[u8; 32]> {
        unhex(&self.key)
            .and_then(|k| k.try_into().ok())
            .ok_or_else(|| other("Configuración de Telegram dañada."))
    }
}

/// Lee la configuración. El código del bot y la clave se guardan protegidos
/// por el sistema (ver [`crate::secret`]); un archivo antiguo sin proteger se
/// protege solo la primera vez que se lee.
pub fn load_config(data_dir: &Path) -> Option<Config> {
    let s = fs::read_to_string(data_dir.join(CONFIG)).ok()?;
    let stored: Config = serde_json::from_str(&s).ok()?;
    let mut c = stored.clone();
    c.token = crate::secret::unprotect(&stored.token)?;
    c.key = crate::secret::unprotect(&stored.key)?;
    if !crate::secret::is_protected(&stored.token) || !crate::secret::is_protected(&stored.key) {
        let _ = save_config(data_dir, &c);
    }
    Some(c)
}

fn save_config(data_dir: &Path, c: &Config) -> Result<()> {
    fs::create_dir_all(data_dir)?;
    let tmp = data_dir.join(format!("{CONFIG}.tmp"));
    let mut stored = c.clone();
    stored.token = crate::secret::protect(&c.token);
    stored.key = crate::secret::protect(&c.key);
    fs::write(&tmp, serde_json::to_vec_pretty(&stored).unwrap())?;
    fs::rename(tmp, data_dir.join(CONFIG))?;
    Ok(())
}

/// Desconecta este dispositivo (la copia en Telegram no se toca).
pub fn forget(data_dir: &Path) -> Result<()> {
    let _ = fs::remove_file(data_dir.join(CONFIG));
    let _ = fs::remove_file(data_dir.join(LOCAL_INDEX));
    Ok(())
}

pub fn set_auto(data_dir: &Path, auto: bool) -> Result<()> {
    let mut c = load_config(data_dir).ok_or_else(|| other("La copia en Telegram no está configurada."))?;
    c.auto = auto;
    save_config(data_dir, &c)
}

// ---------------------------------------------------------------- índice

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    /// Hash (blake3) del archivo original.
    pub h: String,
    /// Nombre del archivo.
    pub n: String,
    /// Fecha (AAAA-MM-DD…) si se conoce.
    #[serde(default)]
    pub d: Option<String>,
    /// Tamaño en bytes.
    pub s: u64,
    /// Fecha de modificación original (segundos desde 1970).
    #[serde(default)]
    pub m: Option<i64>,
    /// Nanosegundos de esa fecha.
    #[serde(default)]
    pub mn: u32,
    /// Identificador del objeto cifrado (va en el AAD de cada parte).
    pub o: String,
    /// file_id de Telegram de cada parte, en orden.
    pub c: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Index {
    v: u32,
    entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct PointerBody {
    v: u32,
    o: String,
    c: Vec<String>,
    count: usize,
}

fn load_local_index(data_dir: &Path) -> HashMap<String, Entry> {
    fs::read(data_dir.join(LOCAL_INDEX))
        .ok()
        .and_then(|b| serde_json::from_slice::<Index>(&b).ok())
        .map(|i| i.entries.into_iter().map(|e| (e.h.clone(), e)).collect())
        .unwrap_or_default()
}

fn save_local_index(data_dir: &Path, idx: &HashMap<String, Entry>) -> Result<()> {
    let mut entries: Vec<Entry> = idx.values().cloned().collect();
    entries.sort_by(|a, b| a.d.cmp(&b.d).then(a.h.cmp(&b.h)));
    let tmp = data_dir.join(format!("{LOCAL_INDEX}.tmp"));
    fs::write(&tmp, serde_json::to_vec(&Index { v: 1, entries }).unwrap())?;
    fs::rename(tmp, data_dir.join(LOCAL_INDEX))?;
    Ok(())
}

// ---------------------------------------------------------------- API de Telegram

pub struct Bot {
    token: String,
    agent: ureq::Agent,
    api: String,
    chunk: usize,
}

impl Bot {
    pub fn new(token: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(300))
            .timeout_write(Duration::from_secs(600))
            .build();
        // Solo para las pruebas automáticas (un Telegram falso en local).
        let api = std::env::var("APPFOTOS_TELEGRAM_API").unwrap_or_else(|_| API.to_string());
        let chunk = std::env::var("APPFOTOS_TELEGRAM_CHUNK").ok().and_then(|c| c.parse().ok()).unwrap_or(CHUNK);
        Bot { token: token.trim().to_string(), agent, api, chunk }
    }

    fn url(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.api, self.token)
    }

    /// Quita el código del bot de un mensaje de error (las direcciones de
    /// Telegram lo llevan dentro y no debe verse en pantalla).
    fn hide_token(&self, msg: String) -> String {
        if self.token.is_empty() { msg } else { msg.replace(&self.token, "<código del bot>") }
    }

    /// Llama a un método y devuelve `result`. Reintenta si Telegram pide
    /// esperar (429) o si falla la red.
    fn call(&self, method: &str, send: &dyn Fn(&ureq::Agent, &str) -> std::result::Result<ureq::Response, ureq::Error>) -> Result<Value> {
        let mut tries = 0;
        loop {
            tries += 1;
            let r = send(&self.agent, &self.url(method));
            let (body, net_err): (Option<Value>, Option<String>) = match r {
                Ok(resp) => (resp.into_json::<Value>().ok(), None),
                Err(ureq::Error::Status(_, resp)) => (resp.into_json::<Value>().ok(), None),
                Err(e) => (None, Some(self.hide_token(e.to_string()))),
            };
            if let Some(b) = body {
                if b["ok"].as_bool() == Some(true) {
                    return Ok(b["result"].clone());
                }
                let code = b["error_code"].as_i64().unwrap_or(0);
                if code == 429 && tries < 10 {
                    let wait = b["parameters"]["retry_after"].as_u64().unwrap_or(5).min(120);
                    std::thread::sleep(Duration::from_secs(wait + 1));
                    continue;
                }
                if code >= 500 && tries < 4 {
                    std::thread::sleep(Duration::from_secs(3 * tries));
                    continue;
                }
                let desc = b["description"].as_str().unwrap_or("error desconocido").to_string();
                return Err(other(match code {
                    401 | 404 => "El código del bot no es válido. Cópialo otra vez de @BotFather.".to_string(),
                    403 => "El bot no puede escribirte. Abre el bot en Telegram y pulsa «Iniciar».".to_string(),
                    _ => format!("Telegram respondió: {desc}"),
                }));
            }
            if tries < 4 {
                std::thread::sleep(Duration::from_secs(5 * tries));
                continue;
            }
            return Err(other(format!(
                "No hay conexión con Telegram. Comprueba internet. ({})",
                net_err.unwrap_or_default()
            )));
        }
    }

    fn get(&self, method: &str, query: &[(&str, String)]) -> Result<Value> {
        self.call(method, &|a, url| {
            let mut r = a.get(url);
            for (k, v) in query {
                r = r.query(k, v);
            }
            r.call()
        })
    }

    pub fn get_me(&self) -> Result<Value> {
        self.get("getMe", &[])
    }

    /// Envía un archivo como documento y devuelve (message_id, file_id).
    fn send_document(&self, chat_id: i64, filename: &str, data: &[u8]) -> Result<(i64, String)> {
        let boundary = format!("----appfotos{}", random_hex(12));
        let mut body = Vec::with_capacity(data.len() + 1024);
        for (k, v) in [("chat_id", chat_id.to_string()), ("disable_notification", "true".to_string())] {
            write!(body, "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").unwrap();
        }
        write!(
            body,
            "--{boundary}\r\nContent-Disposition: form-data; name=\"document\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .unwrap();
        body.extend_from_slice(data);
        write!(body, "\r\n--{boundary}--\r\n").unwrap();
        let ct = format!("multipart/form-data; boundary={boundary}");
        let r = self.call("sendDocument", &|a, url| a.post(url).set("Content-Type", &ct).send_bytes(&body))?;
        let mid = r["message_id"].as_i64().ok_or_else(|| other("Respuesta rara de Telegram."))?;
        let fid = r["document"]["file_id"]
            .as_str()
            .ok_or_else(|| other("Telegram no guardó el archivo."))?
            .to_string();
        Ok((mid, fid))
    }

    fn download(&self, file_id: &str) -> Result<Vec<u8>> {
        let f = self.get("getFile", &[("file_id", file_id.to_string())])?;
        let path = f["file_path"].as_str().ok_or_else(|| other("Telegram no encuentra un archivo de la copia."))?;
        let url = format!("{}/file/bot{}/{path}", self.api, self.token);
        let mut last = String::new();
        for t in 1..=4u64 {
            match self.agent.get(&url).call() {
                Ok(resp) => {
                    let mut buf = Vec::new();
                    match resp.into_reader().take(64 * 1024 * 1024).read_to_end(&mut buf) {
                        Ok(_) => return Ok(buf),
                        Err(e) => last = self.hide_token(e.to_string()),
                    }
                }
                Err(e) => last = self.hide_token(e.to_string()),
            }
            std::thread::sleep(Duration::from_secs(4 * t));
        }
        Err(other(format!("No se pudo descargar de Telegram: {last}")))
    }

    fn pin(&self, chat_id: i64, message_id: i64) -> Result<()> {
        self.get(
            "pinChatMessage",
            &[
                ("chat_id", chat_id.to_string()),
                ("message_id", message_id.to_string()),
                ("disable_notification", "true".to_string()),
            ],
        )
        .map(|_| ())
    }

    fn send_text(&self, chat_id: i64, text: &str) -> Result<()> {
        self.get("sendMessage", &[("chat_id", chat_id.to_string()), ("text", text.to_string())]).map(|_| ())
    }

    /// file_id del puntero fijado en el chat, si lo hay.
    fn pinned_pointer(&self, chat_id: i64) -> Result<Option<String>> {
        let c = self.get("getChat", &[("chat_id", chat_id.to_string())])?;
        let d = &c["pinned_message"]["document"];
        Ok(d["file_name"]
            .as_str()
            .filter(|n| n.starts_with("appfotos-indice"))
            .and_then(|_| d["file_id"].as_str())
            .map(str::to_string))
    }
}

// ---------------------------------------------------------------- configurar

#[derive(Debug, Serialize, Clone)]
pub struct BotInfo {
    pub username: String,
    pub name: String,
}

/// Paso 1: comprueba el código (token) del bot.
pub fn check_token(token: &str) -> Result<BotInfo> {
    let t = token.trim();
    if !t.contains(':') || t.len() < 20 {
        return Err(other("Ese código no parece de un bot. Debe ser parecido a 123456789:AAH…"));
    }
    let me = Bot::new(t).get_me()?;
    Ok(BotInfo {
        username: me["username"].as_str().unwrap_or_default().to_string(),
        name: me["first_name"].as_str().unwrap_or_default().to_string(),
    })
}

#[derive(Debug, Serialize, Clone)]
pub struct ChatInfo {
    pub chat_id: i64,
    pub name: String,
    /// Ya hay una copia de App Fotos en ese chat (hay que poner la misma contraseña).
    pub has_backup: bool,
}

/// Paso 2: busca el chat privado de la persona que pulsó «Iniciar» en su bot.
pub fn find_chat(token: &str) -> Result<Option<ChatInfo>> {
    let bot = Bot::new(token);
    let ups = bot.get("getUpdates", &[("timeout", "0".into())])?;
    let mut found: Option<(i64, String)> = None;
    for u in ups.as_array().cloned().unwrap_or_default().iter().rev() {
        let m = if u["message"].is_object() { &u["message"] } else { &u["my_chat_member"] };
        let chat = &m["chat"];
        if chat["type"].as_str() == Some("private") {
            if let Some(id) = chat["id"].as_i64() {
                let name = [chat["first_name"].as_str(), chat["last_name"].as_str()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" ");
                found = Some((id, name));
                break;
            }
        }
    }
    let Some((chat_id, name)) = found else { return Ok(None) };
    let has_backup = bot.pinned_pointer(chat_id).ok().flatten().is_some();
    Ok(Some(ChatInfo { chat_id, name, has_backup }))
}

/// Paso 3: guarda la configuración con la contraseña. Si en el chat ya hay
/// una copia, comprueba que la contraseña es la misma y trae su índice.
pub fn setup(data_dir: &Path, token: &str, chat_id: i64, chat_name: &str, password: &str, auto: bool) -> Result<()> {
    if password.chars().count() < 8 {
        return Err(other("La contraseña debe tener al menos 8 caracteres."));
    }
    let bot = Bot::new(token);
    let me = bot.get_me()?;
    let mut cfg = Config {
        token: token.trim().to_string(),
        chat_id,
        chat_name: chat_name.to_string(),
        bot_username: me["username"].as_str().unwrap_or_default().to_string(),
        auto,
        ..Default::default()
    };
    let mut remote: Option<HashMap<String, Entry>> = None;
    if let Some(fid) = bot.pinned_pointer(chat_id)? {
        let blob = bot.download(&fid)?;
        let (salt, m, t, _) = pointer_header(&blob)?;
        let key = derive_key(password, &salt, m, t)?;
        let idx = read_pointer(&bot, &key, &blob)
            .map_err(|_| other("Ya hay una copia en este chat y la contraseña no coincide. Escribe la misma contraseña que usaste la primera vez."))?;
        cfg.salt = hex(&salt);
        cfg.key = hex(&key);
        cfg.m_cost = m;
        cfg.t_cost = t;
        remote = Some(idx);
    } else {
        let salt = unhex(&random_hex(16)).unwrap();
        let key = derive_key(password, &salt, M_COST, T_COST)?;
        cfg.salt = hex(&salt);
        cfg.key = hex(&key);
        cfg.m_cost = M_COST;
        cfg.t_cost = T_COST;
        let _ = bot.send_text(
            chat_id,
            "📷 App Fotos guardará aquí tu copia de seguridad CIFRADA.\n\nNo borres este chat ni los archivos.\nSin tu contraseña nadie puede ver las fotos, ni siquiera Telegram. Si la olvidas, la copia no se puede recuperar.",
        );
    }
    save_config(data_dir, &cfg)?;
    // El índice local empieza con lo que ya haya en este chat (y nada más:
    // un índice de otro bot no serviría).
    let local = remote.unwrap_or_default();
    save_local_index(data_dir, &local)?;
    if local.is_empty() {
        // Deja ya el puntero fijado (vacío) para que otros dispositivos sepan
        // que la copia existe y usen la misma sal.
        write_pointer(&bot, &cfg, &local)?;
    }
    Ok(())
}

fn read_pointer(bot: &Bot, key: &[u8; 32], blob: &[u8]) -> Result<HashMap<String, Entry>> {
    let (_, _, _, rest) = pointer_header(blob)?;
    let body = open(key, b"pointer", rest, MAGIC_CHUNK)?;
    let p: PointerBody = serde_json::from_slice(&body).map_err(|_| other("Índice de la copia dañado."))?;
    let mut data = Vec::new();
    let n = p.c.len();
    for (i, fid) in p.c.iter().enumerate() {
        let part = bot.download(fid)?;
        data.extend(open(key, &chunk_aad(&p.o, i, i + 1 == n), &part, MAGIC_CHUNK)?);
    }
    if n == 0 {
        return Ok(HashMap::new());
    }
    let idx: Index = serde_json::from_slice(&data).map_err(|_| other("Índice de la copia dañado."))?;
    Ok(idx.entries.into_iter().map(|e| (e.h.clone(), e)).collect())
}

/// Sube el índice cifrado y fija un puntero nuevo en el chat.
fn write_pointer(bot: &Bot, cfg: &Config, idx: &HashMap<String, Entry>) -> Result<()> {
    let key = cfg.key()?;
    let mut entries: Vec<Entry> = idx.values().cloned().collect();
    entries.sort_by(|a, b| a.d.cmp(&b.d).then(a.h.cmp(&b.h)));
    let json = serde_json::to_vec(&Index { v: 1, entries }).unwrap();
    let obj = random_hex(16);
    let mut c = Vec::new();
    if !idx.is_empty() {
        let parts: Vec<&[u8]> = json.chunks(bot.chunk).collect();
        let n = parts.len();
        for (i, p) in parts.iter().enumerate() {
            let blob = seal(&key, &chunk_aad(&obj, i, i + 1 == n), p, MAGIC_CHUNK)?;
            c.push(bot.send_document(cfg.chat_id, &format!("af-{}.bin", random_hex(8)), &blob)?.1);
        }
    }
    let body = serde_json::to_vec(&PointerBody { v: 1, o: obj, c, count: idx.len() }).unwrap();
    let mut blob = Vec::new();
    blob.extend_from_slice(MAGIC_POINTER);
    blob.extend(unhex(&cfg.salt).ok_or_else(|| other("Configuración dañada."))?);
    blob.extend_from_slice(&cfg.m_cost.to_le_bytes());
    blob.extend_from_slice(&cfg.t_cost.to_le_bytes());
    blob.extend(seal(&key, b"pointer", &body, MAGIC_CHUNK)?);
    let (mid, _) = bot.send_document(cfg.chat_id, "appfotos-indice.bin", &blob)?;
    let _ = bot.pin(cfg.chat_id, mid);
    Ok(())
}

/// Une el índice de Telegram con el local (otro dispositivo puede haber
/// subido fotos con el mismo bot).
fn sync_index(bot: &Bot, cfg: &Config, data_dir: &Path) -> Result<HashMap<String, Entry>> {
    let mut local = load_local_index(data_dir);
    if let Some(fid) = bot.pinned_pointer(cfg.chat_id)? {
        let blob = bot.download(&fid)?;
        let (salt, ..) = pointer_header(&blob)?;
        if hex(&salt) != cfg.salt {
            return Err(other("La copia de este chat se creó con otra contraseña. Desconecta Telegram y vuelve a configurarlo."));
        }
        let before = local.len();
        local.extend(read_pointer(bot, &cfg.key()?, &blob)?);
        if local.len() != before {
            save_local_index(data_dir, &local)?;
        }
    }
    Ok(local)
}

// ---------------------------------------------------------------- estado

#[derive(Debug, Serialize, Clone, Default)]
pub struct Status {
    pub configured: bool,
    pub bot_username: String,
    pub chat_name: String,
    pub auto: bool,
    /// Fotos y vídeos del catálogo que ya están en Telegram.
    pub uploaded: usize,
    /// Pendientes de subir (con la unidad conectada).
    pub pending: usize,
    pub pending_bytes: u64,
    /// Pendientes cuya unidad está desconectada.
    pub offline: usize,
    /// Total de archivos guardados en Telegram (de todos los dispositivos).
    pub in_cloud: usize,
    pub cloud_bytes: u64,
}

struct Item {
    photo: PhotoRow,
    src: PathBuf,
    size: u64,
}

fn collect(cat: &Catalog, idx: &HashMap<String, Entry>) -> Result<(Vec<Item>, Status)> {
    let mut st = Status::default();
    let mut items = Vec::new();
    let mut photos: Vec<PhotoRow> = cat.timeline(None)?;
    photos.extend(cat.private_timeline()?);
    let mut seen = std::collections::HashSet::new();
    for p in photos {
        if !seen.insert(p.hash.clone()) {
            continue;
        }
        if idx.contains_key(&p.hash) {
            st.uploaded += 1;
            continue;
        }
        let Some(loc) = cat
            .locations(p.id)?
            .into_iter()
            .find(|l| l.connected && Path::new(&l.full_path).is_file())
        else {
            st.offline += 1;
            continue;
        };
        let size = fs::metadata(&loc.full_path).map(|m| m.len()).unwrap_or(0);
        st.pending += 1;
        st.pending_bytes += size;
        items.push(Item { photo: p, src: PathBuf::from(loc.full_path), size });
    }
    st.in_cloud = idx.len();
    st.cloud_bytes = idx.values().map(|e| e.s).sum();
    Ok((items, st))
}

/// Estado sin conexión (con el índice guardado en este dispositivo).
pub fn status(cat: &Catalog, data_dir: &Path) -> Result<Status> {
    let Some(cfg) = load_config(data_dir) else { return Ok(Status::default()) };
    let idx = load_local_index(data_dir);
    let (_, mut st) = collect(cat, &idx)?;
    st.configured = true;
    st.bot_username = cfg.bot_username;
    st.chat_name = cfg.chat_name;
    st.auto = cfg.auto;
    Ok(st)
}

// ---------------------------------------------------------------- subir

#[derive(Debug, Serialize, Clone)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub current: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct UploadReport {
    pub uploaded: usize,
    pub failed: Vec<(String, String)>,
    pub cancelled: bool,
    pub in_cloud: usize,
}

/// Sube a Telegram, cifrado, todo lo que aún no esté. Solo lee los originales.
pub fn upload(
    cat: &Catalog,
    data_dir: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&Progress),
) -> Result<UploadReport> {
    let cfg = load_config(data_dir).ok_or_else(|| other("La copia en Telegram no está configurada."))?;
    let key = cfg.key()?;
    let bot = Bot::new(&cfg.token);
    let mut idx = sync_index(&bot, &cfg, data_dir)?;
    let (items, st) = collect(cat, &idx)?;
    let total = items.len();
    let mut rep = UploadReport::default();
    let mut bytes_done = 0u64;
    let mut since_pointer = 0usize;
    for (i, it) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            rep.cancelled = true;
            break;
        }
        let name = it.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        on_progress(&Progress { done: i, total, current: name.clone(), bytes_done, bytes_total: st.pending_bytes });
        match upload_one(&bot, &cfg, &key, it, &name, cancel, |b| {
            on_progress(&Progress {
                done: i,
                total,
                current: name.clone(),
                bytes_done: bytes_done + b,
                bytes_total: st.pending_bytes,
            })
        }) {
            Ok(Some(e)) => {
                idx.insert(e.h.clone(), e);
                save_local_index(data_dir, &idx)?;
                rep.uploaded += 1;
                since_pointer += 1;
            }
            Ok(None) => {
                rep.cancelled = true;
                break;
            }
            Err(e) => {
                // Sin conexión: no tiene sentido seguir probando con el resto.
                let msg = e.to_string();
                rep.failed.push((it.src.to_string_lossy().into_owned(), msg.clone()));
                if msg.starts_with("No hay conexión") || msg.contains("código del bot") {
                    break;
                }
            }
        }
        bytes_done += it.size;
        if since_pointer >= INDEX_EVERY {
            write_pointer(&bot, &cfg, &idx)?;
            since_pointer = 0;
        }
    }
    if since_pointer > 0 {
        write_pointer(&bot, &cfg, &idx)?;
    }
    rep.in_cloud = idx.len();
    on_progress(&Progress { done: total, total, current: String::new(), bytes_done, bytes_total: st.pending_bytes });
    Ok(rep)
}

/// Sube un archivo troceado y cifrado. `None` si se canceló.
fn upload_one(
    bot: &Bot,
    cfg: &Config,
    key: &[u8; 32],
    it: &Item,
    name: &str,
    cancel: &AtomicBool,
    mut on_bytes: impl FnMut(u64),
) -> Result<Option<Entry>> {
    let mut f = fs::File::open(&it.src)?;
    let md = f.metadata()?;
    let size = md.len();
    let mt = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let mtime = mt.map(|d| d.as_secs() as i64);
    let chunk = bot.chunk;
    let n_chunks = ((size as usize).div_ceil(chunk)).max(1);
    let obj = random_hex(16);
    let mut hasher = blake3::Hasher::new();
    let mut ids = Vec::with_capacity(n_chunks);
    let mut buf = vec![0u8; chunk];
    let mut sent = 0u64;
    for i in 0..n_chunks {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let mut filled = 0;
        while filled < chunk {
            let n = f.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        let last = i + 1 == n_chunks;
        if !last && filled < chunk {
            return Err(other("El archivo cambió mientras se leía."));
        }
        hasher.update(&buf[..filled]);
        let blob = seal(key, &chunk_aad(&obj, i, last), &buf[..filled], MAGIC_CHUNK)?;
        let (_, fid) = bot.send_document(cfg.chat_id, &format!("af-{}.bin", random_hex(8)), &blob)?;
        ids.push(fid);
        sent += filled as u64;
        on_bytes(sent);
    }
    let mut extra = [0u8; 1];
    if f.read(&mut extra)? != 0 || hasher.finalize().to_hex().as_str() != it.photo.hash {
        return Err(other("El archivo cambió desde que se añadió a la app. Se subirá la próxima vez."));
    }
    Ok(Some(Entry {
        h: it.photo.hash.clone(),
        n: name.to_string(),
        d: it.photo.date.clone(),
        s: size,
        m: mtime,
        mn: mt.map(|d| d.subsec_nanos()).unwrap_or(0),
        o: obj,
        c: ids,
    }))
}

// ---------------------------------------------------------------- restaurar

#[derive(Debug, Serialize, Clone, Default)]
pub struct RestorePlan {
    /// Archivos en Telegram que no están en este dispositivo.
    pub missing: usize,
    pub missing_bytes: u64,
    pub in_cloud: usize,
    pub cloud_bytes: u64,
}

fn missing(cat: &Catalog, idx: &HashMap<String, Entry>, all: bool) -> Result<Vec<Entry>> {
    let mut have = std::collections::HashSet::new();
    if !all {
        let mut photos = cat.timeline(None)?;
        photos.extend(cat.private_timeline()?);
        // También las de unidades desconectadas: ya están en algún sitio.
        have.extend(photos.into_iter().map(|p| p.hash));
    }
    let mut v: Vec<Entry> = idx.values().filter(|e| !have.contains(&e.h)).cloned().collect();
    v.sort_by(|a, b| a.d.cmp(&b.d).then(a.n.cmp(&b.n)));
    Ok(v)
}

/// Qué se puede restaurar (consulta Telegram para tener el índice al día).
pub fn restore_plan(cat: &Catalog, data_dir: &Path) -> Result<RestorePlan> {
    let cfg = load_config(data_dir).ok_or_else(|| other("La copia en Telegram no está configurada."))?;
    let bot = Bot::new(&cfg.token);
    let idx = sync_index(&bot, &cfg, data_dir)?;
    let m = missing(cat, &idx, false)?;
    Ok(RestorePlan {
        missing: m.len(),
        missing_bytes: m.iter().map(|e| e.s).sum(),
        in_cloud: idx.len(),
        cloud_bytes: idx.values().map(|e| e.s).sum(),
    })
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct RestoreReport {
    pub restored: usize,
    pub failed: Vec<(String, String)>,
    pub cancelled: bool,
    pub folder: String,
}

pub const RESTORE_DIR: &str = "Restauradas de Telegram";
const MESES: [&str; 12] = [
    "01 enero", "02 febrero", "03 marzo", "04 abril", "05 mayo", "06 junio",
    "07 julio", "08 agosto", "09 septiembre", "10 octubre", "11 noviembre", "12 diciembre",
];

/// Descarga y descifra en `dest/Restauradas de Telegram/<año>/<mes>/` lo que
/// falte en este dispositivo (o todo, con `all`). Nunca sobrescribe nada.
pub fn restore(
    cat: &Catalog,
    data_dir: &Path,
    dest: &Path,
    all: bool,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&Progress),
) -> Result<RestoreReport> {
    let cfg = load_config(data_dir).ok_or_else(|| other("La copia en Telegram no está configurada."))?;
    let key = cfg.key()?;
    let bot = Bot::new(&cfg.token);
    let idx = sync_index(&bot, &cfg, data_dir)?;
    let list = missing(cat, &idx, all)?;
    let root = dest.join(RESTORE_DIR);
    fs::create_dir_all(&root)?;
    let mut rep = RestoreReport { folder: root.to_string_lossy().into_owned(), ..Default::default() };
    let total = list.len();
    let bytes_total: u64 = list.iter().map(|e| e.s).sum();
    let mut bytes_done = 0;
    for (i, e) in list.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            rep.cancelled = true;
            break;
        }
        on_progress(&Progress { done: i, total, current: e.n.clone(), bytes_done, bytes_total });
        match restore_one(&bot, &key, e, &root) {
            Ok(_) => rep.restored += 1,
            Err(err) => {
                let msg = err.to_string();
                rep.failed.push((e.n.clone(), msg.clone()));
                if msg.starts_with("No hay conexión") {
                    break;
                }
            }
        }
        bytes_done += e.s;
    }
    on_progress(&Progress { done: total, total, current: String::new(), bytes_done, bytes_total });
    Ok(rep)
}

fn safe_name(n: &str) -> String {
    let s: String = n
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect::<String>()
        .trim()
        .trim_end_matches('.')
        .to_string();
    if s.is_empty() { "foto".into() } else { s }
}

fn restore_one(bot: &Bot, key: &[u8; 32], e: &Entry, root: &Path) -> Result<PathBuf> {
    let sub = match e.d.as_deref() {
        // Solo «AAAA-MM…» con cifras: nunca se usa otra cosa como nombre de carpeta.
        Some(d) if d.len() >= 7 && d.is_char_boundary(7) && d[..4].chars().all(|c| c.is_ascii_digit()) && d.is_char_boundary(5) => {
            let m: usize = d[5..7].parse().unwrap_or(1);
            root.join(&d[..4]).join(MESES[(m.max(1) - 1).min(11)])
        }
        _ => root.join("Sin fecha"),
    };
    fs::create_dir_all(&sub)?;
    let name = safe_name(&e.n);
    let p = Path::new(&name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let mut target = sub.join(&name);
    let mut k = 1;
    while target.exists() {
        if fs::read(&target).map(|b| blake3::hash(&b).to_hex().as_str() == e.h).unwrap_or(false) {
            return Ok(target); // ya restaurada antes
        }
        target = sub.join(format!("{stem} ({k}){ext}"));
        k += 1;
    }
    let tmp = target.with_extension("appfotos-tmp");
    let res = (|| -> Result<()> {
        let mut out = fs::File::create(&tmp)?;
        let mut h = blake3::Hasher::new();
        let n = e.c.len();
        for (i, fid) in e.c.iter().enumerate() {
            let blob = bot.download(fid)?;
            let plain = open(key, &chunk_aad(&e.o, i, i + 1 == n), &blob, MAGIC_CHUNK)?;
            h.update(&plain);
            out.write_all(&plain)?;
        }
        out.flush()?;
        drop(out);
        if h.finalize().to_hex().as_str() != e.h {
            return Err(other("La foto descargada no coincide con la original."));
        }
        if let Some(m) = e.m {
            let _ = filetime::set_file_mtime(&tmp, filetime::FileTime::from_unix_time(m, e.mn));
        }
        fs::rename(&tmp, &target)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.map(|_| target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuracion_antigua_se_protege_sola() {
        let d = tempfile::tempdir().unwrap();
        let old = Config { token: "123:secreto".into(), key: "ab".repeat(32), chat_id: 7, ..Default::default() };
        fs::write(d.path().join(CONFIG), serde_json::to_vec(&old).unwrap()).unwrap();
        let c = load_config(d.path()).unwrap();
        assert_eq!((c.token.as_str(), c.key.as_str(), c.chat_id), ("123:secreto", old.key.as_str(), 7));
        let disk = fs::read_to_string(d.path().join(CONFIG)).unwrap();
        if cfg!(windows) {
            assert!(!disk.contains("123:secreto") && !disk.contains(&old.key), "{disk}");
        }
        // Se sigue leyendo igual después.
        assert_eq!(load_config(d.path()).unwrap().token, "123:secreto");
    }

    #[test]
    fn cifra_y_descifra() {
        let key = derive_key("contraseña segura", b"0123456789abcdef", 1024, 1).unwrap();
        let blob = seal(&key, &chunk_aad("x", 0, true), b"hola foto", MAGIC_CHUNK).unwrap();
        assert!(!blob.windows(4).any(|w| w == b"hola"));
        assert_eq!(open(&key, &chunk_aad("x", 0, true), &blob, MAGIC_CHUNK).unwrap(), b"hola foto");
        // Otra parte u otro orden: falla.
        assert!(open(&key, &chunk_aad("x", 1, true), &blob, MAGIC_CHUNK).is_err());
        assert!(open(&key, &chunk_aad("x", 0, false), &blob, MAGIC_CHUNK).is_err());
        // Otra contraseña: falla.
        let k2 = derive_key("otra", b"0123456789abcdef", 1024, 1).unwrap();
        assert!(open(&k2, &chunk_aad("x", 0, true), &blob, MAGIC_CHUNK).is_err());
    }

    #[test]
    fn hex_ida_y_vuelta() {
        let b = [0u8, 1, 254, 255];
        assert_eq!(unhex(&hex(&b)).unwrap(), b);
    }
}
