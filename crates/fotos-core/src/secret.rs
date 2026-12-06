//! Guarda datos delicados (código del bot y clave de la copia de Telegram)
//! protegidos por el sistema.
//!
//! - Windows: DPAPI con la cuenta del usuario. El texto guardado solo se puede
//!   abrir con ese usuario en ese PC; copiado a otro sitio no sirve.
//! - Android: los datos de la app ya están en su carpeta privada, que otras
//!   apps no pueden leer, y no van a la copia de Google (allowBackup=false).
//!   Se guardan tal cual.

const PREFIX: &str = "dpapi:";

/// ¿Ya está protegido (o no hace falta en este sistema)?
pub fn is_protected(s: &str) -> bool {
    !cfg!(windows) || s.is_empty() || s.starts_with(PREFIX)
}

/// Protege un texto. Si el sistema falla, lo deja como estaba.
pub fn protect(plain: &str) -> String {
    if plain.is_empty() || plain.starts_with(PREFIX) {
        return plain.to_string();
    }
    #[cfg(windows)]
    {
        if let Some(b) = dpapi::protect(plain.as_bytes()) {
            return format!("{PREFIX}{}", hex(&b));
        }
    }
    plain.to_string()
}

/// Abre un texto guardado con [`protect`] (o uno antiguo sin proteger).
pub fn unprotect(stored: &str) -> Option<String> {
    let Some(h) = stored.strip_prefix(PREFIX) else {
        return Some(stored.to_string());
    };
    open(h)
}

#[cfg(windows)]
fn open(h: &str) -> Option<String> {
    dpapi::unprotect(&unhex(h)?).and_then(|v| String::from_utf8(v).ok())
}

#[cfg(not(windows))]
fn open(_h: &str) -> Option<String> {
    None
}

#[cfg(windows)]
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(windows)]
fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    const ENTROPY: &[u8] = b"AppFotos-telegram-v1";

    fn run(data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let entropy = CRYPT_INTEGER_BLOB { cbData: ENTROPY.len() as u32, pbData: ENTROPY.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: punteros válidos durante la llamada; la salida la reserva
        // Windows y se libera con LocalFree.
        let ok = unsafe {
            if encrypt {
                CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            } else {
                CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            }
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
        unsafe { LocalFree(out.pbData as _) };
        Some(v)
    }

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        run(data, true)
    }

    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        run(data, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta() {
        let s = "123456:ABCdef-ghi";
        let p = protect(s);
        assert!(is_protected(&p));
        if cfg!(windows) {
            assert!(p.starts_with(PREFIX) && !p.contains(s));
        }
        assert_eq!(unprotect(&p).unwrap(), s);
        // Lo antiguo, sin proteger, se sigue leyendo.
        assert_eq!(unprotect(s).unwrap(), s);
        assert_eq!(protect(""), "");
    }
}
