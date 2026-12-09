//! Núcleo de App Fotos.
//!
//! Regla principal: los originales nunca se tocan. Este crate solo abre los
//! archivos de origen para **leerlos**; todo lo que escribe (catálogo SQLite y
//! miniaturas) va a la carpeta de datos del usuario (`%LOCALAPPDATA%\AppFotos`).
//!
//! Única excepción: el módulo [`delete`], que envía a la Papelera las fotos que
//! el usuario elige eliminar, siempre tras confirmarlo en la app.

pub mod backup;
pub mod catalog;
pub mod content;
pub mod faces;
pub mod decode;
pub mod delete;
pub mod edit;
pub mod error;
pub mod mega;
pub mod metadata;
pub mod moving;
pub mod paths;
pub mod pets;
pub mod places;
pub mod private;
pub mod scanner;
pub mod secret;
pub mod space;
pub mod takeout;
pub mod telegram;
pub mod thumbs;
pub mod transfer;
pub mod video;
pub mod volume;
pub mod zipper;

pub use catalog::Catalog;
pub use error::{Error, Result};
pub use scanner::{scan, ScanOptions, ScanProgress, ScanReport};
pub use volume::{SystemVolumes, VolumeInfo, VolumeResolver};
