//! Pasar fotos del teléfono al ordenador por la red de casa (WiFi, hotspot o
//! anclaje USB), sin internet ni nube.
//!
//! - El ordenador «recibe»: escucha en el puerto [`PORT`] y responde a la
//!   búsqueda por la red (UDP [`DISCOVERY_PORT`]). Muestra un código de 6 cifras.
//! - El teléfono «envía»: encuentra el ordenador, pide el código y manda cada
//!   foto. El ordenador la guarda en `<carpeta>/<año>/<mes>/`, comprueba que ha
//!   llegado entera (hash) y responde. Nada se borra del teléfono.

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

pub const PORT: u16 = 47800;
pub const DISCOVERY_PORT: u16 = 47801;
const HELLO: &[u8] = b"APPFOTOS-BUSCA";
const MANIFEST: &str = ".appfotos-recibidas";
/// Tras tantos códigos incorrectos se deja de aceptar nada (hay que empezar de nuevo
/// en el ordenador, con un código nuevo). Evita que alguien de la red lo adivine.
const MAX_BAD_CODES: usize = 10;
const MAX_CONNECTIONS: usize = 8;
const MAX_FILE: u64 = 16 * 1024 * 1024 * 1024;
const MAX_LINE: u64 = 8 * 1024;

/// Código aleatorio de 6 cifras (usa la aleatoriedad del sistema operativo).
pub fn new_code() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut v: u64 = 0;
    for i in 0..4u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        v ^= h.finish();
    }
    format!("{:06}", v % 1_000_000)
}

/// Nombre de archivo seguro: sin carpetas ni caracteres prohibidos en Windows.
fn safe_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut n: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    n = n.trim().trim_end_matches(['.', ' ']).to_string();
    let stem = n.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    if n.is_empty() || n.starts_with('.') || reserved.contains(&stem.as_str()) || n.chars().count() > 200 {
        let ext = Path::new(&n).extension().map(|e| e.to_string_lossy().chars().take(8).collect::<String>()).unwrap_or_default();
        n = if ext.is_empty() { "foto".into() } else { format!("foto.{ext}") };
    }
    n
}
/// ¿Es una foto o un vídeo que la app conoce (por la extensión)?
fn is_media_name(name: &str) -> bool {
    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    crate::metadata::IMAGE_EXT.contains(&ext.as_str()) || crate::metadata::VIDEO_EXT.contains(&ext.as_str())
}

const MESES: [&str; 12] = [
    "01 enero", "02 febrero", "03 marzo", "04 abril", "05 mayo", "06 junio",
    "07 julio", "08 agosto", "09 septiembre", "10 octubre", "11 noviembre", "12 diciembre",
];

#[derive(Debug, Clone, Serialize)]
pub struct Received {
    pub name: String,
    pub path: String,
    pub duplicate: bool,
}

pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Ordenador".into())
}

/// IPs locales (para mostrarlas por si la búsqueda automática no funciona).
pub fn local_ips() -> Vec<String> {
    // Truco habitual: «conectar» un socket UDP (no envía nada) para saber la IP de salida.
    let mut v = Vec::new();
    for target in ["192.168.1.1:80", "10.0.0.1:80", "172.20.10.1:80", "8.8.8.8:80"] {
        if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
            if s.connect(target).is_ok() {
                if let Ok(a) = s.local_addr() {
                    let ip = a.ip().to_string();
                    if !a.ip().is_loopback() && !a.ip().is_unspecified() && !v.contains(&ip) {
                        v.push(ip);
                    }
                }
            }
        }
    }
    v
}

// ---------------- ordenador: recibir ----------------

pub struct Receiver {
    stop: Arc<AtomicBool>,
}

