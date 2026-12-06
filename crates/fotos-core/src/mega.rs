//! Copia de seguridad cifrada en MEGA (cuenta gratis de 20 GB).
//!
//! Cómo funciona:
//! - El usuario entra con su cuenta de MEGA (correo y contraseña) una sola vez.
//!   La app guarda solo la *sesión* (no la contraseña de MEGA) y la reutiliza:
//!   así no inicia sesión una y otra vez (MEGA bloquea a quien lo hace).
//! - Cada foto o vídeo se **cifra dentro de la app** con la contraseña de la
//!   copia (Argon2id + XChaCha20-Poly1305) antes de salir del dispositivo.
//!   MEGA además cifra a su manera; en la cuenta solo hay archivos con nombres
//!   sin sentido dentro de la carpeta «App Fotos (copia cifrada)».
//! - Los archivos se guardan en trozos de 16 MB. El nombre de cada trozo se
//!   calcula a partir de la foto y de la clave, así que si la app se cierra a
//!   mitad de un vídeo, al volver ve los trozos que ya están y sigue desde ahí.
//! - Lo ya subido se apunta al momento en este dispositivo (una línea por foto)
//!   y, cada 100 fotos, en un «lote» cifrado dentro de MEGA. Así otro
//!   dispositivo con la misma cuenta y contraseña sabe qué hay, y nada se sube
//!   dos veces.
//! - Antes de subir se mira el espacio libre de la cuenta; si no cabe, para
//!   y avisa (no borra nada para hacer sitio).
//! - Los originales solo se LEEN. Nunca se mueven, cambian ni borran.
//!
//! Si se pierde la contraseña de la copia, la copia no se puede descifrar.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};

use crate::catalog::{Catalog, PhotoRow};
use crate::{Error, Result};

/// Tamaño de cada trozo sin cifrar.
pub const PIECE: usize = 16 * 1024 * 1024;
/// Lo que añade el cifrado a cada trozo (marca + nonce + etiqueta).
const OVERHEAD: u64 = 4 + 24 + 16;
const MAGIC_BLOB: &[u8; 4] = b"AFM1";
const MAGIC_KEY: &[u8; 4] = b"AFK1";
const CONFIG: &str = "mega.json";
const LOCAL_INDEX: &str = "mega-indice.jsonl";
const NOTES: &str = "mega-por-anotar.jsonl";
const LOTES_READ: &str = "mega-lotes.json";
pub const ROOT_FOLDER: &str = "App Fotos (copia cifrada)";
const KEY_FILE: &str = "clave.af";
/// Cada cuántas fotos subidas se guarda un lote del índice en MEGA.
const LOTE_EVERY: usize = 100;
/// Con más lotes que estos se juntan todos en uno.
const COMPACT_OVER: usize = 30;
/// Espacio que siempre se deja libre en la cuenta.
const MARGIN: u64 = 64 * 1024 * 1024;
/// Trozos sueltos (de una subida cortada que no se retomó) que se limpian.
const ORPHAN_DAYS: i64 = 30;
const M_COST: u32 = 64 * 1024; // 64 MiB
const T_COST: u32 = 3;

fn other<S: Into<String>>(s: S) -> Error {
    Error::Other(s.into())
}

const MSG_NOT_SET: &str = "La copia en MEGA no está configurada.";
const MSG_NO_NET: &str = "No hay conexión con MEGA. Comprueba internet.";
const MSG_FULL: &str = "Tu cuenta de MEGA está llena.";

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
        return Err(other("Un archivo de la copia no es válido."));
    }
    let c = XChaCha20Poly1305::new(key.into());
    let nonce = XNonce::from_slice(&blob[4..28]);
    c.decrypt(nonce, Payload { msg: &blob[28..], aad })
        .map_err(|_| other("Contraseña incorrecta o archivo dañado."))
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

/// Nombre (fijo) del trozo `i` de la foto con hash `h`. Depende de la clave,
/// así que en MEGA no se puede saber qué foto es; y como siempre sale igual,
/// al reanudar se reconocen los trozos que ya se subieron.
fn blob_name(key: &[u8; 32], h: &str, i: usize) -> String {
    let nk = blake3::derive_key("App Fotos MEGA nombres v1", key);
    let d = blake3::keyed_hash(&nk, format!("{h}:{i}").as_bytes());
    format!("{}.af", &d.to_hex()[..40])
}

fn pieces_of(size: u64, piece: usize) -> usize {
    (size as usize).div_ceil(piece).max(1)
}

// ---------------------------------------------------------------- configuración

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    pub email: String,
    /// Sesión de MEGA (no es la contraseña). Da acceso a la cuenta: se guarda
    /// solo en la carpeta de datos de la app de este dispositivo.
    pub session: String,
    #[serde(default)]
    pub salt: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub m_cost: u32,
    #[serde(default)]
    pub t_cost: u32,
    /// Subir lo nuevo solo al abrir la app.
    #[serde(default)]
    pub auto: bool,
    /// Espacio usado y total de la cuenta la última vez que se miró.
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub total: u64,
}

impl Config {
    fn key(&self) -> Result<[u8; 32]> {
        unhex(&self.key)
            .and_then(|k| k.try_into().ok())
            .ok_or_else(|| other(MSG_NOT_SET))
    }
    fn ready(&self) -> bool {
        !self.session.is_empty() && self.key.len() == 64
    }
}

