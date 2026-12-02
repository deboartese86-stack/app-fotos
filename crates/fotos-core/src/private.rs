//! Carpeta privada con PIN. Las fotos no se mueven: solo se ocultan en la app
//! hasta que se escribe el PIN. El PIN no se guarda, solo su huella (hash con sal).

use crate::catalog::Catalog;
use crate::Result;

fn digest(salt: &str, pin: &str) -> String {
    blake3::hash(format!("appfotos-pin:{salt}:{pin}").as_bytes()).to_hex().to_string()
}

pub fn has_pin(cat: &Catalog) -> Result<bool> {
    Ok(cat.meta_get("pin_hash")?.is_some())
}

pub fn check_pin(cat: &Catalog, pin: &str) -> Result<bool> {
    let (Some(salt), Some(h)) = (cat.meta_get("pin_salt")?, cat.meta_get("pin_hash")?) else {
        return Ok(false);
    };
    Ok(digest(&salt, pin) == h)
}

/// Pone o cambia el PIN. Si ya había uno, hace falta el actual.
pub fn set_pin(cat: &Catalog, current: Option<&str>, new_pin: &str) -> std::result::Result<(), String> {
    if new_pin.chars().count() < 4 || !new_pin.chars().all(|c| c.is_ascii_digit()) {
        return Err("El PIN debe tener al menos 4 números.".into());
    }
    if has_pin(cat).map_err(|e| e.to_string())? && !check_pin(cat, current.unwrap_or("")).map_err(|e| e.to_string())? {
        return Err("El PIN actual no es correcto.".into());
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let salt = blake3::hash(format!("{nanos}:{:p}", &nanos).as_bytes()).to_hex()[..16].to_string();
    cat.meta_set("pin_salt", Some(&salt)).map_err(|e| e.to_string())?;
    cat.meta_set("pin_hash", Some(&digest(&salt, new_pin))).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin() {
        let cat = Catalog::open_in_memory().unwrap();
        assert!(!has_pin(&cat).unwrap());
        assert!(set_pin(&cat, None, "12").is_err());
        set_pin(&cat, None, "1234").unwrap();
        assert!(check_pin(&cat, "1234").unwrap());
        assert!(!check_pin(&cat, "1235").unwrap());
        assert!(set_pin(&cat, Some("0000"), "5678").is_err());
        set_pin(&cat, Some("1234"), "5678").unwrap();
        assert!(check_pin(&cat, "5678").unwrap());
    }
}