impl Receiver {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Empieza a recibir en segundo plano. `on_file` se llama con cada foto recibida.
pub fn start_receiver(
    dest: PathBuf,
    code: String,
    on_file: impl Fn(Received) + Send + Sync + 'static,
) -> std::io::Result<Receiver> {
    let listener = TcpListener::bind(("0.0.0.0", PORT))?;
    listener.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    fs::create_dir_all(&dest)?;
    let known: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(
        fs::read_to_string(dest.join(MANIFEST))
            .map(|s| s.lines().filter_map(|l| l.split('\t').next()).map(str::to_string).collect())
            .unwrap_or_default(),
    ));
    let on_file = Arc::new(on_file);
    let bad = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));

    // Responder a «¿hay algún ordenador con App Fotos?»
    if let Ok(udp) = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)) {
        let stop2 = stop.clone();
        let _ = udp.set_read_timeout(Some(Duration::from_millis(500)));
        std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            while !stop2.load(Ordering::SeqCst) {
                if let Ok((n, from)) = udp.recv_from(&mut buf) {
                    if &buf[..n] == HELLO {
                        let _ = udp.send_to(format!("APPFOTOS\t{}\t{}", computer_name(), PORT).as_bytes(), from);
                    }
                }
            }
        });
    }

    let stop2 = stop.clone();
    std::thread::spawn(move || {
        while !stop2.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                        let _ = respond(&mut stream, "503 Service Unavailable", "ocupado");
                        continue;
                    }
                    active.fetch_add(1, Ordering::SeqCst);
                    let (dest, code, known, on_file, bad, active) =
                        (dest.clone(), code.clone(), known.clone(), on_file.clone(), bad.clone(), active.clone());
                    std::thread::spawn(move || {
                        let _ = handle(stream, &dest, &code, &known, &*on_file, &bad);
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(150)),
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    });
    Ok(Receiver { stop })
}

fn respond(s: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

fn handle(
    stream: TcpStream,
    dest: &Path,
    code: &str,
    known: &Mutex<HashSet<String>>,
    on_file: &dyn Fn(Received),
    bad: &AtomicUsize,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    let mut out = stream.try_clone()?;
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    r.by_ref().take(MAX_LINE).read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut h = std::collections::HashMap::new();
    for _ in 0..32 {
        let mut l = String::new();
        if r.by_ref().take(MAX_LINE).read_line(&mut l)? == 0 {
            break;
        }
        let l = l.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            h.insert(k.trim().to_ascii_lowercase(), percent_decode(v.trim()));
        }
    }
    if bad.load(Ordering::SeqCst) >= MAX_BAD_CODES {
        return respond(&mut out, "403 Forbidden", "bloqueado");
    }
    if h.get("x-code").map(String::as_str) != Some(code) {
        bad.fetch_add(1, Ordering::SeqCst);
        return respond(&mut out, "403 Forbidden", "codigo");
    }
    match path.as_str() {
        "/hola" => respond(&mut out, "200 OK", &computer_name()),
        "/tiene" => {
            let hash = h.get("x-hash").cloned().unwrap_or_default();
            let has = known.lock().unwrap().contains(&hash);
            respond(&mut out, "200 OK", if has { "si" } else { "no" })
        }
        "/foto" => {
            let len: u64 = h.get("content-length").and_then(|x| x.parse().ok()).unwrap_or(0);
            let hash = h.get("x-hash").cloned().unwrap_or_default();
            if len == 0 || len > MAX_FILE || hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return respond(&mut out, "400 Bad Request", "datos");
            }
            if crate::space::available(dest).is_some_and(|f| f < len + 200 * 1024 * 1024) {
                return respond(&mut out, "507 Insufficient Storage", "sin espacio");
            }
            let name = safe_name(&h.get("x-name").cloned().unwrap_or_default());
            if !is_media_name(&name) {
                // Solo fotos y vídeos: nunca programas, accesos directos ni otros archivos.
                return respond(&mut out, "415 Unsupported Media Type", "tipo");
            }
            let date = h.get("x-date").cloned().unwrap_or_default();
            let sub = if date.len() >= 7 && date.is_char_boundary(7) && date[..4].chars().all(|c| c.is_ascii_digit()) && date.is_char_boundary(5) {
                let m: usize = date[5..7].parse().unwrap_or(1);
                format!("{}/{}", &date[..4], MESES[(m.max(1) - 1).min(11)])
            } else {
                "Sin fecha".into()
            };
            if known.lock().unwrap().contains(&hash) {
                // Leer y descartar el cuerpo.
                std::io::copy(&mut r.by_ref().take(len), &mut std::io::sink())?;
                on_file(Received { name, path: String::new(), duplicate: true });
                return respond(&mut out, "200 OK", "ya");
            }
            let dir = dest.join(&sub);
            fs::create_dir_all(&dir)?;
            let p = Path::new(&name);
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
            let mut final_name = name.clone();
            let mut n = 1;
            while dir.join(&final_name).exists() {
                final_name = format!("{stem} ({n}){ext}");
                n += 1;
            }
            let target = dir.join(&final_name);
            let tmp = target.with_extension("appfotos-tmp");
            let mut f = fs::File::create(&tmp)?;
            let mut hasher = blake3::Hasher::new();
            let mut left = len;
            let mut buf = vec![0u8; 1 << 16];
            while left > 0 {
                let want = left.min(buf.len() as u64) as usize;
                let n = r.read(&mut buf[..want])?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                f.write_all(&buf[..n])?;
                left -= n as u64;
            }
            drop(f);
            if left != 0 || hasher.finalize().to_hex().as_str() != hash {
                let _ = fs::remove_file(&tmp);
                return respond(&mut out, "400 Bad Request", "incompleta");
            }
            if let Some(ms) = h.get("x-mtime").and_then(|x| x.parse::<i64>().ok()) {
                let _ = filetime::set_file_mtime(&tmp, filetime::FileTime::from_unix_time(ms / 1000, 0));
            }
            fs::rename(&tmp, &target)?;
            {
                let mut k = known.lock().unwrap();
                k.insert(hash.clone());
                if let Ok(mut m) = fs::OpenOptions::new().create(true).append(true).open(dest.join(MANIFEST)) {
                    let _ = writeln!(m, "{hash}\t{sub}/{final_name}");
                }
            }
            on_file(Received { name: final_name, path: target.to_string_lossy().into_owned(), duplicate: false });
            respond(&mut out, "200 OK", "ok")
        }
        _ => respond(&mut out, "404 Not Found", ""),
    }
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.() ".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------- teléfono: enviar ----------------