/// Lee la configuración. La sesión de MEGA y la clave se guardan protegidas
/// por el sistema (ver [`crate::secret`]); un archivo antiguo sin proteger se
/// protege solo la primera vez que se lee.
pub fn load_config(data_dir: &Path) -> Option<Config> {
    let s = fs::read_to_string(data_dir.join(CONFIG)).ok()?;
    let stored: Config = serde_json::from_str(&s).ok()?;
    let mut c = stored.clone();
    c.session = crate::secret::unprotect(&stored.session)?;
    c.key = crate::secret::unprotect(&stored.key)?;
    if !crate::secret::is_protected(&stored.session) || !crate::secret::is_protected(&stored.key) {
        let _ = save_config(data_dir, &c);
    }
    Some(c)
}

fn save_config(data_dir: &Path, c: &Config) -> Result<()> {
    fs::create_dir_all(data_dir)?;
    let tmp = data_dir.join(format!("{CONFIG}.tmp"));
    let mut stored = c.clone();
    stored.session = crate::secret::protect(&c.session);
    stored.key = crate::secret::protect(&c.key);
    fs::write(&tmp, serde_json::to_vec_pretty(&stored).unwrap())?;
    fs::rename(tmp, data_dir.join(CONFIG))?;
    Ok(())
}

fn ready_config(data_dir: &Path) -> Result<Config> {
    load_config(data_dir).filter(Config::ready).ok_or_else(|| other(MSG_NOT_SET))
}

/// Desconecta este dispositivo (la copia en MEGA no se toca).
pub fn forget(data_dir: &Path) -> Result<()> {
    if let Some(c) = load_config(data_dir) {
        if !c.session.is_empty() {
            // Cierra la sesión en MEGA (si hay internet); si no, da igual.
            let _ = MegaRemote::logout(&c.session);
        }
    }
    for f in [CONFIG, LOCAL_INDEX, NOTES, LOTES_READ] {
        let _ = fs::remove_file(data_dir.join(f));
    }
    Ok(())
}

pub fn set_auto(data_dir: &Path, auto: bool) -> Result<()> {
    let mut c = ready_config(data_dir)?;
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
    #[serde(default)]
    pub mn: u32,
    /// Número de trozos y tamaño de cada uno (sin cifrar).
    pub p: usize,
    pub ps: usize,
}

/// Lee un archivo de una entrada por línea. Una última línea a medias (corte
/// de luz) se ignora.
fn read_jsonl(path: &Path) -> Vec<Entry> {
    let Ok(s) = fs::read_to_string(path) else { return Vec::new() };
    s.lines().filter_map(|l| serde_json::from_str::<Entry>(l).ok()).collect()
}

fn append_jsonl(path: &Path, entries: &[Entry]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
    // Si la última línea quedó a medias, empieza en una línea nueva.
    let len = f.metadata()?.len();
    if len > 0 {
        let mut r = fs::File::open(path)?;
        r.seek(SeekFrom::Start(len - 1))?;
        let mut last = [0u8; 1];
        r.read_exact(&mut last)?;
        if last[0] != b'\n' {
            f.write_all(b"\n")?;
        }
    }
    let mut buf = Vec::new();
    for e in entries {
        buf.extend(serde_json::to_vec(e).unwrap());
        buf.push(b'\n');
    }
    f.write_all(&buf)?;
    f.flush()?;
    Ok(())
}

fn load_local_index(data_dir: &Path) -> HashMap<String, Entry> {
    read_jsonl(&data_dir.join(LOCAL_INDEX)).into_iter().map(|e| (e.h.clone(), e)).collect()
}

fn load_read_lotes(data_dir: &Path) -> HashSet<String> {
    fs::read(data_dir.join(LOTES_READ))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_read_lotes(data_dir: &Path, s: &HashSet<String>) -> Result<()> {
    let tmp = data_dir.join(format!("{LOTES_READ}.tmp"));
    fs::write(&tmp, serde_json::to_vec(s).unwrap())?;
    fs::rename(tmp, data_dir.join(LOTES_READ))?;
    Ok(())
}

// ---------------------------------------------------------------- almacén remoto

/// Carpetas dentro de «App Fotos (copia cifrada)».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dir {
    Root,
    Indice,
    Datos,
}

#[derive(Debug, Clone)]
pub struct RemoteFile {
    pub size: u64,
    /// Segundos desde 1970 (0 si no se sabe).
    pub created: i64,
}

/// Lo que la copia necesita del almacén. La implementación real es MEGA; las
/// pruebas usan una carpeta local.
pub trait Remote: Send + Sync {
    fn list(&self, dir: Dir) -> Result<HashMap<String, RemoteFile>>;
    fn put(&self, dir: Dir, name: &str, data: &[u8]) -> Result<()>;
    fn get(&self, dir: Dir, name: &str) -> Result<Vec<u8>>;
    fn delete(&self, dir: Dir, name: &str) -> Result<()>;
    /// (usado, total) en bytes.
    fn quota(&self) -> Result<(u64, u64)>;
}

