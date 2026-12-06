//! Carpeta privada con PIN. Las fotos no se mueven: solo se ocultan en la app
//! hasta que se escribe el PIN.
//!
//! El PIN no se guarda: solo su huella con Argon2id (lenta a propósito, para
//! que probar los 10 000 PIN de 4 cifras lleve horas y no segundos). Tras
//! varios fallos hay que esperar, y la espera se recuerda aunque se cierre la
//! app. Las huellas antiguas (blake3) se cambian solas a Argon2id la primera
//! vez que se acierta el PIN.

use crate::catalog::Catalog;
use crate::Result;

/// Memoria (KiB) y pasadas de Argon2id: ~0,3–1 s en un móvil normal.
const M_COST: u32 = 32 * 1024;
const T_COST: u32 = 3;
/// Fallos seguidos permitidos antes de empezar a hacer esperar.
const FREE_FAILS: i64 = 5;

fn legacy_digest(salt: &str, pin: &str) -> String {
    blake3::hash(format!("appfotos-pin:{salt}:{pin}").as_bytes()).to_hex().to_string()
}

fn argon(salt: &str, pin: &str, m: u32, t: u32) -> Option<String> {
    let params = argon2::Params::new(m, t, 1, Some(32)).ok()?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = [0u8; 32];
    a.hash_password_into(pin.as_bytes(), salt.as_bytes(), &mut out).ok()?;
    Some(format!("argon2id:{m}:{t}:{}", out.iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

fn new_salt() -> String {
    use chacha20poly1305::aead::rand_core::RngCore;
    let mut b = [0u8; 16];
    chacha20poly1305::aead::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Comparación sin atajos (no revela por tiempos cuánto coincide).
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn has_pin(cat: &Catalog) -> Result<bool> {
    Ok(cat.meta_get("pin_hash")?.is_some())
}

/// Solo comprueba el PIN (sin contar fallos). Mejor usar [`unlock`].
pub fn check_pin(cat: &Catalog, pin: &str) -> Result<bool> {
    let (Some(salt), Some(h)) = (cat.meta_get("pin_salt")?, cat.meta_get("pin_hash")?) else {
        return Ok(false);
    };
    if let Some(rest) = h.strip_prefix("argon2id:") {
        let mut it = rest.splitn(3, ':');
        let m: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(M_COST);
        let t: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(T_COST);
        return Ok(argon(&salt, pin, m, t).is_some_and(|x| same(&x, &h)));
    }
    // Huella antigua: si es correcta, se cambia ya a Argon2id.
    if same(&legacy_digest(&salt, pin), &h) {
        let _ = store(cat, pin);
        return Ok(true);
    }
    Ok(false)
}

fn store(cat: &Catalog, pin: &str) -> std::result::Result<(), String> {
    let salt = new_salt();
    let h = argon(&salt, pin, M_COST, T_COST).ok_or("No se pudo guardar el PIN.")?;
    cat.meta_set("pin_salt", Some(&salt)).map_err(|e| e.to_string())?;
    cat.meta_set("pin_hash", Some(&h)).map_err(|e| e.to_string())?;
    Ok(())
}

/// Segundos que quedan de espera por fallos (0 = se puede probar ya).
pub fn wait_secs(cat: &Catalog) -> Result<i64> {
    let until: i64 = cat.meta_get("pin_until")?.and_then(|x| x.parse().ok()).unwrap_or(0);
    Ok((until - now()).max(0))
}

fn count_fail(cat: &Catalog) -> Result<()> {
    let fails: i64 = cat.meta_get("pin_fails")?.and_then(|x| x.parse().ok()).unwrap_or(0) + 1;
    cat.meta_set("pin_fails", Some(&fails.to_string()))?;
    if fails >= FREE_FAILS {
        // 30 s, 1 min, 2 min, 4 min… hasta 1 hora.
        let secs = (30i64 << (fails - FREE_FAILS).min(7)).min(3600);
        cat.meta_set("pin_until", Some(&(now() + secs).to_string()))?;
    }
    Ok(())
}

fn clear_fails(cat: &Catalog) -> Result<()> {
    cat.meta_set("pin_fails", None)?;
    cat.meta_set("pin_until", None)
}

fn wait_message(secs: i64) -> String {
    if secs >= 90 {
        format!("Demasiados intentos. Espera {} minutos.", (secs + 59) / 60)
    } else {
        format!("Demasiados intentos. Espera {secs} segundos.")
    }
}

/// Intenta abrir la carpeta privada. Cuenta los fallos y hace esperar.
pub fn unlock(cat: &Catalog, pin: &str) -> std::result::Result<bool, String> {
    let w = wait_secs(cat).map_err(|e| e.to_string())?;
    if w > 0 {
        return Err(wait_message(w));
    }
    let ok = check_pin(cat, pin).map_err(|e| e.to_string())?;
    if ok { clear_fails(cat) } else { count_fail(cat) }.map_err(|e| e.to_string())?;
    Ok(ok)
}

/// Pone o cambia el PIN (4 cifras o más). Si ya había uno, hace falta el actual.
pub fn set_pin(cat: &Catalog, current: Option<&str>, new_pin: &str) -> std::result::Result<(), String> {
    let n = new_pin.chars().count();
    if !(4..=12).contains(&n) || !new_pin.chars().all(|c| c.is_ascii_digit()) {
        return Err("El PIN debe tener entre 4 y 12 números.".into());
    }
    if has_pin(cat).map_err(|e| e.to_string())? && !unlock(cat, current.unwrap_or(""))? {
        return Err("El PIN actual no es correcto.".into());
    }
    store(cat, new_pin)?;
    clear_fails(cat).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin() {
        let cat = Catalog::open_in_memory().unwrap();
        assert!(!has_pin(&cat).unwrap());
        assert!(set_pin(&cat, None, "12").is_err());
        assert!(set_pin(&cat, None, "12ab").is_err());
        set_pin(&cat, None, "1234").unwrap();
        assert!(cat.meta_get("pin_hash").unwrap().unwrap().starts_with("argon2id:"));
        assert!(unlock(&cat, "1234").unwrap());
        assert!(!unlock(&cat, "1235").unwrap());
        assert!(set_pin(&cat, Some("0000"), "5678").is_err());
        set_pin(&cat, Some("1234"), "5678").unwrap();
        assert!(unlock(&cat, "5678").unwrap());
        // PIN más largo
        set_pin(&cat, Some("5678"), "12345678").unwrap();
        assert!(unlock(&cat, "12345678").unwrap());
    }

    #[test]
    fn espera_tras_fallos_y_se_recuerda() {
        let cat = Catalog::open_in_memory().unwrap();
        set_pin(&cat, None, "1234").unwrap();
        for _ in 0..FREE_FAILS {
            assert!(!unlock(&cat, "0000").unwrap());
        }
        // Ahora hay que esperar, incluso con el PIN bueno (la espera está en el catálogo).
        let e = unlock(&cat, "1234").unwrap_err();
        assert!(e.contains("Espera"), "{e}");
        assert!(wait_secs(&cat).unwrap() > 0);
        // Pasada la espera, el PIN bueno abre y borra el contador.
        cat.meta_set("pin_until", Some("0")).unwrap();
        assert!(unlock(&cat, "1234").unwrap());
        assert!(cat.meta_get("pin_fails").unwrap().is_none());
    }

    #[test]
    fn huella_antigua_se_actualiza() {
        let cat = Catalog::open_in_memory().unwrap();
        cat.meta_set("pin_salt", Some("abc")).unwrap();
        cat.meta_set("pin_hash", Some(&legacy_digest("abc", "4321"))).unwrap();
        assert!(!unlock(&cat, "1111").unwrap());
        assert!(unlock(&cat, "4321").unwrap());
        assert!(cat.meta_get("pin_hash").unwrap().unwrap().starts_with("argon2id:"));
        assert!(unlock(&cat, "4321").unwrap());
    }
}
