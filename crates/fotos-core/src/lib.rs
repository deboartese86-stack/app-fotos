//! Núcleo de App Fotos.
//!
//! Regla principal: los originales nunca se tocan. Este crate solo abre los
//! archivos de origen para **leerlos**; todo lo que escribe (catálogo SQLite y
//! miniaturas) va a la carpeta de datos del usuario (`%LOCALAPPDATA%\AppFotos`).

pub mod catalog;
pub mod error;
pub mod metadata;
pub mod paths;
pub mod scanner;
pub mod thumbs;
pub mod volume;

pub use catalog::Catalog;
pub use error::{Error, Result};
pub use scanner::{scan, ScanOptions, ScanProgress, ScanReport};
pub use volume::{SystemVolumes, VolumeInfo, VolumeResolver};