/// Traduce los errores de MEGA a frases que se entiendan.
fn mega_err(e: mega::Error) -> Error {
    use mega::ErrorCode as C;
    match e {
        mega::Error::MegaError { code } => other(match code {
            C::ENOENT | C::EACCESS | C::EARGS => "MEGA no reconoce ese correo o esa contraseña. Compruébalos (son los de tu cuenta de MEGA).".to_string(),
            C::EINCOMPLETE => "Tu cuenta de MEGA aún no está confirmada. Abre el correo que te envió MEGA y pulsa el enlace.".to_string(),
            C::EMFAREQUIRED => "Tu cuenta de MEGA tiene verificación en dos pasos: escribe también el código de 6 cifras.".to_string(),
            C::EFAILED => "El código de verificación no es correcto o ha caducado. Prueba con el nuevo.".to_string(),
            C::ESID => "La sesión de MEGA ha caducado. Ve a Herramientas → Copia en MEGA → «Desconectar» y vuelve a entrar.".to_string(),
            C::EBLOCKED => "MEGA ha bloqueado la cuenta o el acceso. Entra en mega.nz con el navegador para ver qué pasa.".to_string(),
            C::EOVERQUOTA | C::EGOINGOVERQUOTA => "MEGA está lleno o ha limitado las descargas gratis por hoy. Espera unas horas y vuelve a probar; seguirá donde se quedó.".to_string(),
            C::ERATELIMIT | C::ETOOMANY | C::ETOOMANYCONNECTIONS | C::EAGAIN => "MEGA pide esperar un poco. Vuelve a probar en unos minutos.".to_string(),
            other => format!("MEGA respondió con un error ({other})."),
        }),
        mega::Error::MaxRetriesReached | mega::Error::IoError { .. } => other(MSG_NO_NET),
        e => other(format!("Error con MEGA: {e}")),
    }
}

fn block<F: std::future::Future>(f: F) -> F::Output {
    futures::executor::block_on(f)
}

fn new_client() -> Result<mega::Client> {
    let mut b = mega::Client::builder()
        .https(true)
        .max_retries(6)
        .min_retry_delay(Duration::from_secs(2))
        .max_retry_delay(Duration::from_secs(60))
        .timeout(Some(Duration::from_secs(120)));
    // Solo para pruebas.
    if let Ok(o) = std::env::var("APPFOTOS_MEGA_API") {
        b = b.origin(url::Url::parse(&o).map_err(|e| other(e.to_string()))?);
    }
    b.build(mega::UreqClient::new()).map_err(mega_err)
}

/// La cuenta de MEGA del usuario, ya con la sesión abierta.
pub struct MegaRemote {
    client: mega::Client,
    folders: HashMap<Dir, mega::Node>,
    /// Archivos conocidos de cada carpeta (para bajarlos o borrarlos).
    cache: Mutex<HashMap<(Dir, String), mega::Node>>,
}

impl MegaRemote {
    /// Entra con correo y contraseña. Devuelve la sesión para guardarla.
    pub fn login(email: &str, password: &str, mfa: Option<&str>) -> Result<(MegaRemote, String)> {
        let mut client = new_client()?;
        let mfa = mfa.map(str::trim).filter(|m| !m.is_empty());
        block(client.login(email.trim(), password, mfa)).map_err(mega_err)?;
        let session = block(client.serialize_session()).map_err(mega_err)?;
        Ok((Self::with_folders(client)?, session))
    }

    /// Reabre una sesión guardada (sin volver a escribir la contraseña).
    pub fn resume(session: &str) -> Result<MegaRemote> {
        let mut client = new_client()?;
        block(client.resume_session(session)).map_err(mega_err)?;
        Self::with_folders(client)
    }

    fn logout(session: &str) -> Result<()> {
        let mut client = new_client()?;
        block(client.resume_session(session)).map_err(mega_err)?;
        block(client.logout()).map_err(mega_err)
    }

    fn with_folders(client: mega::Client) -> Result<MegaRemote> {
        let find = |nodes: &mega::Nodes, parent: &mega::Node, name: &str| -> Option<mega::Node> {
            parent
                .children()
                .iter()
                .filter_map(|h| nodes.get_node_by_handle(h))
                .find(|n| n.kind() == mega::NodeKind::Folder && n.name() == name)
                .cloned()
        };
        let mut nodes = block(client.fetch_own_nodes()).map_err(mega_err)?;
        let drive = nodes.cloud_drive().cloned().ok_or_else(|| other("No encuentro la nube de tu cuenta de MEGA."))?;
        let root = match find(&nodes, &drive, ROOT_FOLDER) {
            Some(r) => r,
            None => {
                block(client.create_folder(&drive, ROOT_FOLDER)).map_err(mega_err)?;
                nodes = block(client.fetch_own_nodes()).map_err(mega_err)?;
                let drive = nodes.cloud_drive().cloned().ok_or_else(|| other("No encuentro la nube de MEGA."))?;
                find(&nodes, &drive, ROOT_FOLDER).ok_or_else(|| other("No se pudo crear la carpeta en MEGA."))?
            }
        };
        let mut folders = HashMap::new();
        for (dir, name) in [(Dir::Indice, "indice"), (Dir::Datos, "datos")] {
            let n = match find(&nodes, &root, name) {
                Some(n) => n,
                None => {
                    block(client.create_folder(&root, name)).map_err(mega_err)?;
                    nodes = block(client.fetch_own_nodes()).map_err(mega_err)?;
                    let root = nodes.get_node_by_handle(root.handle()).cloned().ok_or_else(|| other("Carpeta de MEGA perdida."))?;
                    find(&nodes, &root, name).ok_or_else(|| other("No se pudo crear la carpeta en MEGA."))?
                }
            };
            folders.insert(dir, n);
        }
        folders.insert(Dir::Root, root);
        Ok(MegaRemote { client, folders, cache: Mutex::new(HashMap::new()) })
    }

    fn node(&self, dir: Dir, name: &str) -> Result<mega::Node> {
        if let Some(n) = self.cache.lock().unwrap().get(&(dir, name.to_string())) {
            return Ok(n.clone());
        }
        self.list(dir)?;
        self.cache
            .lock()
            .unwrap()
            .get(&(dir, name.to_string()))
            .cloned()
            .ok_or_else(|| other("Falta un archivo de la copia en MEGA."))
    }
}

