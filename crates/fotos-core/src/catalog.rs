//! Catálogo local (SQLite) en la carpeta de datos del usuario.
//!
//! Modelo:
//! - `volumes`: cada unidad, identificada por su clave estable (no por la letra).
//! - `sources`: carpetas que el usuario ha añadido, relativas a su unidad.
//! - `files`:   cada archivo encontrado (unidad + ruta relativa). Único por ubicación.
//! - `photos`:  cada foto distinta, única por contenido (hash). Si la misma foto
//!              está en el PC y en un pendrive, hay dos `files` y una sola `photo`:
//!              en la app se ve una vez.

use std::path::{Path, PathBuf};

use std::collections::HashMap;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;

use crate::metadata::{DateSource, MediaKind, PhotoMeta};
use crate::volume::VolumeInfo;
use crate::Result;

#[derive(Debug, Clone, Serialize)]
pub struct PersonRow {
    pub id: i64,
    pub name: Option<String>,
    pub hidden: bool,
    pub cover_face: i64,
    /// 0 persona, 1 gato, 2 perro.
    pub kind: u8,
    /// Miniatura de la foto de portada (por si la cara se marcó a mano y no tiene recorte).
    pub cover_thumb: Option<String>,
    pub photo_ids: Vec<i64>,
}

pub struct Catalog {
    conn: Connection,
}

