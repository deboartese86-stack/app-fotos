use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("error de base de datos: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("error de E/S: {0}")]
    Io(#[from] std::io::Error),
    #[error("no se pudo identificar la unidad de {0}")]
    Volume(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;