impl Remote for MegaRemote {
    fn list(&self, dir: Dir) -> Result<HashMap<String, RemoteFile>> {
        let nodes = block(self.client.fetch_own_nodes()).map_err(mega_err)?;
        let folder = nodes
            .get_node_by_handle(self.folders[&dir].handle())
            .ok_or_else(|| other("Se ha borrado la carpeta «App Fotos (copia cifrada)» de MEGA. Desconecta MEGA y vuelve a entrar."))?;
        let mut out = HashMap::new();
        let mut cache = self.cache.lock().unwrap();
        cache.retain(|(d, _), _| *d != dir);
        for n in folder.children().iter().filter_map(|h| nodes.get_node_by_handle(h)) {
            if n.kind() != mega::NodeKind::File {
                continue;
            }
            out.insert(
                n.name().to_string(),
                RemoteFile { size: n.size(), created: n.created_at().map(|t| t.timestamp()).unwrap_or(0) },
            );
            cache.insert((dir, n.name().to_string()), n.clone());
        }
        Ok(out)
    }

    fn put(&self, dir: Dir, name: &str, data: &[u8]) -> Result<()> {
        let reader = futures::io::Cursor::new(data);
        block(self.client.upload_node(&self.folders[&dir], name, data.len() as u64, reader, mega::LastModified::Now))
            .map_err(mega_err)
    }

    fn get(&self, dir: Dir, name: &str) -> Result<Vec<u8>> {
        let node = self.node(dir, name)?;
        let mut out = futures::io::Cursor::new(Vec::with_capacity(node.size() as usize));
        block(self.client.download_node(&node, &mut out)).map_err(mega_err)?;
        Ok(out.into_inner())
    }

    fn delete(&self, dir: Dir, name: &str) -> Result<()> {
        let node = self.node(dir, name)?;
        block(self.client.delete_node(&node)).map_err(mega_err)?;
        self.cache.lock().unwrap().remove(&(dir, name.to_string()));
        Ok(())
    }

    fn quota(&self) -> Result<(u64, u64)> {
        let q = block(self.client.get_storage_quotas()).map_err(mega_err)?;
        Ok((q.memory_used, q.memory_total))
    }
}

/// Almacén en una carpeta local: solo para las pruebas automáticas.
#[doc(hidden)]
pub struct DirRemote {
    pub root: PathBuf,
    pub total: u64,
    /// Si no es 0, el envío número N falla (simula un corte de internet).
    pub fail_put_at: AtomicUsize,
    pub puts: AtomicUsize,
}

