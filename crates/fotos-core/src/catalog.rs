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

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::metadata::{MediaKind, PhotoMeta};
use crate::volume::VolumeInfo;
use crate::Result;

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
    user_rotation INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS photos_date ON photos (COALESCE(user_taken_at, taken_at));

CREATE TABLE IF NOT EXISTS files (
    id         INTEGER PRIMARY KEY,
    volume_id  INTEGER NOT NULL REFERENCES volumes(id),
    rel_path   TEXT NOT NULL,
    size       INTEGER NOT NULL,
    mtime_ns   INTEGER NOT NULL,
    photo_id   INTEGER REFERENCES photos(id),
    status     TEXT NOT NULL,          -- ok | unreadable | missing
    error      TEXT,
    scan_gen   INTEGER NOT NULL,
    UNIQUE (volume_id, rel_path)
);
CREATE INDEX IF NOT EXISTS files_photo ON files (photo_id);

CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
INSERT OR IGNORE INTO meta (k, v) VALUES ('scan_gen', '0'), ('schema', '1');
"#;

impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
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
        let tx = self.conn.unchecked_transaction()?;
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
                    (SELECT COUNT(DISTINCT f.photo_id) FROM files f
                      WHERE f.volume_id = v.id AND f.status = 'ok')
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
                "SELECT id, size, mtime_ns, status, photo_id FROM files
                 WHERE volume_id = ?1 AND rel_path = ?2",
                params![volume_id, rel_path],
                |r| {
                    Ok(FileRow {
                        id: r.get(0)?,
                        size: r.get(1)?,
                        mtime_ns: r.get(2)?,
                        status: r.get(3)?,
                        photo_id: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn touch_file(&self, id: i64, gen: i64) -> Result<()> {
        self.conn
            .execute("UPDATE files SET scan_gen = ?2 WHERE id = ?1", params![id, gen])?;
        Ok(())
    }

    /// Devuelve el id de la foto con ese contenido, creándola si no existe, y
    /// si ya existía (`true` = es un duplicado de otra ubicación).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_photo(
        &self,
        hash: &str,
        kind: MediaKind,
        meta: &PhotoMeta,
        dims: Option<(u32, u32)>,
        thumb: Option<&str>,
        sharpness: Option<f64>,
    ) -> Result<(i64, bool)> {
        if let Some(id) = self
            .conn
            .query_row("SELECT id FROM photos WHERE hash = ?1", [hash], |r| r.get::<_, i64>(0))
            .optional()?
        {
            if let Some(t) = thumb {
                self.conn.execute(
                    "UPDATE photos SET thumb = COALESCE(thumb, ?2), sharpness = COALESCE(sharpness, ?3)
                     WHERE id = ?1",
                    params![id, t, sharpness],
                )?;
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
            "INSERT INTO files (volume_id, rel_path, size, mtime_ns, photo_id, status, error, scan_gen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(volume_id, rel_path) DO UPDATE SET
                size = excluded.size, mtime_ns = excluded.mtime_ns, photo_id = excluded.photo_id,
                status = excluded.status, error = excluded.error, scan_gen = excluded.scan_gen",
            params![volume_id, rel_path, size, mtime_ns, photo_id, status, error, gen],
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
             WHERE volume_id = ?1 AND scan_gen < ?2 AND status != 'missing'
               AND rel_path LIKE ?3 ESCAPE '\\'",
            params![volume_id, gen, like],
        )?)
    }

    pub fn begin(&self) -> Result<()> {
        self.conn.execute_batch("BEGIN")?;
        Ok(())
    }

    pub fn commit(&self) -> Result<()> {
        self.conn.execute_batch("COMMIT")?;
        Ok(())
    }

    // ---------- consultas ----------

    /// Todas las fotos visibles (con al menos una ubicación existente),
    /// de la más reciente a la más antigua.
    pub fn timeline(&self, volume_id: Option<i64>) -> Result<Vec<PhotoRow>> {
        let mut st = self.conn.prepare(
            "SELECT p.id, p.hash, p.kind, COALESCE(p.user_taken_at, p.taken_at),
                    CASE WHEN p.user_taken_at IS NOT NULL THEN 'manual' ELSE p.date_source END,
                    p.lat, p.lon, p.width, p.height, p.thumb,
                    (SELECT f.rel_path FROM files f WHERE f.photo_id = p.id AND f.status = 'ok' ORDER BY f.rel_path LIMIT 1),
                    NOT EXISTS (SELECT 1 FROM files f JOIN volumes v ON v.id = f.volume_id
                                WHERE f.photo_id = p.id AND f.status = 'ok' AND v.connected = 1),
                    p.user_rotation
             FROM photos p
             WHERE EXISTS (SELECT 1 FROM files f WHERE f.photo_id = p.id AND f.status = 'ok'
                           AND (?1 IS NULL OR f.volume_id = ?1))
             ORDER BY COALESCE(p.user_taken_at, p.taken_at) DESC, p.id DESC",
        )?;
        let rows = st.query_map([volume_id], |r| {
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
                "SELECT id FROM photos WHERE kind = 'image' AND review_ok = 0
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

    /// El archivo se ha enviado a la Papelera desde la app.
    pub fn mark_file_deleted(&self, file_id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE files SET status = 'missing' WHERE id = ?1", [file_id])?;
        Ok(())
    }

    /// Deja de mostrar una unidad en la app. **No borra ningún archivo**:
    /// solo olvida su catálogo. Se puede volver a añadir cuando se quiera.
    pub fn remove_volume(&self, volume_id: i64) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM files WHERE volume_id = ?1", [volume_id])?;
        tx.execute("DELETE FROM sources WHERE volume_id = ?1", [volume_id])?;
        tx.execute("DELETE FROM volumes WHERE id = ?1", [volume_id])?;
        tx.commit()?;
        Ok(())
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
    if !cols.iter().any(|c| c == "user_rotation") {
        conn.execute_batch("ALTER TABLE photos ADD COLUMN user_rotation INTEGER NOT NULL DEFAULT 0")?;
    }
    if !cols.iter().any(|c| c == "review_ok") {
        conn.execute_batch("ALTER TABLE photos ADD COLUMN review_ok INTEGER NOT NULL DEFAULT 0")?;
    }
    Ok(())
}