#[derive(Debug, Clone, Serialize)]
pub struct Computer {
    pub name: String,
    pub addr: String,
}

/// Busca ordenadores con App Fotos en modo «Recibir» en la misma red.
pub fn discover(wait: Duration) -> Vec<Computer> {
    let mut found: Vec<Computer> = Vec::new();
    let Ok(s) = UdpSocket::bind("0.0.0.0:0") else { return found };
    let _ = s.set_broadcast(true);
    let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
    let deadline = std::time::Instant::now() + wait;
    let mut targets: Vec<String> = vec![format!("255.255.255.255:{DISCOVERY_PORT}")];
    // También el «broadcast» de la propia red (/24), que algunos routers prefieren.
    for ip in local_ips() {
        if let Some((a, _)) = ip.rsplit_once('.') {
            targets.push(format!("{a}.255:{DISCOVERY_PORT}"));
        }
    }
    let mut buf = [0u8; 256];
    while std::time::Instant::now() < deadline {
        for t in &targets {
            let _ = s.send_to(HELLO, t);
        }
        while let Ok((n, from)) = s.recv_from(&mut buf) {
            let msg = String::from_utf8_lossy(&buf[..n]).into_owned();
            let parts: Vec<&str> = msg.split('\t').collect();
            if parts.len() == 3 && parts[0] == "APPFOTOS" {
                let addr = format!("{}:{}", from.ip(), parts[2]);
                if !found.iter().any(|c| c.addr == addr) {
                    found.push(Computer { name: parts[1].to_string(), addr });
                }
            }
        }
    }
    found
}

fn connect(addr: &str) -> std::io::Result<TcpStream> {
    let a: SocketAddr = if addr.contains(':') { addr.parse() } else { format!("{addr}:{PORT}").parse() }
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Dirección no válida"))?;
    let s = TcpStream::connect_timeout(&a, Duration::from_secs(5))?;
    s.set_read_timeout(Some(Duration::from_secs(120)))?;
    s.set_write_timeout(Some(Duration::from_secs(120)))?;
    Ok(s)
}