impl DirRemote {
    pub fn new(root: &Path, total: u64) -> Self {
        for d in ["indice", "datos"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        DirRemote { root: root.to_path_buf(), total, fail_put_at: AtomicUsize::new(0), puts: AtomicUsize::new(0) }
    }
    fn dir(&self, d: Dir) -> PathBuf {
        match d {
            Dir::Root => self.root.clone(),
            Dir::Indice => self.root.join("indice"),
            Dir::Datos => self.root.join("datos"),
        }
    }
}

impl Remote for DirRemote {
    fn list(&self, dir: Dir) -> Result<HashMap<String, RemoteFile>> {
        let mut out = HashMap::new();
        for e in fs::read_dir(self.dir(dir))? {
            let e = e?;
            if e.file_type()?.is_file() {
                out.insert(e.file_name().to_string_lossy().into_owned(), RemoteFile { size: e.metadata()?.len(), created: 0 });
            }
        }
        Ok(out)
    }
    fn put(&self, dir: Dir, name: &str, data: &[u8]) -> Result<()> {
        let n = self.puts.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.fail_put_at.load(Ordering::SeqCst) {
            return Err(other(MSG_NO_NET));
        }
        fs::write(self.dir(dir).join(name), data)?;
        Ok(())
    }
    fn get(&self, dir: Dir, name: &str) -> Result<Vec<u8>> {
        Ok(fs::read(self.dir(dir).join(name))?)
    }
    fn delete(&self, dir: Dir, name: &str) -> Result<()> {
        Ok(fs::remove_file(self.dir(dir).join(name))?)
    }
    fn quota(&self) -> Result<(u64, u64)> {
        let used: u64 = walkdir::WalkDir::new(&self.root)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum();
        Ok((used, self.total))
    }
}

fn connect(cfg: &Config) -> Result<MegaRemote> {
    MegaRemote::resume(&cfg.session)
}

// ---------------------------------------------------------------- configurar

#[derive(Debug, Serialize, Clone)]
pub struct LoginInfo {
    pub email: String,
    /// Ya hay una copia de App Fotos en esta cuenta (hay que poner la misma contraseña).
    pub has_backup: bool,
    pub used: u64,
    pub total: u64,
}

/// Paso 1: entra en MEGA y guarda la sesión (todavía sin contraseña de copia).
pub fn login(data_dir: &Path, email: &str, password: &str, mfa: Option<&str>) -> Result<LoginInfo> {
    let email = email.trim();
    if !email.contains('@') {
        return Err(other("Escribe el correo de tu cuenta de MEGA."));
    }
    if password.is_empty() {
        return Err(other("Escribe la contraseña de tu cuenta de MEGA."));
    }
    let (remote, session) = MegaRemote::login(email, password, mfa)?;
    // Si ya había otra sesión guardada, se cierra (no quedan sesiones sueltas).
    if let Some(old) = load_config(data_dir) {
        if !old.session.is_empty() && old.session != session {
            let _ = MegaRemote::logout(&old.session);
        }
    }
    login_with(&remote, data_dir, email, &session)
}

#[doc(hidden)]
pub fn login_with(remote: &dyn Remote, data_dir: &Path, email: &str, session: &str) -> Result<LoginInfo> {
    let has_backup = remote.list(Dir::Root)?.contains_key(KEY_FILE);
    let (used, total) = remote.quota()?;
    // Se guarda la sesión ya, pero la copia no queda lista hasta el paso 2.
    let cfg = Config { email: email.to_string(), session: session.to_string(), used, total, ..Default::default() };
    save_config(data_dir, &cfg)?;
    for f in [LOCAL_INDEX, NOTES, LOTES_READ] {
        let _ = fs::remove_file(data_dir.join(f));
    }
    Ok(LoginInfo { email: email.to_string(), has_backup, used, total })
}

/// Paso 2: la contraseña de la copia. Si en la cuenta ya hay una copia,
/// comprueba que es la misma y trae su índice.
pub fn setup(data_dir: &Path, password: &str, auto: bool) -> Result<()> {
    let cfg = load_config(data_dir).filter(|c| !c.session.is_empty()).ok_or_else(|| other("Primero entra con tu cuenta de MEGA."))?;
    let remote = connect(&cfg)?;
    setup_with(&remote, data_dir, password, auto)
}

#[doc(hidden)]
pub fn setup_with(remote: &dyn Remote, data_dir: &Path, password: &str, auto: bool) -> Result<()> {
    if password.chars().count() < 8 {
        return Err(other("La contraseña debe tener al menos 8 caracteres."));
    }
    let mut cfg = load_config(data_dir).ok_or_else(|| other("Primero entra con tu cuenta de MEGA."))?;
    if remote.list(Dir::Root)?.contains_key(KEY_FILE) {
        let blob = remote.get(Dir::Root, KEY_FILE)?;
        if blob.len() < 4 + 16 + 8 || &blob[..4] != MAGIC_KEY {
            return Err(other("La copia de esta cuenta de MEGA está dañada."));
        }
        let salt = &blob[4..20];
        let m = u32::from_le_bytes(blob[20..24].try_into().unwrap());
        let t = u32::from_le_bytes(blob[24..28].try_into().unwrap());
        let key = derive_key(password, salt, m, t)?;
        open(&key, b"clave", &blob[28..], MAGIC_BLOB).map_err(|_| {
            other("Ya hay una copia de App Fotos en esta cuenta y la contraseña no coincide. Escribe la misma contraseña de la copia que usaste la primera vez.")
        })?;
        cfg.salt = hex(salt);
        cfg.key = hex(&key);
        cfg.m_cost = m;
        cfg.t_cost = t;
    } else {
        let salt = unhex(&random_hex(16)).unwrap();
        let key = derive_key(password, &salt, M_COST, T_COST)?;
        let mut blob = Vec::new();
        blob.extend_from_slice(MAGIC_KEY);
        blob.extend_from_slice(&salt);
        blob.extend_from_slice(&M_COST.to_le_bytes());
        blob.extend_from_slice(&T_COST.to_le_bytes());
        blob.extend(seal(&key, b"clave", b"App Fotos: copia cifrada", MAGIC_BLOB)?);
        remote.put(Dir::Root, KEY_FILE, &blob)?;
        cfg.salt = hex(&salt);
        cfg.key = hex(&key);
        cfg.m_cost = M_COST;
        cfg.t_cost = T_COST;
    }
    cfg.auto = auto;
    save_config(data_dir, &cfg)?;
    // Trae lo que ya haya (de otro dispositivo o de antes).
    sync_index(remote, &cfg, data_dir)?;
    Ok(())
}

// ---------------------------------------------------------------- índice en MEGA

/// Sube como un lote cifrado lo subido que aún no está apuntado en MEGA.
fn flush_notes(remote: &dyn Remote, key: &[u8; 32], data_dir: &Path) -> Result<()> {
    let notes = read_jsonl(&data_dir.join(NOTES));
    if notes.is_empty() {
        return Ok(());
    }
    let name = write_lote(remote, key, &notes)?;
    let mut read = load_read_lotes(data_dir);
    read.insert(name);
    save_read_lotes(data_dir, &read)?;
    // Si se corta justo aquí, el lote se repetiría: no pasa nada (sin duplicados por hash).
    let _ = fs::remove_file(data_dir.join(NOTES));
    Ok(())
}

fn write_lote(remote: &dyn Remote, key: &[u8; 32], entries: &[Entry]) -> Result<String> {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let name = format!("lote-{ms}-{}.af", random_hex(6));
    let json = serde_json::to_vec(entries).unwrap();
    remote.put(Dir::Indice, &name, &seal(key, name.as_bytes(), &json, MAGIC_BLOB)?)?;
    Ok(name)
}

/// Une el índice de MEGA con el de este dispositivo. Solo baja los lotes que
/// aún no ha leído (los lotes no cambian nunca).
fn sync_index(remote: &dyn Remote, cfg: &Config, data_dir: &Path) -> Result<HashMap<String, Entry>> {
    let key = cfg.key()?;
    let mut idx = load_local_index(data_dir);
    let mut read = load_read_lotes(data_dir);
    let lotes = remote.list(Dir::Indice)?;
    let mut new_entries = Vec::new();
    let mut names: Vec<&String> = lotes.keys().collect();
    names.sort();
    for name in names {
        if read.contains(name) || !name.starts_with("lote-") {
            continue;
        }
        let blob = remote.get(Dir::Indice, name)?;
        let plain = open(&key, name.as_bytes(), &blob, MAGIC_BLOB)
            .map_err(|_| other("La copia de MEGA se creó con otra contraseña. Desconecta MEGA y vuelve a configurarlo."))?;
        let entries: Vec<Entry> = serde_json::from_slice(&plain).map_err(|_| other("Índice de la copia dañado."))?;
        for e in entries {
            if !idx.contains_key(&e.h) {
                new_entries.push(e.clone());
                idx.insert(e.h.clone(), e);
            }
        }
        read.insert(name.clone());
    }
    append_jsonl(&data_dir.join(LOCAL_INDEX), &new_entries)?;
    read.retain(|n| lotes.contains_key(n));
    save_read_lotes(data_dir, &read)?;
    flush_notes(remote, &key, data_dir)?;
    // Demasiados lotes: se juntan en uno (sin perder nada).
    let lotes = remote.list(Dir::Indice)?;
    if lotes.len() > COMPACT_OVER {
        let all: Vec<Entry> = idx.values().cloned().collect();
        let name = write_lote(remote, &key, &all)?;
        for old in lotes.keys().filter(|n| n.starts_with("lote-")) {
            let _ = remote.delete(Dir::Indice, old);
        }
        save_read_lotes(data_dir, &HashSet::from([name]))?;
    }
    Ok(idx)
}

// ---------------------------------------------------------------- estado

#[derive(Debug, Serialize, Clone, Default)]
pub struct Status {
    pub configured: bool,
    pub email: String,
    pub auto: bool,
    pub uploaded: usize,
    pub pending: usize,
    pub pending_bytes: u64,
    pub offline: usize,
    pub in_cloud: usize,
    pub cloud_bytes: u64,
    /// Espacio de la cuenta (la última vez que se miró).
    pub used: u64,
    pub total: u64,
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
    let mut seen = HashSet::new();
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

/// Estado sin conexión (con lo guardado en este dispositivo).
pub fn status(cat: &Catalog, data_dir: &Path) -> Result<Status> {
    let Some(cfg) = load_config(data_dir).filter(Config::ready) else { return Ok(Status::default()) };
    let idx = load_local_index(data_dir);
    let (_, mut st) = collect(cat, &idx)?;
    st.configured = true;
    st.email = cfg.email;
    st.auto = cfg.auto;
    st.used = cfg.used;
    st.total = cfg.total;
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
    /// Se paró porque la cuenta de MEGA está llena.
    pub full: bool,
    pub in_cloud: usize,
    /// Fotos que se quedaron sin subir.
    pub left: usize,
    pub used: u64,
    pub total: u64,
}

fn piece_size() -> usize {
    std::env::var("APPFOTOS_MEGA_PIECE").ok().and_then(|c| c.parse().ok()).unwrap_or(PIECE)
}

fn workers() -> usize {
    if cfg!(target_os = "android") { 2 } else { 3 }
}

/// Sube a MEGA, cifrado, todo lo que aún no esté. Solo lee los originales.
pub fn upload(
    cat: &Catalog,
    data_dir: &Path,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(&Progress) + Sync),
) -> Result<UploadReport> {
    let cfg = ready_config(data_dir)?;
    let remote = connect(&cfg)?;
    upload_with(&remote, cat, data_dir, cancel, on_progress)
}

struct Shared {
    idx: HashMap<String, Entry>,
    rep: UploadReport,
    since_lote: usize,
    /// Bytes que aún caben en la cuenta.
    free: u64,
    stop: Option<String>,
}

#[doc(hidden)]
pub fn upload_with(
    remote: &dyn Remote,
    cat: &Catalog,
    data_dir: &Path,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(&Progress) + Sync),
) -> Result<UploadReport> {
    let mut cfg = ready_config(data_dir)?;
    let key = cfg.key()?;
    let idx = sync_index(remote, &cfg, data_dir)?;
    let (items, st) = collect(cat, &idx)?;
    let (used, total) = remote.quota()?;
    // Trozos que ya están en MEGA (de una subida que se cortó).
    let existing = remote.list(Dir::Datos)?;
    let piece = piece_size();
    let total_items = items.len();
    let shared = Mutex::new(Shared {
        idx,
        rep: UploadReport::default(),
        since_lote: 0,
        free: total.saturating_sub(used).saturating_sub(MARGIN),
        stop: None,
    });
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let bytes_done = AtomicU64::new(0);
    on_progress(&Progress { done: 0, total: total_items, current: String::new(), bytes_done: 0, bytes_total: st.pending_bytes });
    let worker = || {
        loop {
            if cancel.load(Ordering::Relaxed) || shared.lock().unwrap().stop.is_some() {
                break;
            }
            let i = next.fetch_add(1, Ordering::SeqCst);
            let Some(it) = items.get(i) else { break };
            let name = it.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let base = bytes_done.load(Ordering::Relaxed);
            on_progress(&Progress { done: done.load(Ordering::Relaxed), total: total_items, current: name.clone(), bytes_done: base, bytes_total: st.pending_bytes });
            let mut counted = 0u64;
            let r = upload_one(remote, &key, it, &name, piece, &existing, &shared, cancel, &mut |b| {
                let now = bytes_done.fetch_add(b - counted, Ordering::Relaxed) + (b - counted);
                counted = b;
                on_progress(&Progress { done: done.load(Ordering::Relaxed), total: total_items, current: name.clone(), bytes_done: now, bytes_total: st.pending_bytes });
            });
            bytes_done.fetch_add(it.size.saturating_sub(counted), Ordering::Relaxed);
            let mut sh = shared.lock().unwrap();
            match r {
                Ok(Some(e)) => {
                    // Apuntado al momento: si se cierra la app, no se vuelve a subir.
                    let line = [e.clone()];
                    let ok = append_jsonl(&data_dir.join(LOCAL_INDEX), &line).and_then(|_| append_jsonl(&data_dir.join(NOTES), &line));
                    if let Err(err) = ok {
                        sh.stop = Some(err.to_string());
                        break;
                    }
                    sh.idx.insert(e.h.clone(), e);
                    sh.rep.uploaded += 1;
                    sh.since_lote += 1;
                    if sh.since_lote >= LOTE_EVERY {
                        sh.since_lote = 0;
                        if let Err(err) = flush_notes(remote, &key, data_dir) {
                            sh.stop = Some(err.to_string());
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    let msg = err.to_string();
                    if msg == MSG_FULL {
                        sh.rep.full = true;
                        sh.stop = Some(msg);
                    } else {
                        sh.rep.failed.push((it.src.to_string_lossy().into_owned(), msg.clone()));
                        // Sin conexión o sesión caducada: no tiene sentido seguir con el resto.
                        if msg == MSG_NO_NET || msg.contains("sesión") || msg.contains("bloqueado") || msg.contains("Se ha borrado") {
                            sh.stop = Some(msg);
                        }
                    }
                }
            }
            drop(sh);
            done.fetch_add(1, Ordering::Relaxed);
        }
    };
    std::thread::scope(|s| {
        for _ in 0..workers().min(total_items.max(1)) {
            s.spawn(&worker);
        }
    });
    let mut sh = shared.into_inner().unwrap();
    sh.rep.cancelled = cancel.load(Ordering::Relaxed);
    // Lo que quede por apuntar en MEGA, ahora.
    let flushed = flush_notes(remote, &key, data_dir);
    // Limpieza: trozos sueltos muy antiguos de subidas que nunca se terminaron.
    if !sh.rep.cancelled && sh.stop.is_none() && sh.rep.failed.is_empty() {
        let referenced: HashSet<String> = sh
            .idx
            .values()
            .flat_map(|e| (0..e.p).map(|i| blob_name(&key, &e.h, i)).collect::<Vec<_>>())
            .collect();
        let pending: HashSet<String> = items
            .iter()
            .flat_map(|it| (0..pieces_of(it.size, piece)).map(|i| blob_name(&key, &it.photo.hash, i)).collect::<Vec<_>>())
            .collect();
        let now = chrono::Utc::now().timestamp();
        for (name, f) in &existing {
            if f.created > 0 && now - f.created > ORPHAN_DAYS * 86400 && !referenced.contains(name) && !pending.contains(name) {
                let _ = remote.delete(Dir::Datos, name);
            }
        }
    }
    if let Ok((u, t)) = remote.quota() {
        cfg.used = u;
        cfg.total = t;
        // Se vuelve a leer por si se cambió «automática» mientras tanto.
        if let Some(cur) = load_config(data_dir) {
            cfg.auto = cur.auto;
        }
        let _ = save_config(data_dir, &cfg);
    }
    sh.rep.used = cfg.used;
    sh.rep.total = cfg.total;
    sh.rep.in_cloud = sh.idx.len();
    sh.rep.left = total_items - sh.rep.uploaded;
    on_progress(&Progress {
        done: total_items,
        total: total_items,
        current: String::new(),
        bytes_done: bytes_done.load(Ordering::Relaxed),
        bytes_total: st.pending_bytes,
    });
    flushed?;
    if let Some(stop) = sh.stop.filter(|_| !sh.rep.full && sh.rep.uploaded == 0 && sh.rep.failed.is_empty()) {
        return Err(other(stop));
    }
    Ok(sh.rep)
}

/// Sube un archivo en trozos cifrados. Los trozos que ya estén en MEGA (de
/// una subida cortada) se saltan. `None` si se canceló.
#[allow(clippy::too_many_arguments)]
fn upload_one(
    remote: &dyn Remote,
    key: &[u8; 32],
    it: &Item,
    name: &str,
    piece: usize,
    existing: &HashMap<String, RemoteFile>,
    shared: &Mutex<Shared>,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<Option<Entry>> {
    let mut f = fs::File::open(&it.src)?;
    let md = f.metadata()?;
    let size = md.len();
    let mt = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let n = pieces_of(size, piece);
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; piece.min(size as usize).max(1)];
    let mut sent = 0u64;
    for i in 0..n {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let want = if i + 1 == n { size as usize - i * piece } else { piece };
        if buf.len() < want {
            buf.resize(want, 0);
        }
        f.read_exact(&mut buf[..want]).map_err(|_| other("El archivo cambió mientras se leía."))?;
        hasher.update(&buf[..want]);
        let bname = blob_name(key, &it.photo.hash, i);
        let sealed_len = want as u64 + OVERHEAD;
        let already = existing.get(&bname).map(|r| r.size == sealed_len).unwrap_or(false);
        if !already {
            {
                let mut sh = shared.lock().unwrap();
                if sh.free < sealed_len {
                    return Err(other(MSG_FULL));
                }
                sh.free -= sealed_len;
            }
            let blob = seal(key, bname.as_bytes(), &buf[..want], MAGIC_BLOB)?;
            remote.put(Dir::Datos, &bname, &blob)?;
        }
        sent += want as u64;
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
        m: mt.map(|d| d.as_secs() as i64),
        mn: mt.map(|d| d.subsec_nanos()).unwrap_or(0),
        p: n,
        ps: piece,
    }))
}