#[derive(Debug, Clone)]
pub struct FileRow {
    pub id: i64,
    pub size: i64,
    pub mtime_ns: i64,
    pub status: String,
    pub photo_id: Option<i64>,
    /// Versión de la app que leyó el archivo (ver `scanner::META_VER`).
    pub meta_ver: i64,
    /// Sin vista previa o con fecha aproximada: vale la pena volver a leerlo
    /// con una versión que sepa más.
    pub improvable: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct VolumeRow {
    pub id: i64,
    pub key: String,
    pub label: String,
    pub mount_root: String,
    pub removable: bool,
    pub connected: bool,
    pub photo_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PhotoRow {
    pub id: i64,
    pub hash: String,
    pub kind: String,
    /// Fecha efectiva: la corregida por el usuario si existe; si no, la detectada.
    pub date: Option<String>,
    pub date_source: String,
    pub date_approx: bool,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub thumb: Option<String>,
    /// Nombre de archivo de una de sus ubicaciones.
    pub name: String,
    /// `true` si ninguna de sus unidades está conectada ahora.
    pub offline: bool,
    /// Giro elegido por el usuario (0, 90, 180, 270). Solo en el catálogo.
    pub rotation: i64,
    /// Ciudad o pueblo (solo si la foto tiene GPS).
    pub place: Option<String>,
    pub favorite: bool,
    /// Tamaño del archivo (de una de sus copias), en bytes.
    pub size: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrashRow {
    pub file_id: i64,
    pub photo: Option<PhotoRow>,
    pub name: String,
    pub original_path: String,
    pub trashed_at: String,
    pub days_left: i64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SpaceReport {
    /// Bytes que ocupan las copias repetidas (sin contar una de cada).
    pub duplicates_bytes: i64,
    pub duplicates_files: i64,
    pub blurry_bytes: i64,
    pub blurry_count: i64,
    pub screenshots_bytes: i64,
    pub screenshots_count: i64,
    pub big_videos: Vec<(i64, i64)>, // (photo_id, bytes)
    pub trash_bytes: i64,
    pub trash_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlbumRow {
    pub id: i64,
    pub name: String,
    pub user_named: bool,
    pub start: Option<String>,
    pub end: Option<String>,
    pub count: i64,
    pub cover: Option<String>,
    pub cover_rotation: i64,
}

#[derive(Debug, Clone)]
pub struct AlbumStat {
    pub id: i64,
    pub start: String,
    pub end: String,
    pub lat_sum: f64,
    pub lon_sum: f64,
    pub n: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FolderRow {
    pub volume_id: i64,
    pub volume_label: String,
    pub connected: bool,
    /// Ruta de la carpeta relativa a la unidad, con `/`.
    pub folder: String,
    /// Ruta completa para mostrar.
    pub full_path: String,
    pub count: i64,
    pub cover: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Location {
    pub file_id: i64,
    pub volume_label: String,
    pub removable: bool,
    pub connected: bool,
    pub rel_path: String,
    /// Ruta completa actual (si la unidad está conectada) o la última conocida.
    pub full_path: String,
}

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS volumes (
    id          INTEGER PRIMARY KEY,
    key         TEXT NOT NULL UNIQUE,
    label       TEXT NOT NULL,
    mount_root  TEXT NOT NULL,
    removable   INTEGER NOT NULL DEFAULT 0,
    connected   INTEGER NOT NULL DEFAULT 1,
    last_seen   TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS sources (
    id         INTEGER PRIMARY KEY,
    volume_id  INTEGER NOT NULL REFERENCES volumes(id),
    rel_path   TEXT NOT NULL,
    UNIQUE (volume_id, rel_path)
);

CREATE TABLE IF NOT EXISTS photos (
    id            INTEGER PRIMARY KEY,
    hash          TEXT NOT NULL UNIQUE,
    kind          TEXT NOT NULL,
    taken_at      TEXT,
    date_source   TEXT NOT NULL,
    user_taken_at TEXT,
    lat           REAL,
    lon           REAL,
    width         INTEGER,
    height        INTEGER,
    thumb         TEXT,
    sharpness     REAL,
    review_ok     INTEGER NOT NULL DEFAULT 0,
    user_rotation INTEGER NOT NULL DEFAULT 0,
    place         TEXT,
    place_region  TEXT,
    place_cc      TEXT,
    place_checked INTEGER NOT NULL DEFAULT 0,
    favorite      INTEGER NOT NULL DEFAULT 0,
    private       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS photos_date ON photos (COALESCE(user_taken_at, taken_at));

CREATE TABLE IF NOT EXISTS files (
    id         INTEGER PRIMARY KEY,
    volume_id  INTEGER NOT NULL REFERENCES volumes(id),
    rel_path   TEXT NOT NULL,
    size       INTEGER NOT NULL,
    mtime_ns   INTEGER NOT NULL,
    photo_id   INTEGER REFERENCES photos(id),
    status     TEXT NOT NULL,          -- ok | unreadable | missing | trashed
    error      TEXT,
    scan_gen   INTEGER NOT NULL,
    UNIQUE (volume_id, rel_path)
);
CREATE INDEX IF NOT EXISTS files_photo ON files (photo_id);

CREATE TABLE IF NOT EXISTS albums (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    user_named  INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS album_photos (
    album_id  INTEGER NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
    photo_id  INTEGER NOT NULL REFERENCES photos(id),
    how       TEXT NOT NULL,           -- gps | confirmed
    PRIMARY KEY (album_id, photo_id)
);
CREATE INDEX IF NOT EXISTS album_photos_photo ON album_photos (photo_id);
CREATE TABLE IF NOT EXISTS album_rejected (
    album_id  INTEGER NOT NULL,
    photo_id  INTEGER NOT NULL,
    PRIMARY KEY (album_id, photo_id)
);

CREATE TABLE IF NOT EXISTS my_albums (
    id      INTEGER PRIMARY KEY,
    name    TEXT NOT NULL,
    created TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS my_album_photos (
    album_id INTEGER NOT NULL REFERENCES my_albums(id) ON DELETE CASCADE,
    photo_id INTEGER NOT NULL REFERENCES photos(id),
    added    TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (album_id, photo_id)
);

CREATE TABLE IF NOT EXISTS photo_tags (
    photo_id INTEGER NOT NULL,         -- qué sale en la foto (clases de ImageNet)
    label    INTEGER NOT NULL,
    score    REAL NOT NULL,
    PRIMARY KEY (photo_id, label)
);
CREATE INDEX IF NOT EXISTS photo_tags_label ON photo_tags (label);
CREATE TABLE IF NOT EXISTS content_done (
    photo_id INTEGER PRIMARY KEY       -- fotos ya analizadas
);

CREATE TABLE IF NOT EXISTS persons (
    id     INTEGER PRIMARY KEY,
    name   TEXT,
    hidden INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS faces (
    id        INTEGER PRIMARY KEY,
    photo_id  INTEGER NOT NULL,
    x REAL NOT NULL, y REAL NOT NULL, w REAL NOT NULL, h REAL NOT NULL,
    score     REAL NOT NULL,
    emb       BLOB NOT NULL,
    person_id INTEGER,
    excluded  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS faces_photo ON faces (photo_id);
CREATE INDEX IF NOT EXISTS faces_person ON faces (person_id);
CREATE TABLE IF NOT EXISTS faces_done (photo_id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS pets_done (photo_id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS sent_pc (
    hash    TEXT PRIMARY KEY,          -- fotos ya guardadas en el ordenador
    at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS trash (
    file_id     INTEGER PRIMARY KEY REFERENCES files(id),
    trash_rel   TEXT NOT NULL,         -- ruta dentro de la unidad, en .AppFotosPapelera
    trashed_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
INSERT OR IGNORE INTO meta (k, v) VALUES ('scan_gen', '0'), ('schema', '1');
"#;

impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        // Varias tareas (escaneo, análisis de contenido, caras, la interfaz…)
        // usan el catálogo a la vez: si otra está escribiendo, se espera su turno
        // en lugar de fallar con «database is locked».
        conn.busy_timeout(std::time::Duration::from_secs(120))?;
        conn.execute_batch("PRAGMA synchronous = NORMAL;")?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self { conn })
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self { conn })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    // ---------- unidades ----------

    /// Registra la unidad o, si ya existía (aunque tenga otra letra), actualiza
    /// dónde está montada ahora.
    pub fn upsert_volume(&self, v: &VolumeInfo) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO volumes (key, label, mount_root, removable, connected)
             VALUES (?1, ?2, ?3, ?4, 1)
             ON CONFLICT(key) DO UPDATE SET
                label = excluded.label,
                mount_root = excluded.mount_root,
                removable = excluded.removable,
                connected = 1,
                last_seen = datetime('now')",
            params![v.key, v.label, v.mount_root.to_string_lossy(), v.removable],
        )?;
        Ok(self
            .conn
            .query_row("SELECT id FROM volumes WHERE key = ?1", [&v.key], |r| r.get(0))?)
    }

    pub fn volume_by_key(&self, key: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM volumes WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    /// Sincroniza el estado «conectada / desconectada» con las unidades
    /// presentes. Devuelve las unidades ya conocidas que acaban de aparecer
    /// (para ofrecer «abrir su catálogo») y las nuevas que nunca se añadieron.
    pub fn sync_connected(&self, present: &[VolumeInfo]) -> Result<(Vec<i64>, Vec<VolumeInfo>)> {
        let mut reconnected = Vec::new();
        let mut unknown = Vec::new();
        let tx = self.write_tx()?;
        let previously: Vec<(i64, String, bool)> = {
            let mut st = tx.prepare("SELECT id, key, connected FROM volumes")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        for (id, key, was) in &previously {
            match present.iter().find(|p| &p.key == key) {
                Some(p) => {
                    tx.execute(
                        "UPDATE volumes SET connected = 1, mount_root = ?2, label = ?3,
                         last_seen = datetime('now') WHERE id = ?1",
                        params![id, p.mount_root.to_string_lossy(), p.label],
                    )?;
                    if !was {
                        reconnected.push(*id);
                    }
                }
                None => {
                    tx.execute("UPDATE volumes SET connected = 0 WHERE id = ?1", [id])?;
                }
            }
        }
        for p in present {
            if !previously.iter().any(|(_, k, _)| k == &p.key) {
                unknown.push(p.clone());
            }
        }
        tx.commit()?;
        Ok((reconnected, unknown))
    }

    pub fn volumes(&self) -> Result<Vec<VolumeRow>> {
        let mut st = self.conn.prepare(
            "SELECT v.id, v.key, v.label, v.mount_root, v.removable, v.connected,
                    (SELECT COUNT(DISTINCT f.photo_id) FROM files f JOIN photos p ON p.id = f.photo_id
                      WHERE f.volume_id = v.id AND f.status = 'ok' AND p.private = 0)
             FROM volumes v ORDER BY v.label",
        )?;
        let rows = st.query_map([], |r| {
            Ok(VolumeRow {
                id: r.get(0)?,
                key: r.get(1)?,
                label: r.get(2)?,
                mount_root: r.get(3)?,
                removable: r.get(4)?,
                connected: r.get(5)?,
                photo_count: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------- carpetas de origen ----------

    pub fn add_source(&self, volume_id: i64, rel_path: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT OR IGNORE INTO sources (volume_id, rel_path) VALUES (?1, ?2)",
            params![volume_id, rel_path],
        )?;
        Ok(self.conn.query_row(
            "SELECT id FROM sources WHERE volume_id = ?1 AND rel_path = ?2",
            params![volume_id, rel_path],
            |r| r.get(0),
        )?)
    }

    /// Carpetas añadidas de una unidad, como rutas absolutas en su montaje actual.
    pub fn sources_of_volume(&self, volume_id: i64) -> Result<Vec<PathBuf>> {
        let mut st = self.conn.prepare(
            "SELECT v.mount_root, s.rel_path FROM sources s JOIN volumes v ON v.id = s.volume_id
             WHERE s.volume_id = ?1",
        )?;
        let rows = st.query_map([volume_id], |r| {
            let root: String = r.get(0)?;
            let rel: String = r.get(1)?;
            Ok(crate::paths::from_rel(Path::new(&root), &rel))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------- escaneo ----------

    pub fn next_scan_gen(&self) -> Result<i64> {
        self.conn
            .execute("UPDATE meta SET v = CAST(v AS INTEGER) + 1 WHERE k = 'scan_gen'", [])?;
        Ok(self
            .conn
            .query_row("SELECT CAST(v AS INTEGER) FROM meta WHERE k = 'scan_gen'", [], |r| r.get(0))?)
    }

    pub fn file(&self, volume_id: i64, rel_path: &str) -> Result<Option<FileRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, size, mtime_ns, status, photo_id, meta_ver FROM files
                 WHERE volume_id = ?1 AND rel_path = ?2",
                params![volume_id, rel_path],
                |r| {
                    Ok(FileRow {
                        id: r.get(0)?,
                        size: r.get(1)?,
                        mtime_ns: r.get(2)?,
                        status: r.get(3)?,
                        photo_id: r.get(4)?,
                        meta_ver: r.get(5)?,
                        improvable: false,
                    })
                },
            )
            .optional()?)
    }

    /// Todos los archivos conocidos de una unidad, por ruta relativa.
    pub fn files_of_volume(&self, volume_id: i64) -> Result<std::collections::HashMap<String, FileRow>> {
        let mut st = self.conn.prepare(
            "SELECT f.rel_path, f.id, f.size, f.mtime_ns, f.status, f.photo_id, f.meta_ver,
                    p.id IS NULL
                    OR (p.kind = 'image' AND p.thumb IS NULL)
                    OR (p.kind = 'video' AND p.date_source IN ('file', 'filename'))
                    OR (p.kind = 'image' AND p.date_source IN ('file', 'filename'))
             FROM files f LEFT JOIN photos p ON p.id = f.photo_id WHERE f.volume_id = ?1",
        )?;
        let rows = st.query_map([volume_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                FileRow {
                    id: r.get(1)?,
                    size: r.get(2)?,
                    mtime_ns: r.get(3)?,
                    status: r.get(4)?,
                    photo_id: r.get(5)?,
                    meta_ver: r.get(6)?,
                    improvable: r.get(7)?,
                },
            ))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Carpetas (rutas relativas) donde llegaron los últimos archivos de la
    /// unidad, la más reciente primero.
    pub fn recent_dirs(&self, volume_id: i64, limit: usize) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT rel_path FROM files WHERE volume_id = ?1 AND status = 'ok' ORDER BY id DESC LIMIT 500",
        )?;
        let mut out: Vec<String> = Vec::new();
        for rel in st.query_map([volume_id], |r| r.get::<_, String>(0))? {
            let rel = rel?;
            let dir = rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
            if !out.contains(&dir) {
                out.push(dir);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Como `files_of_volume`, pero sin mirar las fotos (más rápido): para la
    /// búsqueda automática, que solo necesita saber qué archivos ya conoce.
    pub fn files_of_volume_light(&self, volume_id: i64) -> Result<std::collections::HashMap<String, FileRow>> {
        let mut st = self.conn.prepare(
            "SELECT rel_path, id, size, mtime_ns, status, photo_id, meta_ver FROM files WHERE volume_id = ?1",
        )?;
        let rows = st.query_map([volume_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                FileRow {
                    id: r.get(1)?,
                    size: r.get(2)?,
                    mtime_ns: r.get(3)?,
                    status: r.get(4)?,
                    photo_id: r.get(5)?,
                    meta_ver: r.get(6)?,
                    improvable: false,
                },
            ))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Marca como desaparecidos estos archivos (la búsqueda automática ya sabe
    /// cuáles faltan sin tener que tocar todos los demás).
    pub fn mark_missing_ids(&self, ids: &[i64]) -> Result<usize> {
        let mut n = 0;
        let mut st = self.conn.prepare(
            "UPDATE files SET status = 'missing' WHERE id = ?1 AND status NOT IN ('missing', 'trashed')",
        )?;
        for id in ids {
            n += st.execute([id])?;
        }
        Ok(n)
    }

    pub fn touch_file(&self, id: i64, gen: i64) -> Result<()> {
        self.conn
            .execute("UPDATE files SET scan_gen = ?2 WHERE id = ?1", params![id, gen])?;
        Ok(())
    }

    /// Devuelve el id de la foto con ese contenido, creándola si no existe, y
    /// si ya existía (`true` = es un duplicado de otra ubicación).
    pub fn upsert_photo(
        &self,
        hash: &str,
        kind: MediaKind,
        meta: &PhotoMeta,
        dims: Option<(u32, u32)>,
        thumb: Option<&str>,
        sharpness: Option<f64>,
    ) -> Result<(i64, bool)> {
        self.upsert_photo_ex(hash, kind, meta, dims, thumb, sharpness, false)
    }

    /// Como `upsert_photo`. `refresh`: se ha vuelto a leer un archivo ya
    /// catalogado con una versión que fecha mejor, así que su fecha nueva
    /// sustituye a la anterior (salvo la de Google Takeout, que viene de otra copia).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_photo_ex(
        &self,
        hash: &str,
        kind: MediaKind,
        meta: &PhotoMeta,
        dims: Option<(u32, u32)>,
        thumb: Option<&str>,
        sharpness: Option<f64>,
        refresh: bool,
    ) -> Result<(i64, bool)> {
        if let Some(id) = self
            .conn
            .query_row("SELECT id FROM photos WHERE hash = ?1", [hash], |r| r.get::<_, i64>(0))
            .optional()?
        {
            if let Some(t) = thumb {
                self.conn.execute(
                    "UPDATE photos SET thumb = COALESCE(thumb, ?2), sharpness = COALESCE(sharpness, ?3),
                        width = COALESCE(width, ?4), height = COALESCE(height, ?5)
                     WHERE id = ?1",
                    params![id, t, sharpness, dims.map(|d| d.0), dims.map(|d| d.1)],
                )?;
            }
            // Otra copia (o una versión nueva de la app) sabe más de la foto:
            // mejor fecha o lugar. La fecha corregida por el usuario no se toca.
            let (src, old, has_gps): (String, Option<String>, bool) = self.conn.query_row(
                "SELECT date_source, taken_at, lat IS NOT NULL FROM photos WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            if let (Some(t), Some(ds)) = (&meta.taken_at, meta.date_source) {
                let better = DateSource::rank(ds.as_str()) > DateSource::rank(&src);
                let reread = refresh
                    && old.as_deref() != Some(t.as_str())
                    && (src != "google" || ds.as_str() == "exif");
                if better || reread {
                    self.conn.execute(
                        "UPDATE photos SET taken_at = ?2, date_source = ?3 WHERE id = ?1",
                        params![id, t, ds.as_str()],
                    )?;
                }
            }
            if !has_gps {
                if let (Some(lat), Some(lon)) = (meta.lat, meta.lon) {
                    self.conn.execute(
                        "UPDATE photos SET lat = ?2, lon = ?3, place_checked = 0 WHERE id = ?1",
                        params![id, lat, lon],
                    )?;
                }
            }
            return Ok((id, true));
        }
        self.conn.execute(
            "INSERT INTO photos (hash, kind, taken_at, date_source, lat, lon, width, height, thumb, sharpness)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                hash,
                kind.as_str(),
                meta.taken_at,
                meta.date_source.map(|d| d.as_str()).unwrap_or("file"),
                meta.lat,
                meta.lon,
                dims.map(|d| d.0),
                dims.map(|d| d.1),
                thumb,
                sharpness,
            ],
        )?;
        Ok((self.conn.last_insert_rowid(), false))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_file(
        &self,
        volume_id: i64,
        rel_path: &str,
        size: i64,
        mtime_ns: i64,
        photo_id: Option<i64>,
        status: &str,
        error: Option<&str>,
        gen: i64,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO files (volume_id, rel_path, size, mtime_ns, photo_id, status, error, scan_gen, meta_ver)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(volume_id, rel_path) DO UPDATE SET
                size = excluded.size, mtime_ns = excluded.mtime_ns, photo_id = excluded.photo_id,
                status = excluded.status, error = excluded.error, scan_gen = excluded.scan_gen,
                meta_ver = excluded.meta_ver",
            params![volume_id, rel_path, size, mtime_ns, photo_id, status, error, gen, crate::scanner::META_VER],
        )?;
        Ok(self.conn.query_row(
            "SELECT id FROM files WHERE volume_id = ?1 AND rel_path = ?2",
            params![volume_id, rel_path],
            |r| r.get(0),
        )?)
    }

    /// Marca como desaparecidos los archivos de esa carpeta que no se vieron
    /// en este escaneo (el usuario los borró o movió fuera de la app).
    pub fn mark_missing(&self, volume_id: i64, rel_prefix: &str, gen: i64) -> Result<usize> {
        let like = if rel_prefix.is_empty() {
            "%".to_string()
        } else {
            format!("{}/%", rel_prefix.replace('%', "\\%").replace('_', "\\_"))
        };
        Ok(self.conn.execute(
            "UPDATE files SET status = 'missing'
             WHERE volume_id = ?1 AND scan_gen < ?2 AND status NOT IN ('missing', 'trashed')
               AND rel_path LIKE ?3 ESCAPE '\\'",
            params![volume_id, gen, like],
        )?)
    }

    /// Empieza una escritura reservando el turno desde el principio
    /// (`BEGIN IMMEDIATE`). Con un `BEGIN` normal, si otra conexión escribe
    /// mientras esta solo ha leído, SQLite devuelve «database is locked» al
    /// instante sin esperar; así se espera hasta `busy_timeout`.
    pub fn begin(&self) -> Result<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(())
    }

    fn write_tx(&self) -> Result<Transaction<'_>> {
        Ok(Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?)
    }

    pub fn commit(&self) -> Result<()> {
        self.conn.execute_batch("COMMIT")?;
        Ok(())
    }

    // ---------- consultas ----------

    /// Todas las fotos visibles (con al menos una ubicación existente),
    /// de la más reciente a la más antigua.
    /// Todas las fotos visibles (sin las de la carpeta privada).
    pub fn timeline(&self, volume_id: Option<i64>) -> Result<Vec<PhotoRow>> {
        self.timeline_ex(volume_id, false)
    }

    /// Solo las fotos de la carpeta privada.
    pub fn private_timeline(&self) -> Result<Vec<PhotoRow>> {
        self.timeline_ex(None, true)
    }

    fn timeline_ex(&self, volume_id: Option<i64>, private: bool) -> Result<Vec<PhotoRow>> {
        let mut st = self.conn.prepare(
            // Los archivos de cada foto se agrupan de una vez (antes, tres
            // subconsultas por foto: más del doble de lento con miles de fotos).
            "WITH fo AS (
                SELECT f.photo_id AS pid, MIN(f.rel_path) AS rel, MAX(v.connected) AS con,
                       MAX(f.size) AS size, MAX(?1 IS NULL OR f.volume_id = ?1) AS inv
                FROM files f JOIN volumes v ON v.id = f.volume_id
                WHERE f.status = 'ok' GROUP BY f.photo_id)
             SELECT p.id, p.hash, p.kind, COALESCE(p.user_taken_at, p.taken_at),
                    CASE WHEN p.user_taken_at IS NOT NULL THEN 'manual' ELSE p.date_source END,
                    p.lat, p.lon, p.width, p.height, p.thumb, fo.rel, NOT fo.con,
                    p.user_rotation, p.place, p.favorite, fo.size
             FROM fo JOIN photos p ON p.id = fo.pid
             WHERE fo.inv AND p.private = ?2
             ORDER BY COALESCE(p.user_taken_at, p.taken_at) DESC, p.id DESC",
        )?;
        let rows = st.query_map(params![volume_id, private], |r| {
            let src: String = r.get(4)?;
            let rel: String = r.get(10)?;
            Ok(PhotoRow {
                id: r.get(0)?,
                hash: r.get(1)?,
                kind: r.get(2)?,
                date: r.get(3)?,
                date_approx: src == "file" || src == "filename",
                date_source: src,
                lat: r.get(5)?,
                lon: r.get(6)?,
                width: r.get(7)?,
                height: r.get(8)?,
                thumb: r.get(9)?,
                name: rel.rsplit('/').next().unwrap_or(&rel).to_string(),
                offline: r.get(11)?,
                rotation: r.get(12)?,
                place: r.get(13)?,
                favorite: r.get(14)?,
                size: r.get::<_, Option<i64>>(15)?.unwrap_or(0),
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn locations(&self, photo_id: i64) -> Result<Vec<Location>> {
        self.locations_where("f.photo_id = ?1", photo_id)
    }

    /// Ubicación de una copia concreta (por id de archivo).
    pub fn location_of_file(&self, file_id: i64) -> Result<Option<Location>> {
        Ok(self.locations_where("f.id = ?1", file_id)?.into_iter().next())
    }

    fn locations_where(&self, cond: &str, id: i64) -> Result<Vec<Location>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT v.label, v.connected, v.mount_root, f.rel_path, f.id, v.removable
             FROM files f JOIN volumes v ON v.id = f.volume_id
             WHERE {cond} AND f.status = 'ok' ORDER BY v.connected DESC, v.label, f.rel_path"
        ))?;
        let rows = st.query_map([id], |r| {
            let root: String = r.get(2)?;
            let rel: String = r.get(3)?;
            Ok(Location {
                file_id: r.get(4)?,
                removable: r.get(5)?,
                volume_label: r.get(0)?,
                connected: r.get(1)?,
                full_path: crate::paths::from_rel(Path::new(&root), &rel)
                    .to_string_lossy()
                    .into_owned(),
                rel_path: rel,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Corrige la fecha **solo en el catálogo**. `None` vuelve a la detectada.
    pub fn set_user_date(&self, photo_id: i64, date: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE photos SET user_taken_at = ?2 WHERE id = ?1",
            params![photo_id, date],
        )?;
        Ok(())
    }

    // ---------- revisar (la app nunca borra: solo señala) ----------

    /// Fotos guardadas en más de un sitio (copias idénticas), con sus ubicaciones.
    pub fn review_duplicates(&self) -> Result<Vec<(PhotoRow, Vec<Location>)>> {
        let ids: Vec<i64> = {
            let mut st = self.conn.prepare(
                "SELECT photo_id FROM files WHERE status = 'ok' AND photo_id IS NOT NULL
                 GROUP BY photo_id HAVING COUNT(*) > 1",
            )?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let all = self.timeline(None)?;
        let mut out = Vec::new();
        for p in all.into_iter().filter(|p| ids.contains(&p.id)) {
            let locs = self.locations(p.id)?;
            out.push((p, locs));
        }
        Ok(out)
    }

    /// Fotos posiblemente borrosas que el usuario no ha marcado como buenas.
    pub fn review_blurry(&self, threshold: f64) -> Result<Vec<PhotoRow>> {
        let ids: Vec<i64> = {
            let mut st = self.conn.prepare(
                "SELECT id FROM photos WHERE kind = 'image' AND review_ok = 0 AND private = 0
                 AND sharpness IS NOT NULL AND sharpness < ?1",
            )?;
            let rows = st.query_map([threshold], |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        Ok(self.timeline(None)?.into_iter().filter(|p| ids.contains(&p.id)).collect())
    }

    /// «Está bien»: la quita de la lista de borrosas.
    pub fn mark_review_ok(&self, photo_id: i64, ok: bool) -> Result<()> {
        self.conn
            .execute("UPDATE photos SET review_ok = ?2 WHERE id = ?1", params![photo_id, ok])?;
        Ok(())
    }

    /// Giro de la foto, guardado **solo en el catálogo**.
    pub fn set_rotation(&self, photo_id: i64, degrees: i64) -> Result<()> {
        let d = degrees.rem_euclid(360) / 90 * 90;
        self.conn
            .execute("UPDATE photos SET user_rotation = ?2 WHERE id = ?1", params![photo_id, d])?;
        Ok(())
    }

    /// Miniatura creada después (p. ej. la de un vídeo, hecha por la interfaz).
    pub fn set_thumb(&self, photo_id: i64, thumb: &str, width: Option<u32>, height: Option<u32>) -> Result<()> {
        self.conn.execute(
            "UPDATE photos SET thumb = ?2, width = COALESCE(width, ?3), height = COALESCE(height, ?4) WHERE id = ?1",
            params![photo_id, thumb, width, height],
        )?;
        Ok(())
    }

    pub fn photo_hash(&self, photo_id: i64) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT hash FROM photos WHERE id = ?1", [photo_id], |r| r.get(0)).optional()?)
    }

    /// Ruta completa actual de un archivo y si su unidad está conectada.
    pub fn file_path(&self, file_id: i64) -> Result<Option<(String, bool)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT v.mount_root, f.rel_path, v.connected FROM files f
                 JOIN volumes v ON v.id = f.volume_id WHERE f.id = ?1 AND f.status = 'ok'",
                [file_id],
                |r| {
                    let root: String = r.get(0)?;
                    let rel: String = r.get(1)?;
                    Ok((
                        crate::paths::from_rel(Path::new(&root), &rel).to_string_lossy().into_owned(),
                        r.get(2)?,
                    ))
                },
            )
            .optional()?)
    }

    /// (unidad, ruta relativa, ruta completa, unidad conectada) de una copia.
    pub fn file_info(&self, file_id: i64) -> Result<Option<(i64, String, String, bool)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT f.volume_id, f.rel_path, v.mount_root, v.connected FROM files f
                 JOIN volumes v ON v.id = f.volume_id WHERE f.id = ?1 AND f.status = 'ok'",
                [file_id],
                |r| {
                    let rel: String = r.get(1)?;
                    let root: String = r.get(2)?;
                    let full = crate::paths::from_rel(Path::new(&root), &rel).to_string_lossy().into_owned();
                    Ok((r.get(0)?, rel, full, r.get(3)?))
                },
            )
            .optional()?)
    }

    /// Fecha de la foto de un archivo (la corregida por el usuario si la hay).
    pub fn file_date(&self, file_id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT COALESCE(p.user_taken_at, p.taken_at) FROM files f JOIN photos p ON p.id = f.photo_id WHERE f.id = ?1",
                [file_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Raíz actual de una unidad, si está conectada.
    pub fn volume_root(&self, volume_id: i64) -> Result<Option<PathBuf>> {
        Ok(self
            .conn
            .query_row(
                "SELECT mount_root FROM volumes WHERE id = ?1 AND connected = 1",
                [volume_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(PathBuf::from))
    }

    /// La copia se ha movido a otra unidad desde la app.
    pub fn relocate_file(&self, file_id: i64, volume_id: i64, rel_path: &str) -> Result<()> {
        // Si el catálogo ya tenía una fila para el destino (antigua), se sustituye.
        self.conn.execute(
            "DELETE FROM files WHERE volume_id = ?1 AND rel_path = ?2 AND id != ?3",
            params![volume_id, rel_path, file_id],
        )?;
        self.conn.execute(
            "UPDATE files SET volume_id = ?2, rel_path = ?3 WHERE id = ?1",
            params![file_id, volume_id, rel_path],
        )?;
        // Que los próximos escaneos de esa unidad incluyan la carpeta de destino.
        let folder = rel_path.rsplit_once('/').map(|x| x.0).unwrap_or("");
        let covered: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sources WHERE volume_id = ?1
                AND (rel_path = '' OR ?2 = rel_path OR ?2 LIKE rel_path || '/%'))",
            params![volume_id, folder],
            |r| r.get(0),
        )?;
        if !covered {
            self.add_source(volume_id, folder)?;
        }
        Ok(())
    }

    /// El archivo se ha enviado a la Papelera desde la app.
    pub fn mark_file_deleted(&self, file_id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE files SET status = 'missing' WHERE id = ?1", [file_id])?;
        Ok(())
    }

    /// Deja de mostrar una unidad en la app. **No borra ningún archivo**:
    /// solo olvida su catálogo. Se puede volver a añadir cuando se quiera.
    pub fn remove_volume(&self, volume_id: i64) -> Result<()> {
        let tx = self.write_tx()?;
        tx.execute("DELETE FROM files WHERE volume_id = ?1", [volume_id])?;
        tx.execute("DELETE FROM sources WHERE volume_id = ?1", [volume_id])?;
        tx.execute("DELETE FROM volumes WHERE id = ?1", [volume_id])?;
        tx.commit()?;
        Ok(())
    }

    // ---------- lugares y álbumes ----------

    pub fn photos_without_place(&self) -> Result<Vec<(i64, f64, f64)>> {
        let mut st = self.conn.prepare(
            "SELECT id, lat, lon FROM photos WHERE lat IS NOT NULL AND place_checked = 0",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_place(&self, photo_id: i64, p: Option<&crate::places::Place>) -> Result<()> {
        self.conn.execute(
            "UPDATE photos SET place = ?2, place_region = ?3, place_cc = ?4, place_checked = 1 WHERE id = ?1",
            params![photo_id, p.map(|x| &x.name), p.map(|x| &x.region), p.map(|x| &x.cc)],
        )?;
        Ok(())
    }

    pub fn album_gps_stats(&self) -> Result<Vec<AlbumStat>> {
        let mut st = self.conn.prepare(
            "SELECT a.album_id, MIN(COALESCE(p.user_taken_at, p.taken_at)), MAX(COALESCE(p.user_taken_at, p.taken_at)),
                    SUM(p.lat), SUM(p.lon), COUNT(*)
             FROM album_photos a JOIN photos p ON p.id = a.photo_id
             WHERE p.lat IS NOT NULL GROUP BY a.album_id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(AlbumStat { id: r.get(0)?, start: r.get(1)?, end: r.get(2)?, lat_sum: r.get(3)?, lon_sum: r.get(4)?, n: r.get(5)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    const VISIBLE: &'static str =
        "EXISTS (SELECT 1 FROM files f WHERE f.photo_id = p.id AND f.status = 'ok')";

    pub fn unassigned_gps_photos(&self) -> Result<Vec<(i64, String, f64, f64)>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT p.id, COALESCE(p.user_taken_at, p.taken_at), p.lat, p.lon FROM photos p
             WHERE p.lat IS NOT NULL AND COALESCE(p.user_taken_at, p.taken_at) IS NOT NULL AND {}
               AND NOT EXISTS (SELECT 1 FROM album_photos a WHERE a.photo_id = p.id)
             ORDER BY 2",
            Self::VISIBLE
        ))?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn create_album(&self, name: &str) -> Result<i64> {
        self.conn.execute("INSERT INTO albums (name) VALUES (?1)", [name])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn add_to_album(&self, album_id: i64, photo_id: i64, how: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO album_photos (album_id, photo_id, how) VALUES (?1, ?2, ?3)",
            params![album_id, photo_id, how],
        )?;
        Ok(())
    }

    /// Recalcula el nombre automático (si el usuario no lo ha renombrado).
    pub fn refresh_album_name(&self, album_id: i64) -> Result<()> {
        let user_named: bool = self
            .conn
            .query_row("SELECT user_named FROM albums WHERE id = ?1", [album_id], |r| r.get(0))?;
        if user_named {
            return Ok(());
        }
        let (start, end): (Option<String>, Option<String>) = self.conn.query_row(
            "SELECT MIN(COALESCE(p.user_taken_at, p.taken_at)), MAX(COALESCE(p.user_taken_at, p.taken_at))
             FROM album_photos a JOIN photos p ON p.id = a.photo_id WHERE a.album_id = ?1",
            [album_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let places: Vec<String> = {
            let mut st = self.conn.prepare(
                "SELECT COALESCE(p.place, '') FROM album_photos a JOIN photos p ON p.id = a.photo_id
                 WHERE a.album_id = ?1",
            )?;
            let rows = st.query_map([album_id], |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let name = match (start, end) {
            (Some(s), Some(e)) => crate::places::auto_name(&places, &s, &e),
            _ => "Álbum vacío".into(),
        };
        self.conn
            .execute("UPDATE albums SET name = ?2 WHERE id = ?1", params![album_id, name])?;
        Ok(())
    }

    pub fn albums(&self) -> Result<Vec<AlbumRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT al.id, al.name, al.user_named,
                    MIN(COALESCE(p.user_taken_at, p.taken_at)), MAX(COALESCE(p.user_taken_at, p.taken_at)),
                    COUNT(p.id),
                    (SELECT p2.thumb FROM album_photos a2 JOIN photos p2 ON p2.id = a2.photo_id
                      WHERE a2.album_id = al.id AND p2.thumb IS NOT NULL AND p2.private = 0 ORDER BY p2.lat IS NULL, p2.id LIMIT 1),
                    (SELECT p2.user_rotation FROM album_photos a2 JOIN photos p2 ON p2.id = a2.photo_id
                      WHERE a2.album_id = al.id AND p2.thumb IS NOT NULL AND p2.private = 0 ORDER BY p2.lat IS NULL, p2.id LIMIT 1)
             FROM albums al
             JOIN album_photos a ON a.album_id = al.id
             JOIN photos p ON p.id = a.photo_id AND p.private = 0 AND {}
             GROUP BY al.id
             ORDER BY 4 DESC",
            Self::VISIBLE
        ))?;
        let rows = st.query_map([], |r| {
            Ok(AlbumRow {
                id: r.get(0)?,
                name: r.get(1)?,
                user_named: r.get(2)?,
                start: r.get(3)?,
                end: r.get(4)?,
                count: r.get(5)?,
                cover: r.get(6)?,
                cover_rotation: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Pares (álbum, foto) de todos los álbumes.
    pub fn album_members(&self) -> Result<Vec<(i64, i64)>> {
        let mut st = self.conn.prepare("SELECT album_id, photo_id FROM album_photos")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn rename_album(&self, album_id: i64, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            self.conn.execute("UPDATE albums SET user_named = 0 WHERE id = ?1", [album_id])?;
            return self.refresh_album_name(album_id);
        }
        self.conn.execute(
            "UPDATE albums SET name = ?2, user_named = 1 WHERE id = ?1",
            params![album_id, name],
        )?;
        Ok(())
    }

    /// Une `from` dentro de `into`.
    pub fn merge_albums(&self, into: i64, from: i64) -> Result<()> {
        if into == from {
            return Ok(());
        }
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT OR IGNORE INTO album_photos (album_id, photo_id, how)
             SELECT ?1, photo_id, how FROM album_photos WHERE album_id = ?2",
            params![into, from],
        )?;
        tx.execute("DELETE FROM album_photos WHERE album_id = ?1", [from])?;
        tx.execute("DELETE FROM albums WHERE id = ?1", [from])?;
        tx.commit()?;
        self.refresh_album_name(into)
    }

    /// Divide un álbum: la foto indicada y las posteriores pasan a un álbum nuevo.
    pub fn split_album(&self, album_id: i64, from_photo_id: i64) -> Result<i64> {
        let date: String = self.conn.query_row(
            "SELECT COALESCE(user_taken_at, taken_at) FROM photos WHERE id = ?1",
            [from_photo_id],
            |r| r.get(0),
        )?;
        let new_id = self.create_album("")?;
        self.conn.execute(
            "UPDATE album_photos SET album_id = ?3
             WHERE album_id = ?1 AND photo_id IN (
                SELECT id FROM photos WHERE COALESCE(user_taken_at, taken_at) >= ?2)",
            params![album_id, date, new_id],
        )?;
        self.refresh_album_name(album_id)?;
        self.refresh_album_name(new_id)?;
        Ok(new_id)
    }

    pub fn dated_photos_with_album(&self) -> Result<Vec<(String, i64, crate::places::SeqInfo)>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT COALESCE(p.user_taken_at, p.taken_at), p.id, p.lat IS NOT NULL,
                    (SELECT a.album_id FROM album_photos a WHERE a.photo_id = p.id LIMIT 1)
             FROM photos p WHERE COALESCE(p.user_taken_at, p.taken_at) IS NOT NULL AND {}",
            Self::VISIBLE
        ))?;
        let rows = st.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, crate::places::SeqInfo { has_gps: r.get(2)?, album: r.get(3)? }))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn rejected_suggestions(&self) -> Result<std::collections::HashSet<(i64, i64)>> {
        let mut st = self.conn.prepare("SELECT album_id, photo_id FROM album_rejected")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Respuesta del usuario a «¿Añadir esta foto sin GPS al álbum?».
    pub fn answer_suggestion(&self, album_id: i64, photo_id: i64, accept: bool) -> Result<()> {
        if accept {
            self.add_to_album(album_id, photo_id, "confirmed")?;
            self.refresh_album_name(album_id)
        } else {
            self.conn.execute(
                "INSERT OR IGNORE INTO album_rejected (album_id, photo_id) VALUES (?1, ?2)",
                params![album_id, photo_id],
            )?;
            Ok(())
        }
    }

    // ---------- carpetas ----------

    pub fn folders(&self) -> Result<Vec<FolderRow>> {
        let mut st = self.conn.prepare(
            "SELECT f.volume_id, v.label, v.connected, v.mount_root, f.rel_path, p.id, p.thumb
             FROM files f JOIN volumes v ON v.id = f.volume_id JOIN photos p ON p.id = f.photo_id
             WHERE f.status = 'ok' AND p.private = 0
             ORDER BY COALESCE(p.user_taken_at, p.taken_at) DESC",
        )?;
        let mut map: HashMap<(i64, String), (FolderRow, std::collections::HashSet<i64>)> = HashMap::new();
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?;
        for row in rows {
            let (vid, label, connected, root, rel, pid, thumb) = row?;
            let folder = rel.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
            let e = map.entry((vid, folder.clone())).or_insert_with(|| {
                (
                    FolderRow {
                        volume_id: vid,
                        volume_label: label,
                        connected,
                        full_path: crate::paths::from_rel(Path::new(&root), &folder).to_string_lossy().into_owned(),
                        folder,
                        count: 0,
                        cover: None,
                    },
                    Default::default(),
                )
            });
            if e.1.insert(pid) {
                e.0.count += 1;
            }
            if e.0.cover.is_none() {
                e.0.cover = thumb;
            }
        }
        let mut out: Vec<FolderRow> = map.into_values().map(|x| x.0).collect();
        out.sort_by(|a, b| a.volume_label.cmp(&b.volume_label).then(a.folder.to_lowercase().cmp(&b.folder.to_lowercase())));
        Ok(out)
    }

    /// Copias (ids de archivo) que están directamente en esas carpetas,
    /// opcionalmente solo de ciertas fotos. Sirve para eliminar «solo lo de
    /// esta carpeta» sin tocar las copias guardadas en otros sitios.
    pub fn file_ids_in_folders(&self, folders: &[(i64, String)], only_photos: Option<&[i64]>) -> Result<Vec<i64>> {
        let mut st = self
            .conn
            .prepare("SELECT id, volume_id, rel_path, photo_id FROM files WHERE status = 'ok' AND photo_id IS NOT NULL")?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (fid, vid, rel, pid) = row?;
            let folder = rel.rsplit_once('/').map(|x| x.0).unwrap_or("");
            if folders.iter().any(|(v, f)| *v == vid && f == folder)
                && only_photos.map_or(true, |ids| ids.contains(&pid))
            {
                out.push(fid);
            }
        }
        Ok(out)
    }

    /// Ids de las fotos que tienen alguna copia directamente en esas carpetas.
    pub fn photo_ids_in_folders(&self, folders: &[(i64, String)]) -> Result<std::collections::HashSet<i64>> {
        let mut st = self
            .conn
            .prepare("SELECT volume_id, rel_path, photo_id FROM files WHERE status = 'ok' AND photo_id IS NOT NULL")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
        let mut out = std::collections::HashSet::new();
        for row in rows {
            let (vid, rel, pid) = row?;
            let folder = rel.rsplit_once('/').map(|x| x.0).unwrap_or("");
            if folders.iter().any(|(v, f)| *v == vid && f == folder) {
                out.insert(pid);
            }
        }
        Ok(out)
    }

    // ---------- carpeta privada ----------

    pub fn set_private(&self, photo_ids: &[i64], private: bool) -> Result<()> {
        for id in photo_ids {
            self.conn.execute("UPDATE photos SET private = ?2 WHERE id = ?1", params![id, private])?;
        }
        Ok(())
    }

    pub fn meta_get(&self, k: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT v FROM meta WHERE k = ?1", [k], |r| r.get(0)).optional()?)
    }

    pub fn meta_set(&self, k: &str, v: Option<&str>) -> Result<()> {
        match v {
            Some(v) => self.conn.execute("INSERT OR REPLACE INTO meta (k, v) VALUES (?1, ?2)", params![k, v])?,
            None => self.conn.execute("DELETE FROM meta WHERE k = ?1", [k])?,
        };
        Ok(())
    }

    // ---------- álbumes propios (solo referencias; nunca copias) ----------

    pub fn my_album_create(&self, name: &str) -> Result<i64> {
        self.conn.execute("INSERT INTO my_albums (name) VALUES (?1)", [name.trim()])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn my_album_rename(&self, id: i64, name: &str) -> Result<()> {
        self.conn.execute("UPDATE my_albums SET name = ?2 WHERE id = ?1", params![id, name.trim()])?;
        Ok(())
    }

    /// Borra el álbum. Las fotos no se tocan.
    pub fn my_album_delete(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM my_album_photos WHERE album_id = ?1", [id])?;
        self.conn.execute("DELETE FROM my_albums WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn my_album_add(&self, id: i64, photo_ids: &[i64]) -> Result<()> {
        for p in photo_ids {
            self.conn.execute("INSERT OR IGNORE INTO my_album_photos (album_id, photo_id) VALUES (?1, ?2)", params![id, p])?;
        }
        Ok(())
    }

    pub fn my_album_remove(&self, id: i64, photo_ids: &[i64]) -> Result<()> {
        for p in photo_ids {
            self.conn.execute("DELETE FROM my_album_photos WHERE album_id = ?1 AND photo_id = ?2", params![id, p])?;
        }
        Ok(())
    }

    /// (id, nombre, nº de fotos, ids de fotos)
    pub fn my_albums(&self) -> Result<Vec<(i64, String, Vec<i64>)>> {
        let mut st = self.conn.prepare("SELECT id, name FROM my_albums ORDER BY created DESC, id DESC")?;
        let albums: Vec<(i64, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
        let mut st = self.conn.prepare("SELECT photo_id FROM my_album_photos WHERE album_id = ?1 ORDER BY added")?;
        let mut out = Vec::new();
        for (id, name) in albums {
            let ids: Vec<i64> = st.query_map([id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            out.push((id, name, ids));
        }
        Ok(out)
    }

    // ---------- fotos de documentos ----------

    /// Fotos con miniatura que aún no tienen puntuación de «documento».
    pub fn photos_without_doc_score(&self) -> Result<Vec<(i64, String)>> {
        let mut st = self.conn.prepare("SELECT id, thumb FROM photos WHERE kind = 'image' AND doc_score IS NULL AND thumb IS NOT NULL")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_doc_score(&self, id: i64, score: f64) -> Result<()> {
        self.conn.execute("UPDATE photos SET doc_score = ?2 WHERE id = ?1", params![id, score])?;
        Ok(())
    }

    pub fn document_ids(&self, threshold: f64) -> Result<Vec<i64>> {
        let mut st = self.conn.prepare("SELECT id FROM photos WHERE doc_score >= ?1 AND private = 0")?;
        let rows = st.query_map([threshold], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------- qué sale en la foto ----------

    /// Fotos y vídeos con miniatura que aún no se han analizado (hasta `limit`).
    pub fn photos_without_content(&self, limit: usize) -> Result<Vec<(i64, String)>> {
        let mut st = self.conn.prepare(
            "SELECT id, thumb FROM photos WHERE thumb IS NOT NULL
             AND id NOT IN (SELECT photo_id FROM content_done) ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_content(&self, id: i64, tags: &[(u16, f32)]) -> Result<()> {
        let tx = self.write_tx()?;
        tx.execute("DELETE FROM photo_tags WHERE photo_id = ?1", [id])?;
        for (l, s) in tags {
            tx.execute("INSERT OR REPLACE INTO photo_tags (photo_id, label, score) VALUES (?1, ?2, ?3)", params![id, *l as i64, *s as f64])?;
        }
        tx.execute("INSERT OR IGNORE INTO content_done (photo_id) VALUES (?1)", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// (analizadas, total con miniatura)
    pub fn content_progress(&self) -> Result<(i64, i64)> {
        Ok(self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM content_done d JOIN photos p ON p.id = d.photo_id),
                    (SELECT COUNT(*) FROM photos WHERE thumb IS NOT NULL)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// Fotos en las que sale alguna de estas clases.
    pub fn photos_with_labels(&self, labels: &[u16], min_score: f32) -> Result<Vec<i64>> {
        if labels.is_empty() {
            return Ok(Vec::new());
        }
        let list = labels.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(",");
        let mut st = self.conn.prepare(&format!(
            "SELECT photo_id FROM photo_tags WHERE label IN ({list}) GROUP BY photo_id HAVING SUM(score) >= ?1"
        ))?;
        let rows = st.query_map([min_score as f64], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------- fotos parecidas ----------

    /// Fotos con miniatura a las que aún no se han calculado las «huellas» visuales.
    pub fn photos_without_dhash(&self, limit: usize) -> Result<Vec<(i64, String)>> {
        let mut st = self.conn.prepare(
            "SELECT id, thumb FROM photos WHERE kind = 'image' AND thumb IS NOT NULL AND (dhash IS NULL OR phash IS NULL)
             ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_dhash(&self, id: i64, h: i64) -> Result<()> {
        self.conn.execute("UPDATE photos SET dhash = ?2 WHERE id = ?1", params![id, h])?;
        Ok(())
    }

    /// Guarda las dos huellas de una foto (0 = no se pudo calcular).
    pub fn set_hashes(&self, id: i64, dhash: i64, phash: i64) -> Result<()> {
        self.conn.execute("UPDATE photos SET dhash = ?2, phash = ?3 WHERE id = ?1", params![id, dhash, phash])?;
        Ok(())
    }

    /// Solo las ráfagas (compatibilidad): ver [`Catalog::similar`].
    pub fn similar_groups(&self, max_gap: i64, max_dist: u32) -> Result<Vec<Vec<i64>>> {
        let rows = self.similar_rows()?;
        Ok(bursts(&rows, max_gap, max_dist))
    }

    /// Todas las fotos casi iguales, para «Revisar > Parecidas»:
    /// 1. **Otras versiones** de la misma foto, sin importar cuándo se
    ///    guardaron: la copia reducida de WhatsApp, la comprimida de Google
    ///    Fotos, una editada o pasada a otro formato. La de mejor calidad va
    ///    primero.
    /// 2. **Ráfagas**: fotos casi iguales hechas en pocos segundos. La más
    ///    nítida va primero.
    ///
    /// Solo propone: nunca une ni borra nada.
    pub fn similar(&self) -> Result<Vec<SimilarGroup>> {
        let rows = self.similar_rows()?;
        let versions = versions(&rows);
        let used: std::collections::HashSet<i64> = versions.iter().flatten().copied().collect();
        let rest: Vec<SimRow> = rows.iter().filter(|r| !used.contains(&r.id)).cloned().collect();
        let mut out: Vec<SimilarGroup> =
            versions.into_iter().map(|ids| SimilarGroup { kind: "version".into(), ids }).collect();
        out.extend(bursts(&rest, 90, 10).into_iter().map(|ids| SimilarGroup { kind: "burst".into(), ids }));
        Ok(out)
    }

    fn similar_rows(&self) -> Result<Vec<SimRow>> {
        let mut st = self.conn.prepare(
            "SELECT p.id, COALESCE(p.user_taken_at, p.taken_at),
                    CASE WHEN p.user_taken_at IS NOT NULL THEN 'manual' ELSE p.date_source END,
                    p.dhash, COALESCE(p.phash, 0), COALESCE(p.sharpness, 0),
                    COALESCE(p.width, 0), COALESCE(p.height, 0),
                    (SELECT MAX(f.size) FROM files f WHERE f.photo_id = p.id AND f.status = 'ok')
             FROM photos p
             WHERE p.kind = 'image' AND p.dhash IS NOT NULL AND p.dhash != 0 AND p.private = 0 AND p.similar_ok = 0
               AND EXISTS (SELECT 1 FROM files f WHERE f.photo_id = p.id AND f.status = 'ok')
             ORDER BY COALESCE(p.user_taken_at, p.taken_at), p.id",
        )?;
        let rows = st
            .query_map([], |r| {
                let d: Option<String> = r.get(1)?;
                let t = d.and_then(|d| chrono::NaiveDateTime::parse_from_str(&d, "%Y-%m-%dT%H:%M:%S").ok().map(|x| x.and_utc().timestamp()));
                let src: String = r.get(2)?;
                Ok(SimRow {
                    id: r.get(0)?,
                    time: t,
                    exact_date: t.is_some() && matches!(src.as_str(), "exif" | "google" | "manual"),
                    dhash: r.get(3)?,
                    phash: r.get(4)?,
                    sharpness: r.get(5)?,
                    width: r.get(6)?,
                    height: r.get(7)?,
                    size: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// «Están bien»: estas fotos dejan de salir como parecidas.
    pub fn mark_similar_ok(&self, ids: &[i64]) -> Result<()> {
        for id in ids {
            self.conn.execute("UPDATE photos SET similar_ok = 1 WHERE id = ?1", [id])?;
        }
        Ok(())
    }

    // ---------- caras ----------

    /// Fotos (no vídeos ni privadas) aún sin buscar caras: (id, ruta del original
    /// si su unidad está conectada, miniatura).
    pub fn photos_without_faces(&self, limit: usize) -> Result<Vec<(i64, Option<String>, String)>> {
        let mut st = self.conn.prepare(
            "SELECT p.id, p.thumb,
                    (SELECT v.mount_root || char(1) || f.rel_path FROM files f JOIN volumes v ON v.id = f.volume_id
                      WHERE f.photo_id = p.id AND f.status = 'ok' AND v.connected = 1 LIMIT 1)
             FROM photos p WHERE p.kind = 'image' AND p.thumb IS NOT NULL AND p.private = 0
             AND p.id NOT IN (SELECT photo_id FROM faces_done) ORDER BY p.id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| {
            let loc: Option<String> = r.get(2)?;
            let path = loc.and_then(|l| {
                let (root, rel) = l.split_once('\u{1}')?;
                Some(crate::paths::from_rel(Path::new(root), rel).to_string_lossy().into_owned())
            });
            Ok((r.get(0)?, path, r.get(1)?))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Guarda las caras de una foto y la marca como mirada. Devuelve el id de cada cara.
    pub fn add_faces(&self, photo_id: i64, faces: &[([f32; 4], f32, Vec<f32>)]) -> Result<Vec<i64>> {
        let tx = self.write_tx()?;
        tx.execute("DELETE FROM faces WHERE photo_id = ?1 AND kind = 0 AND score >= 0", [photo_id])?;
        let mut ids = Vec::new();
        for (b, score, emb) in faces {
            tx.execute(
                "INSERT INTO faces (photo_id, x, y, w, h, score, emb) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![photo_id, b[0] as f64, b[1] as f64, b[2] as f64, b[3] as f64, *score as f64, crate::faces::to_blob(emb)],
            )?;
            ids.push(tx.last_insert_rowid());
        }
        tx.execute("INSERT OR IGNORE INTO faces_done (photo_id) VALUES (?1)", [photo_id])?;
        tx.commit()?;
        Ok(ids)
    }

    /// Guarda los gatos y perros de una foto y la marca como mirada.
    /// `pets`: (1 gato / 2 perro, caja, seguridad, números). Devuelve sus ids.
    pub fn add_pets(&self, photo_id: i64, pets: &[(u8, [f32; 4], f32, Vec<f32>)]) -> Result<Vec<i64>> {
        let tx = self.write_tx()?;
        tx.execute("DELETE FROM faces WHERE photo_id = ?1 AND kind > 0 AND score >= 0", [photo_id])?;
        let mut ids = Vec::new();
        for (kind, b, score, emb) in pets {
            tx.execute(
                "INSERT INTO faces (photo_id, x, y, w, h, score, emb, kind) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![photo_id, b[0] as f64, b[1] as f64, b[2] as f64, b[3] as f64, *score as f64, crate::faces::to_blob(emb), *kind],
            )?;
            ids.push(tx.last_insert_rowid());
        }
        tx.execute("INSERT OR IGNORE INTO pets_done (photo_id) VALUES (?1)", [photo_id])?;
        tx.commit()?;
        Ok(ids)
    }

    /// Fotos aún sin mirar del todo: (id, ruta del original si está conectado,
    /// miniatura, faltan caras, faltan mascotas).
    pub fn photos_to_look(&self, limit: usize) -> Result<Vec<(i64, Option<String>, String, bool, bool)>> {
        let mut st = self.conn.prepare(
            "SELECT p.id, p.thumb,
                    (SELECT v.mount_root || char(1) || f.rel_path FROM files f JOIN volumes v ON v.id = f.volume_id
                      WHERE f.photo_id = p.id AND f.status = 'ok' AND v.connected = 1 LIMIT 1),
                    p.id NOT IN (SELECT photo_id FROM faces_done),
                    p.id NOT IN (SELECT photo_id FROM pets_done)
             FROM photos p WHERE p.kind = 'image' AND p.thumb IS NOT NULL AND p.private = 0
             AND (p.id NOT IN (SELECT photo_id FROM faces_done) OR p.id NOT IN (SELECT photo_id FROM pets_done))
             ORDER BY p.id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| {
            let loc: Option<String> = r.get(2)?;
            let path = loc.and_then(|l| {
                let (root, rel) = l.split_once('\u{1}')?;
                Some(crate::paths::from_rel(Path::new(root), rel).to_string_lossy().into_owned())
            });
            Ok((r.get(0)?, path, r.get(1)?, r.get(3)?, r.get(4)?))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// (fotos miradas, total de fotos que se pueden mirar). Mirada = ya se
    /// buscaron caras y también gatos y perros.
    pub fn faces_progress(&self) -> Result<(i64, i64)> {
        Ok(self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM faces_done d JOIN pets_done m ON m.photo_id = d.photo_id JOIN photos p ON p.id = d.photo_id
                      WHERE p.kind = 'image' AND p.thumb IS NOT NULL AND p.private = 0),
                    (SELECT COUNT(*) FROM photos WHERE kind = 'image' AND thumb IS NOT NULL AND private = 0)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// Caras ya asignadas a una persona: (persona, números de la cara).
    pub fn assigned_faces(&self) -> Result<Vec<(i64, Vec<f32>)>> {
        self.assigned_faces_of(false)
    }

    /// Como [`Catalog::assigned_faces`], de personas (`pets` falso) o de gatos y perros.
    pub fn assigned_faces_of(&self, pets: bool) -> Result<Vec<(i64, Vec<f32>)>> {
        let mut st = self.conn.prepare(
            "SELECT person_id, emb FROM faces WHERE person_id IS NOT NULL AND excluded = 0 AND length(emb) > 0 AND (kind > 0) = ?1",
        )?;
        let rows = st.query_map([pets], |r| Ok((r.get(0)?, crate::faces::from_blob(&r.get::<_, Vec<u8>>(1)?))))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn new_person(&self) -> Result<i64> {
        self.new_person_kind(0)
    }

    /// Persona nueva vacía: `kind` 0 persona, 1 gato, 2 perro.
    pub fn new_person_kind(&self, kind: u8) -> Result<i64> {
        self.conn.execute("INSERT INTO persons (name, kind) VALUES (NULL, ?1)", [kind])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn set_face_person(&self, face_id: i64, person_id: i64) -> Result<()> {
        self.conn.execute("UPDATE faces SET person_id = ?2 WHERE id = ?1", params![face_id, person_id])?;
        Ok(())
    }

    /// Personas con su nombre, si están ocultas, la cara de portada y sus fotos.
    pub fn persons(&self) -> Result<Vec<PersonRow>> {
        let mut st = self.conn.prepare(
            "SELECT pe.id, pe.name, pe.hidden, f.id, f.photo_id, f.score * f.w * f.h, p.thumb, pe.kind, f.kind
             FROM persons pe JOIN faces f ON f.person_id = pe.id AND f.excluded = 0
             JOIN photos p ON p.id = f.photo_id AND p.private = 0
             ORDER BY pe.id",
        )?;
        let mut out: Vec<PersonRow> = Vec::new();
        let mut best: Vec<f64> = Vec::new();
        // Gatos y perros: cuántas veces se vio como gato y como perro.
        let mut votes: Vec<[u32; 3]> = Vec::new();
        let rows = st.query_map([], |r| {
            Ok((
                (r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?, r.get::<_, f64>(5)?, r.get::<_, Option<String>>(6)?),
                (r.get::<_, u8>(7)?, r.get::<_, u8>(8)?),
            ))
        })?;
        for row in rows {
            let ((id, name, hidden, face, photo, quality, thumb), (pkind, fkind)) = row?;
            if out.last().map(|p| p.id) != Some(id) {
                out.push(PersonRow { id, name, hidden, cover_face: face, kind: pkind, cover_thumb: None, photo_ids: Vec::new() });
                best.push(-1.0);
                votes.push([0; 3]);
            }
            let i = out.len() - 1;
            if fkind > 0 && (fkind as usize) < 3 {
                votes[i][fkind as usize] += 1;
                out[i].kind = if votes[i][2] > votes[i][1] { 2 } else { 1 };
            }
            if quality > best[i] {
                best[i] = quality;
                out[i].cover_face = face;
                out[i].cover_thumb = thumb;
            }
            if !out[i].photo_ids.contains(&photo) {
                out[i].photo_ids.push(photo);
            }
        }
        Ok(out)
    }

    pub fn rename_person(&self, id: i64, name: Option<&str>) -> Result<()> {
        self.conn.execute("UPDATE persons SET name = ?2 WHERE id = ?1", params![id, name])?;
        Ok(())
    }

    pub fn hide_person(&self, id: i64, hidden: bool) -> Result<()> {
        self.conn.execute("UPDATE persons SET hidden = ?2 WHERE id = ?1", params![id, hidden])?;
        Ok(())
    }

    /// «Es la misma persona»: junta `from` dentro de `into`.
    pub fn merge_persons(&self, into: i64, from: i64) -> Result<()> {
        if into == from {
            return Ok(());
        }
        let tx = self.write_tx()?;
        tx.execute("UPDATE faces SET person_id = ?1 WHERE person_id = ?2", params![into, from])?;
        tx.execute(
            "UPDATE persons SET name = COALESCE(name, (SELECT name FROM persons WHERE id = ?2)) WHERE id = ?1",
            params![into, from],
        )?;
        tx.execute("DELETE FROM persons WHERE id = ?1", [from])?;
        tx.commit()?;
        Ok(())
    }

    /// «No es esta persona»: la foto deja de salir en esa persona y no vuelve a entrar.
    pub fn remove_photo_from_person(&self, person_id: i64, photo_id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE faces SET excluded = 1 WHERE person_id = ?1 AND photo_id = ?2",
            params![person_id, photo_id],
        )?;
        Ok(())
    }

    /// «Es otra persona»: pasa estas fotos a la persona `to`. Si vienen de otra
    /// persona (`from`), se mueven sus caras; si la foto no tenía cara
    /// reconocida, se apunta a mano.
    pub fn add_photos_to_person(&self, to: i64, from: Option<i64>, photo_ids: &[i64]) -> Result<()> {
        let tx = self.write_tx()?;
        for &pid in photo_ids {
            let moved = match from {
                Some(f) => tx.execute(
                    "UPDATE faces SET person_id = ?1, excluded = 0 WHERE person_id = ?2 AND photo_id = ?3",
                    params![to, f, pid],
                )?,
                None => 0,
            };
            let already: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM faces WHERE person_id = ?1 AND photo_id = ?2 AND excluded = 0)",
                params![to, pid],
                |r| r.get(0),
            )?;
            if moved == 0 && !already {
                tx.execute(
                    "INSERT INTO faces (photo_id, x, y, w, h, score, emb, person_id, kind)
                     VALUES (?1, 0, 0, 0, 0, -1, x'', ?2, (SELECT kind FROM persons WHERE id = ?2))",
                    params![pid, to],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Borra todo lo de caras (al desactivar la función).
    pub fn clear_faces(&self) -> Result<()> {
        self.conn.execute_batch("DELETE FROM faces; DELETE FROM faces_done; DELETE FROM pets_done; DELETE FROM persons;")?;
        Ok(())
    }

    // ---------- enviadas al ordenador ----------

    pub fn mark_sent(&self, hash: &str) -> Result<()> {
        self.conn.execute("INSERT OR IGNORE INTO sent_pc (hash) VALUES (?1)", [hash])?;
        Ok(())
    }

    pub fn sent_hashes(&self) -> Result<std::collections::HashSet<String>> {
        let mut st = self.conn.prepare("SELECT hash FROM sent_pc")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------- favoritas ----------

    pub fn set_favorite(&self, photo_ids: &[i64], fav: bool) -> Result<()> {
        for id in photo_ids {
            self.conn.execute("UPDATE photos SET favorite = ?2 WHERE id = ?1", params![id, fav])?;
        }
        Ok(())
    }

    // ---------- papelera propia (móvil) ----------

    pub fn mark_trashed(&self, file_id: i64, trash_rel: &str) -> Result<()> {
        self.conn.execute("UPDATE files SET status = 'trashed' WHERE id = ?1", [file_id])?;
        self.conn.execute(
            "INSERT OR REPLACE INTO trash (file_id, trash_rel) VALUES (?1, ?2)",
            params![file_id, trash_rel],
        )?;
        Ok(())
    }

    /// (file_id, unidad, ruta original relativa, ruta en la papelera, raíz de la unidad si conectada, días desde que se borró)
    pub fn trash_entries(&self) -> Result<Vec<(i64, i64, String, String, Option<String>, String, i64)>> {
        let mut st = self.conn.prepare(
            "SELECT t.file_id, f.volume_id, f.rel_path, t.trash_rel,
                    CASE WHEN v.connected = 1 THEN v.mount_root END, t.trashed_at,
                    CAST(julianday('now') - julianday(t.trashed_at) AS INTEGER)
             FROM trash t JOIN files f ON f.id = t.file_id JOIN volumes v ON v.id = f.volume_id
             ORDER BY t.trashed_at DESC",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn trash_rows(&self) -> Result<Vec<TrashRow>> {
        let photos = {
            let mut st = self.conn.prepare("SELECT f.id, f.photo_id FROM trash t JOIN files f ON f.id = t.file_id")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?)))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut out = Vec::new();
        for (fid, _vid, rel, _trel, root, at, days) in self.trash_entries()? {
            let pid = photos.iter().find(|x| x.0 == fid).and_then(|x| x.1);
            let photo = match pid {
                Some(pid) => self.photo_row_any(pid)?,
                None => None,
            };
            out.push(TrashRow {
                file_id: fid,
                photo,
                name: rel.rsplit('/').next().unwrap_or(&rel).to_string(),
                original_path: root
                    .map(|r| crate::paths::from_rel(Path::new(&r), &rel).to_string_lossy().into_owned())
                    .unwrap_or_else(|| rel.clone()),
                trashed_at: at,
                days_left: (30 - days).max(0),
            });
        }
        Ok(out)
    }

    /// Datos de una foto aunque no tenga copias visibles (p. ej. en la papelera).
    pub fn photo_row_any(&self, photo_id: i64) -> Result<Option<PhotoRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, hash, kind, COALESCE(user_taken_at, taken_at), date_source, width, height, thumb,
                        user_rotation, favorite
                 FROM photos WHERE id = ?1",
                [photo_id],
                |r| {
                    let src: String = r.get(4)?;
                    Ok(PhotoRow {
                        id: r.get(0)?,
                        hash: r.get(1)?,
                        kind: r.get(2)?,
                        date: r.get(3)?,
                        date_approx: src == "file" || src == "filename",
                        date_source: src,
                        lat: None,
                        lon: None,
                        width: r.get(5)?,
                        height: r.get(6)?,
                        thumb: r.get(7)?,
                        name: String::new(),
                        offline: false,
                        rotation: r.get(8)?,
                        place: None,
                        favorite: r.get(9)?,
                        size: 0,
                    })
                },
            )
            .optional()?)
    }

    pub fn untrash(&self, file_id: i64, rel_path: &str) -> Result<()> {
        self.conn.execute("DELETE FROM trash WHERE file_id = ?1", [file_id])?;
        self.conn.execute(
            "UPDATE files SET status = 'ok', rel_path = ?2 WHERE id = ?1",
            params![file_id, rel_path],
        )?;
        Ok(())
    }

    pub fn forget_trashed(&self, file_id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM trash WHERE file_id = ?1", [file_id])?;
        self.conn.execute("UPDATE files SET status = 'missing' WHERE id = ?1", [file_id])?;
        Ok(())
    }

    // ---------- liberar espacio ----------

    pub fn space_report(&self, blur_threshold: f64, big_video_bytes: i64) -> Result<SpaceReport> {
        let mut r = SpaceReport::default();
        let (b, n): (Option<i64>, i64) = self.conn.query_row(
            "SELECT SUM(size), COUNT(*) FROM files f WHERE f.status = 'ok' AND f.photo_id IS NOT NULL
               AND f.id != (SELECT MIN(f2.id) FROM files f2 WHERE f2.photo_id = f.photo_id AND f2.status = 'ok')",
            [],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )?;
        r.duplicates_bytes = b.unwrap_or(0);
        r.duplicates_files = n;
        let (b, n): (Option<i64>, i64) = self.conn.query_row(
            "SELECT SUM(f.size), COUNT(DISTINCT p.id) FROM photos p JOIN files f ON f.photo_id = p.id AND f.status = 'ok'
             WHERE p.kind = 'image' AND p.review_ok = 0 AND p.sharpness IS NOT NULL AND p.sharpness < ?1",
            [blur_threshold],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )?;
        r.blurry_bytes = b.unwrap_or(0);
        r.blurry_count = n;
        let (b, n): (Option<i64>, i64) = self.conn.query_row(
            "SELECT SUM(f.size), COUNT(DISTINCT f.photo_id) FROM files f WHERE f.status = 'ok' AND (
                lower(f.rel_path) LIKE '%screenshot%' OR lower(f.rel_path) LIKE '%captura%')",
            [],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )?;
        r.screenshots_bytes = b.unwrap_or(0);
        r.screenshots_count = n;
        let mut st = self.conn.prepare(
            "SELECT p.id, MAX(f.size) FROM photos p JOIN files f ON f.photo_id = p.id AND f.status = 'ok'
             WHERE p.kind = 'video' GROUP BY p.id HAVING MAX(f.size) >= ?1 ORDER BY 2 DESC LIMIT 200",
        )?;
        let rows = st.query_map([big_video_bytes], |x| Ok((x.get(0)?, x.get(1)?)))?;
        r.big_videos = rows.collect::<std::result::Result<_, _>>()?;
        let (b, n): (Option<i64>, i64) = self.conn.query_row(
            "SELECT SUM(f.size), COUNT(*) FROM trash t JOIN files f ON f.id = t.file_id",
            [],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )?;
        r.trash_bytes = b.unwrap_or(0);
        r.trash_count = n;
        Ok(r)
    }

    /// Ids de fotos que parecen capturas de pantalla.
    pub fn screenshot_ids(&self) -> Result<Vec<i64>> {
        let mut st = self.conn.prepare(
            "SELECT DISTINCT photo_id FROM files WHERE status = 'ok' AND photo_id IS NOT NULL AND (
                lower(rel_path) LIKE '%screenshot%' OR lower(rel_path) LIKE '%captura%')",
        )?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn unreadable(&self) -> Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare(
            "SELECT v.mount_root, f.rel_path, COALESCE(f.error, '') FROM files f
             JOIN volumes v ON v.id = f.volume_id WHERE f.status = 'unreadable'",
        )?;
        let rows = st.query_map([], |r| {
            let root: String = r.get(0)?;
            let rel: String = r.get(1)?;
            Ok((
                crate::paths::from_rel(Path::new(&root), &rel).to_string_lossy().into_owned(),
                r.get(2)?,
            ))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn count(&self, sql_table: &str) -> Result<i64> {
        let sql = match sql_table {
            "photos" => "SELECT COUNT(*) FROM photos",
            "files" => "SELECT COUNT(*) FROM files",
            "files_ok" => "SELECT COUNT(*) FROM files WHERE status = 'ok'",
            "volumes" => "SELECT COUNT(*) FROM volumes",
            _ => return Err(crate::Error::Other(format!("tabla desconocida {sql_table}"))),
        };
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }
}

/// Una sola vez: corrige la fecha de los vídeos ya catalogados que salían
/// corridos unas horas (zona horaria) o sin fecha, usando su nombre. No hace
/// falta volver a leer los vídeos. La fecha corregida por el usuario no se toca.
fn redate_videos(conn: &Connection) -> Result<()> {
    let done: Option<String> = conn
        .query_row("SELECT v FROM meta WHERE k = 'redate_videos'", [], |r| r.get(0))
        .optional()?;
    if done.is_some() {
        return Ok(());
    }
    let rows: Vec<(i64, String, Option<String>, String)> = {
        let mut st = conn.prepare(
            "SELECT p.id, p.date_source, p.taken_at,
                    (SELECT f.rel_path FROM files f WHERE f.photo_id = p.id ORDER BY f.id LIMIT 1)
             FROM photos p WHERE p.kind = 'video'",
        )?;
        let it = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<String>>(3)?.unwrap_or_default())))?;
        it.collect::<std::result::Result<_, _>>()?
    };
    for (id, src, taken, rel) in rows {
        let name = rel.rsplit('/').next().unwrap_or("");
        let new = match (src.as_str(), &taken) {
            ("video", Some(t)) => Some((crate::metadata::fix_video_time(t, name), "video")),
            ("file" | "filename", _) => crate::metadata::date_from_filename(name).map(|d| (d, "filename")),
            _ => None,
        };
        if let Some((d, s)) = new {
            if taken.as_deref() != Some(d.as_str()) {
                conn.execute("UPDATE photos SET taken_at = ?2, date_source = ?3 WHERE id = ?1", params![id, d, s])?;
            }
        }
    }
    conn.execute("INSERT OR REPLACE INTO meta (k, v) VALUES ('redate_videos', '1')", [])?;
    Ok(())
}

/// Añade columnas nuevas a catálogos creados con versiones anteriores.
fn migrate(conn: &Connection) -> Result<()> {
    let cols: Vec<String> = {
        let mut st = conn.prepare("PRAGMA table_info(photos)")?;
        let rows = st.query_map([], |r| r.get::<_, String>(1))?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    if !cols.iter().any(|c| c == "sharpness") {
        conn.execute_batch("ALTER TABLE photos ADD COLUMN sharpness REAL")?;
    }
    for (col, ty) in [
        ("place", "TEXT"),
        ("place_region", "TEXT"),
        ("place_cc", "TEXT"),
        ("place_checked", "INTEGER NOT NULL DEFAULT 0"),
        ("favorite", "INTEGER NOT NULL DEFAULT 0"),
        ("private", "INTEGER NOT NULL DEFAULT 0"),
        ("doc_score", "REAL"),
        ("dhash", "INTEGER"),
        ("similar_ok", "INTEGER NOT NULL DEFAULT 0"),
        ("phash", "INTEGER"),
    ] {
        if !cols.iter().any(|c| c == col) {
            conn.execute_batch(&format!("ALTER TABLE photos ADD COLUMN {col} {ty}"))?;
        }
    }
    if !cols.iter().any(|c| c == "user_rotation") {
        conn.execute_batch("ALTER TABLE photos ADD COLUMN user_rotation INTEGER NOT NULL DEFAULT 0")?;
    }
    if !cols.iter().any(|c| c == "review_ok") {
        conn.execute_batch("ALTER TABLE photos ADD COLUMN review_ok INTEGER NOT NULL DEFAULT 0")?;
    }
    let has_ver: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('files') WHERE name = 'meta_ver'")?
        .exists([])?;
    if !has_ver {
        conn.execute_batch("ALTER TABLE files ADD COLUMN meta_ver INTEGER NOT NULL DEFAULT 0")?;
    }
    // Gatos y perros: en «caras» y «personas», `kind` 0 persona, 1 gato, 2 perro.
    for table in ["faces", "persons"] {
        let has_kind: bool = conn.prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = 'kind'"))?.exists([])?;
        if !has_kind {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN kind INTEGER NOT NULL DEFAULT 0"))?;
        }
    }
    redate_videos(conn)?;
    Ok(())
}

// ---------- fotos parecidas ----------

/// Un grupo de fotos casi iguales. `kind`: «version» (la misma foto guardada
/// de otra forma, la de mejor calidad primero) o «burst» (ráfaga, la más
/// nítida primero).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SimilarGroup {
    pub kind: String,
    pub ids: Vec<i64>,
}

#[derive(Debug, Clone)]
struct SimRow {
    id: i64,
    time: Option<i64>,
    /// La fecha viene de la cámara (EXIF) o de Google, no del archivo.
    exact_date: bool,
    dhash: i64,
    phash: i64,
    sharpness: f64,
    width: i64,
    height: i64,
    size: i64,
}

/// Diferencia máxima de las huellas para decir «es la misma foto».
const VERSION_DHASH: u32 = 8;
const VERSION_PHASH: u32 = 8;

fn bits(a: i64, b: i64) -> u32 {
    ((a ^ b) as u64).count_ones()
}

/// ¿Son `a` y `b` la misma foto guardada de dos formas?
fn same_photo(a: &SimRow, b: &SimRow) -> bool {
    if a.phash == 0 || b.phash == 0 || bits(a.dhash, b.dhash) > VERSION_DHASH || bits(a.phash, b.phash) > VERSION_PHASH {
        return false;
    }
    // Misma proporción: un recorte ya es otra foto. (No se mira si es vertical
    // u horizontal: las medidas guardadas pueden ser de antes de girarla.)
    if a.width > 0 && a.height > 0 && b.width > 0 && b.height > 0 {
        let r = |w: i64, h: i64| w.max(h) as f64 / w.min(h) as f64;
        let (ra, rb) = (r(a.width, a.height), r(b.width, b.height));
        if (ra - rb).abs() / ra > 0.03 {
            return false;
        }
    }
    // Si las dos tienen la fecha de la cámara, una copia conserva la misma hora
    // (o la misma con otra zona horaria, como hace Google). Dos fotos hechas a
    // horas distintas son fotos distintas aunque se parezcan.
    if let (true, true, Some(ta), Some(tb)) = (a.exact_date, b.exact_date, a.time, b.time) {
        let d = (ta - tb).abs();
        let off = d % 3600;
        if d > 14 * 3600 + 2 || (off > 2 && off < 3600 - 2) {
            return false;
        }
    }
    true
}

/// Para fotos del mismo grupo que no se compararon directamente: mismas reglas
/// de fecha y proporción, y huellas no demasiado lejos.
fn same_photo_loose(a: &SimRow, b: &SimRow) -> bool {
    let near = SimRow { dhash: a.dhash, phash: a.phash, ..b.clone() };
    bits(a.dhash, b.dhash) <= 2 * VERSION_DHASH && bits(a.phash, b.phash) <= 2 * VERSION_PHASH && same_photo(a, &near)
}

/// Grupos de «otras versiones» de la misma foto, la de mejor calidad primero
/// (más píxeles; si empatan, el archivo más grande).
fn versions(rows: &[SimRow]) -> Vec<Vec<i64>> {
    // Solo se comparan fotos que comparten al menos un trozo de la huella: si
    // difieren en 8 bits o menos, alguno de los 9 trozos tiene que coincidir.
    // Así no hace falta comparar cada foto con todas las demás.
    const PIECES: u32 = VERSION_DHASH + 1;
    let piece = |h: i64, k: u32| -> u64 {
        let (a, b) = (k * 64 / PIECES, (k + 1) * 64 / PIECES);
        ((h as u64) >> a) & ((1u64 << (b - a)) - 1)
    };
    let mut buckets: std::collections::HashMap<(u32, u64), Vec<usize>> = std::collections::HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        if r.phash == 0 {
            continue;
        }
        for k in 0..PIECES {
            buckets.entry((k, piece(r.dhash, k))).or_default().push(i);
        }
    }
    // Parejas candidatas, de la más parecida a la menos.
    let mut pairs: Vec<(u32, usize, usize)> = Vec::new();
    for list in buckets.values() {
        for (n, &i) in list.iter().enumerate() {
            for &j in &list[n + 1..] {
                let (i, j) = (i.min(j), i.max(j));
                if same_photo(&rows[i], &rows[j]) {
                    pairs.push((bits(rows[i].dhash, rows[j].dhash) + bits(rows[i].phash, rows[j].phash), i, j));
                }
            }
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    let mut parent: Vec<usize> = (0..rows.len()).collect();
    // Miembros de cada grupo: al unir dos grupos, todas sus fotos tienen que
    // ser compatibles entre sí. Así una copia sin fecha (WhatsApp) no junta dos
    // fotos distintas hechas a horas distintas.
    let mut members: Vec<Vec<usize>> = (0..rows.len()).map(|i| vec![i]).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for (_, i, j) in pairs {
        let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
        if ri == rj {
            continue;
        }
        let ok = members[ri].iter().all(|&a| members[rj].iter().all(|&b| same_photo_loose(&rows[a], &rows[b])));
        if ok {
            parent[ri] = rj;
            let m = std::mem::take(&mut members[ri]);
            members[rj].extend(m);
        }
    }
    let mut groups: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    for i in 0..rows.len() {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let mut out: Vec<(i64, Vec<i64>)> = groups
        .into_values()
        .filter(|g| g.len() >= 2)
        .map(|mut g| {
            g.sort_by_key(|&i| {
                let r = &rows[i];
                (std::cmp::Reverse(r.width * r.height), std::cmp::Reverse(r.size), !r.exact_date, r.id)
            });
            let when = g.iter().filter_map(|&i| rows[i].time).min().unwrap_or(i64::MIN);
            (when, g.into_iter().map(|i| rows[i].id).collect())
        })
        .collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.0));
    out.into_iter().map(|g| g.1).collect()
}

/// Ráfagas: fotos casi iguales hechas con menos de `max_gap` segundos de
/// diferencia. La más nítida primero; los grupos más recientes primero.
fn bursts(rows: &[SimRow], max_gap: i64, max_dist: u32) -> Vec<Vec<i64>> {
    let mut groups: Vec<Vec<&SimRow>> = Vec::new();
    let mut cur: Vec<&SimRow> = Vec::new();
    for r in rows.iter().filter(|r| r.time.is_some()) {
        let t = r.time.unwrap();
        let joins = cur.last().is_some_and(|l| {
            t - l.time.unwrap() <= max_gap && cur.iter().any(|c| bits(c.dhash, r.dhash) <= max_dist)
        });
        if !joins {
            if cur.len() >= 2 {
                groups.push(std::mem::take(&mut cur));
            }
            cur.clear();
        }
        cur.push(r);
    }
    if cur.len() >= 2 {
        groups.push(cur);
    }
    groups
        .into_iter()
        .rev()
        .map(|mut g| {
            g.sort_by(|a, b| b.sharpness.partial_cmp(&a.sharpness).unwrap_or(std::cmp::Ordering::Equal));
            g.into_iter().map(|x| x.id).collect()
        })
        .collect()
}