fn read_response(s: TcpStream) -> std::io::Result<(u16, String)> {
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let code: u16 = line.split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
    let mut len = 0usize;
    loop {
        let mut l = String::new();
        if r.read_line(&mut l)? == 0 {
            break;
        }
        let l = l.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.strip_prefix("Content-Length:") {
            len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok((code, String::from_utf8_lossy(&body).into_owned()))
}

/// Comprueba el código. Devuelve el nombre del ordenador.
pub fn hello(addr: &str, code: &str) -> std::result::Result<String, String> {
    let mut s = connect(addr).map_err(|e| format!("No se puede conectar con el ordenador: {e}"))?;
    write!(s, "GET /hola HTTP/1.1\r\nX-Code: {code}\r\nContent-Length: 0\r\n\r\n").map_err(|e| e.to_string())?;
    match read_response(s).map_err(|e| e.to_string())? {
        (200, name) => Ok(name),
        (403, b) if b == "bloqueado" => Err("Demasiados intentos. En el ordenador pulsa «Terminar» y vuelve a empezar para tener un código nuevo.".into()),
        (403, _) => Err("El código no es correcto.".into()),
        (c, b) => Err(format!("Respuesta inesperada ({c}) {b}")),
    }
}

/// Envía un archivo. `Ok(true)` si se guardó, `Ok(false)` si el ordenador ya lo tenía.
pub fn send_file(addr: &str, code: &str, path: &Path, hash: &str, date: Option<&str>) -> std::result::Result<bool, String> {
    let e = |x: std::io::Error| x.to_string();
    let mut f = fs::File::open(path).map_err(e)?;
    let md = f.metadata().map_err(e)?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut s = connect(addr).map_err(e)?;
    write!(
        s,
        "POST /foto HTTP/1.1\r\nX-Code: {code}\r\nX-Name: {}\r\nX-Hash: {hash}\r\nX-Date: {}\r\nX-Mtime: {mtime}\r\nContent-Length: {}\r\n\r\n",
        percent_encode(&name),
        date.unwrap_or(""),
        md.len()
    )
    .map_err(e)?;
    std::io::copy(&mut f, &mut s).map_err(e)?;
    s.flush().map_err(e)?;
    match read_response(s).map_err(e)? {
        (200, b) if b == "ya" => Ok(false),
        (200, _) => Ok(true),
        (403, _) => Err("El código no es correcto.".into()),
        (507, _) => Err("El ordenador no tiene espacio suficiente.".into()),
        (415, _) => Err("El ordenador solo acepta fotos y vídeos.".into()),
        (c, b) => Err(format!("El ordenador respondió {c}: {b}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enviar_y_recibir() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("IMG-20250812-WA0001 mamá.jpg");
        fs::write(&src, b"foto de prueba").unwrap();
        let hash = blake3::hash(b"foto de prueba").to_hex().to_string();
        let dest = t.path().join("recibidas");
        let got = Arc::new(Mutex::new(Vec::new()));
        let g2 = got.clone();
        let rx = start_receiver(dest.clone(), "123456".into(), move |r| g2.lock().unwrap().push(r)).unwrap();
        let addr = format!("127.0.0.1:{PORT}");
        assert!(hello(&addr, "000000").is_err());
        assert_eq!(hello(&addr, "123456").unwrap(), computer_name());
        assert!(send_file(&addr, "123456", &src, &hash, Some("2025-08-12T10:00:00")).unwrap());
        // La segunda vez el ordenador ya la tiene.
        assert!(!send_file(&addr, "123456", &src, &hash, Some("2025-08-12T10:00:00")).unwrap());
        // Un archivo que llega mal no se guarda.
        assert!(send_file(&addr, "123456", &src, "malhash", None).is_err());
        // Hash con formato válido pero que no coincide: no se guarda.
        assert!(send_file(&addr, "123456", &src, &"0".repeat(64), None).is_err());
        // Demasiados códigos incorrectos: se bloquea incluso con el código bueno.
        for _ in 0..12 {
            let _ = hello(&addr, "999999");
        }
        assert!(hello(&addr, "123456").unwrap_err().contains("Demasiados"));
        rx.stop();
        let saved = dest.join("2025/08 agosto/IMG-20250812-WA0001 mamá.jpg");
        assert_eq!(fs::read(saved).unwrap(), b"foto de prueba");
        assert!(fs::read(&src).is_ok(), "el original sigue en el teléfono");
        assert_eq!(got.lock().unwrap().len(), 2);
        assert!(!dest.join("Sin fecha").exists() || fs::read_dir(dest.join("Sin fecha")).unwrap().count() == 0);
    }

    #[test]
    fn nombres_peligrosos() {
        assert_eq!(safe_name("..\\..\\Windows\\evil.jpg"), "evil.jpg");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("a.jpg:stream"), "a.jpg_stream");
        assert_eq!(safe_name("CON.jpg"), "foto.jpg");
        assert_eq!(safe_name(".."), "foto");
        assert_eq!(safe_name(""), "foto");
        assert_eq!(new_code().len(), 6);
        assert!(is_media_name("IMG_1.JPG") && is_media_name("v.mp4") && is_media_name("x.heic"));
        assert!(!is_media_name("virus.exe") && !is_media_name("a.lnk") && !is_media_name("foto"));
    }

    #[test]
    fn nombres_con_acentos() {
        let n = "Cumpleaños de mamá.jpg";
        assert_eq!(percent_decode(&percent_encode(n)), n);
    }
}