// ---------------------------------------------------------------- restaurar

#[derive(Debug, Serialize, Clone, Default)]
pub struct RestorePlan {
    pub missing: usize,
    pub missing_bytes: u64,
    pub in_cloud: usize,
    pub cloud_bytes: u64,
}

fn missing(cat: &Catalog, idx: &HashMap<String, Entry>, all: bool) -> Result<Vec<Entry>> {
    let mut have = HashSet::new();
    if !all {
        let mut photos = cat.timeline(None)?;
        photos.extend(cat.private_timeline()?);
        have.extend(photos.into_iter().map(|p| p.hash));
    }
    let mut v: Vec<Entry> = idx.values().filter(|e| !have.contains(&e.h)).cloned().collect();
    v.sort_by(|a, b| a.d.cmp(&b.d).then(a.n.cmp(&b.n)));
    Ok(v)
}

pub fn restore_plan(cat: &Catalog, data_dir: &Path) -> Result<RestorePlan> {
    let cfg = ready_config(data_dir)?;
    let remote = connect(&cfg)?;
    restore_plan_with(&remote, cat, data_dir)
}

#[doc(hidden)]
pub fn restore_plan_with(remote: &dyn Remote, cat: &Catalog, data_dir: &Path) -> Result<RestorePlan> {
    let cfg = ready_config(data_dir)?;
    let idx = sync_index(remote, &cfg, data_dir)?;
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

pub const RESTORE_DIR: &str = "Restauradas de MEGA";
const MESES: [&str; 12] = [
    "01 enero", "02 febrero", "03 marzo", "04 abril", "05 mayo", "06 junio",
    "07 julio", "08 agosto", "09 septiembre", "10 octubre", "11 noviembre", "12 diciembre",
];

pub fn restore(
    cat: &Catalog,
    data_dir: &Path,
    dest: &Path,
    all: bool,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(&Progress) + Sync),
) -> Result<RestoreReport> {
    let cfg = ready_config(data_dir)?;
    let remote = connect(&cfg)?;
    restore_with(&remote, cat, data_dir, dest, all, cancel, on_progress)
}

