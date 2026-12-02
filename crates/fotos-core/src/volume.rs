//! Identificación de unidades (disco interno, pendrive, disco externo).
//!
//! Una unidad se reconoce por una clave estable que no depende de la letra
//! que le asigne Windows: tipo de sistema de archivos + número de serie del
//! volumen. El número de serie vive en el propio disco, así que se conserva
//! aunque se conecte en otro puerto o reciba otra letra.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VolumeInfo {
    /// Clave estable, p. ej. `FAT32-1A2B3C4D`.
    pub key: String,
    /// Etiqueta visible, p. ej. `PENDRIVE`.
    pub label: String,
    /// Raíz donde está montada ahora, p. ej. `E:\`.
    pub mount_root: PathBuf,
    /// `true` para pendrives y discos externos.
    pub removable: bool,
}

pub trait VolumeResolver: Send + Sync {
    /// Unidad que contiene `path`.
    fn resolve(&self, path: &Path) -> Result<VolumeInfo>;
    /// Unidades conectadas ahora mismo.
    fn connected(&self) -> Vec<VolumeInfo>;
}

/// Implementación real, según el sistema operativo.
pub struct SystemVolumes;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, GetVolumePathNameW,
    };

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    pub fn info_for_root(root: &Path) -> Option<VolumeInfo> {
        let root_w = wide(root.as_os_str());
        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        let mut serial: u32 = 0;
        let ok = unsafe {
            GetVolumeInformationW(
                root_w.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                &mut serial,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        let drive_type = unsafe { GetDriveTypeW(root_w.as_ptr()) };
        let fs = from_wide(&fs);
        let mut label = from_wide(&label);
        if label.is_empty() {
            label = root.display().to_string();
        }
        Some(VolumeInfo {
            key: format!("{fs}-{serial:08X}"),
            label,
            mount_root: root.to_path_buf(),
            removable: drive_type == DRIVE_REMOVABLE,
        })
    }

    impl VolumeResolver for SystemVolumes {
        fn resolve(&self, path: &Path) -> Result<VolumeInfo> {
            let p = wide(path.as_os_str());
            let mut buf = [0u16; 1024];
            let ok = unsafe { GetVolumePathNameW(p.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
            if ok == 0 {
                return Err(Error::Volume(path.display().to_string()));
            }
            let root = PathBuf::from(from_wide(&buf));
            info_for_root(&root).ok_or_else(|| Error::Volume(path.display().to_string()))
        }

        fn connected(&self) -> Vec<VolumeInfo> {
            let mask = unsafe { GetLogicalDrives() };
            (0..26u32)
                .filter(|i| mask & (1 << i) != 0)
                .filter_map(|i| {
                    let root = PathBuf::from(format!("{}:\\", (b'A' + i as u8) as char));
                    let t = unsafe { GetDriveTypeW(wide(root.as_os_str()).as_ptr()) };
                    if t != DRIVE_REMOVABLE && t != DRIVE_FIXED {
                        return None;
                    }
                    info_for_root(&root)
                })
                .collect()
        }
    }
}

#[cfg(target_os = "android")]
mod imp {
    //! Android: la memoria interna es `/storage/emulated/0` y cada tarjeta SD
    //! aparece como `/storage/XXXX-XXXX` (su número de serie, estable aunque
    //! se saque y se vuelva a meter).
    use super::*;

    pub const INTERNAL: &str = "/storage/emulated/0";

    fn roots() -> Vec<VolumeInfo> {
        let mut v = vec![VolumeInfo {
            key: "ANDROID-INTERNAL".into(),
            label: "Memoria interna".into(),
            mount_root: PathBuf::from(INTERNAL),
            removable: false,
        }];
        if let Ok(rd) = std::fs::read_dir("/storage") {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                // Las tarjetas tienen nombres tipo «1A2B-3C4D».
                let looks_like_card = name.len() == 9
                    && name.as_bytes()[4] == b'-'
                    && name.chars().all(|c| c == '-' || c.is_ascii_hexdigit());
                if looks_like_card && e.path().is_dir() {
                    v.push(VolumeInfo {
                        key: format!("ANDROID-SD-{name}"),
                        label: "Tarjeta SD".into(),
                        mount_root: e.path(),
                        removable: true,
                    });
                }
            }
        }
        v
    }

    impl VolumeResolver for SystemVolumes {
        fn resolve(&self, path: &Path) -> Result<VolumeInfo> {
            roots()
                .into_iter()
                .filter(|v| path.starts_with(&v.mount_root))
                .max_by_key(|v| v.mount_root.as_os_str().len())
                .ok_or_else(|| Error::Volume(path.display().to_string()))
        }

        fn connected(&self) -> Vec<VolumeInfo> {
            roots()
        }
    }
}

#[cfg(all(unix, not(target_os = "android")))]
mod imp {
    //! Solo para desarrollo y pruebas en Linux: usa el punto de montaje y el
    //! id de dispositivo.
    use super::*;
    use std::os::unix::fs::MetadataExt;

    impl VolumeResolver for SystemVolumes {
        fn resolve(&self, path: &Path) -> Result<VolumeInfo> {
            let path = path.canonicalize()?;
            let dev = std::fs::metadata(&path)?.dev();
            let mut root = path.clone();
            while let Some(parent) = root.parent() {
                match std::fs::metadata(parent) {
                    Ok(m) if m.dev() == dev => root = parent.to_path_buf(),
                    _ => break,
                }
            }
            Ok(VolumeInfo {
                key: format!("dev-{dev:X}"),
                label: root.display().to_string(),
                mount_root: root,
                removable: false,
            })
        }

        fn connected(&self) -> Vec<VolumeInfo> {
            ["/"].iter().filter_map(|r| self.resolve(Path::new(r)).ok()).collect()
        }
    }
}

/// Unidades simuladas para las pruebas: permite «desconectar» un pendrive y
/// «reconectarlo» con otra letra (otra ruta raíz).
#[derive(Default)]
pub struct FakeVolumes {
    vols: std::sync::Mutex<Vec<VolumeInfo>>,
}

impl FakeVolumes {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn connect(&self, key: &str, label: &str, root: &Path, removable: bool) {
        let mut v = self.vols.lock().unwrap();
        v.retain(|x| x.key != key);
        v.push(VolumeInfo {
            key: key.into(),
            label: label.into(),
            mount_root: root.to_path_buf(),
            removable,
        });
    }

    pub fn disconnect(&self, key: &str) {
        self.vols.lock().unwrap().retain(|x| x.key != key);
    }
}

impl VolumeResolver for FakeVolumes {
    fn resolve(&self, path: &Path) -> Result<VolumeInfo> {
        self.vols
            .lock()
            .unwrap()
            .iter()
            .filter(|v| path.starts_with(&v.mount_root))
            .max_by_key(|v| v.mount_root.as_os_str().len())
            .cloned()
            .ok_or_else(|| Error::Volume(path.display().to_string()))
    }

    fn connected(&self) -> Vec<VolumeInfo> {
        self.vols.lock().unwrap().clone()
    }
}