/// Descarga y descifra en `dest/Restauradas de MEGA/<año>/<mes>/` lo que falte
/// en este dispositivo (o todo, con `all`). Nunca sobrescribe nada.
#[doc(hidden)]
pub fn restore_with(
    remote: &dyn Remote,
    cat: &Catalog,
    data_dir: &Path,
    dest: &Path,
    all: bool,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(&Progress) + Sync),
) -> Result<RestoreReport> {
    let cfg = ready_config(data_dir)?;
    let key = cfg.key()?;
    let idx = sync_index(remote, &cfg, data_dir)?;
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
        match restore_one(remote, &key, e, &root) {
            Ok(_) => rep.restored += 1,
            Err(err) => {
                let msg = err.to_string();
                rep.failed.push((e.n.clone(), msg.clone()));
                if msg == MSG_NO_NET || msg.starts_with("MEGA está lleno") || msg.contains("sesión") {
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
    if s.is_empty() || s == ".." { "foto".into() } else { s }
}

fn restore_one(remote: &dyn Remote, key: &[u8; 32], e: &Entry, root: &Path) -> Result<PathBuf> {
    let sub = match e.d.as_deref() {
        Some(d) if d.len() >= 7 && d.is_char_boundary(4) && d.is_char_boundary(5) && d.is_char_boundary(7) && d[..4].chars().all(|c| c.is_ascii_digit()) => {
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
        for i in 0..e.p {
            let bname = blob_name(key, &e.h, i);
            let blob = remote.get(Dir::Datos, &bname)?;
            let plain = open(key, bname.as_bytes(), &blob, MAGIC_BLOB)?;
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
    fn nombres_fijos_y_secretos() {
        let k1 = [1u8; 32];
        let k2 = [2u8; 32];
        assert_eq!(blob_name(&k1, "abc", 0), blob_name(&k1, "abc", 0));
        assert_ne!(blob_name(&k1, "abc", 0), blob_name(&k1, "abc", 1));
        assert_ne!(blob_name(&k1, "abc", 0), blob_name(&k2, "abc", 0));
        assert!(!blob_name(&k1, "abc", 0).contains("abc"));
    }

    #[test]
    fn trozo_cambiado_de_sitio_no_se_acepta() {
        let k = [7u8; 32];
        let a = blob_name(&k, "h", 0);
        let b = blob_name(&k, "h", 1);
        let blob = seal(&k, a.as_bytes(), b"hola", MAGIC_BLOB).unwrap();
        assert_eq!(open(&k, a.as_bytes(), &blob, MAGIC_BLOB).unwrap(), b"hola");
        assert!(open(&k, b.as_bytes(), &blob, MAGIC_BLOB).is_err());
    }

    #[test]
    fn jsonl_tolera_linea_cortada() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.jsonl");
        let e = Entry { h: "a".into(), n: "a.jpg".into(), d: None, s: 1, m: None, mn: 0, p: 1, ps: PIECE };
        append_jsonl(&p, &[e.clone()]).unwrap();
        fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"{\"h\":\"b\",\"n").unwrap();
        append_jsonl(&p, &[Entry { h: "c".into(), ..e }]).unwrap();
        let v = read_jsonl(&p);
        assert_eq!(v.iter().map(|e| e.h.as_str()).collect::<Vec<_>>(), vec!["a", "c"]);
    }
}
