//! La clave personal de Soloist del usuario. Nunca va a los ajustes, al registro ni a la pantalla:
//! se guarda cifrada (en Windows, con DPAPI, ligada a la cuenta de Windows) en `soloist/key.bin`.

use super::install::Dirs;

/// ¿Parece una clave de Soloist? Letras, números, «_» y «-», de un largo razonable. No se
/// comprueba con Spotify: eso lo hace Soloist al arrancar.
pub fn plausible(key: &str) -> bool {
    let key = key.trim();
    (20..=200).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn save(dirs: &Dirs, key: &str) -> Result<(), String> {
    std::fs::create_dir_all(&dirs.root).map_err(|e| e.to_string())?;
    let sealed = seal(key.trim().as_bytes())?;
    let path = dirs.key();
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, sealed).map_err(|e| e.to_string())?;
    restrict(&tmp);
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

pub fn load(dirs: &Dirs) -> Option<String> {
    let sealed = std::fs::read(dirs.key()).ok()?;
    let plain = unseal(&sealed).ok()?;
    String::from_utf8(plain).ok().filter(|k| plausible(k))
}

pub fn exists(dirs: &Dirs) -> bool {
    dirs.key().is_file()
}

pub fn remove(dirs: &Dirs) {
    let _ = std::fs::remove_file(dirs.key());
}

#[cfg(windows)]
fn seal(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&input, windows::core::w!("nanofy-soloist"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            .map_err(|e| e.to_string())?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        Ok(v)
    }
}

#[cfg(windows)]
fn unseal(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|e| e.to_string())?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        Ok(v)
    }
}

/// Fuera de Windows no hay un almacén común sin dependencias nuevas: el archivo queda legible solo
/// para el usuario (0600), como las credenciales de librespot.
#[cfg(not(windows))]
fn seal(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
fn unseal(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

#[cfg(unix)]
fn restrict(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict(_path: &std::path::Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plausible_keys() {
        assert!(plausible("spak_abcdefghijklmnopqrstuvwxyz0123"));
        assert!(plausible("  spak_abcdefghijklmnopqrstuvwxyz0123\n"));
        assert!(!plausible("corta"));
        assert!(!plausible("spak_abcdefghij klmnopqrstuvwxyz"));
        assert!(!plausible("spak_abcdefghijklmnopqrstuv;rm -rf"));
    }

    #[test]
    fn round_trip() {
        let root = std::env::temp_dir().join(format!("nanofy-key-test-{}", std::process::id()));
        let dirs = Dirs { root: root.clone() };
        let key = "spak_PRUEBAprueba0123456789abcdef";
        save(&dirs, key).unwrap();
        assert!(exists(&dirs));
        // Cifrada: el archivo no lleva la clave tal cual (en Windows).
        let raw = std::fs::read(dirs.key()).unwrap();
        if cfg!(windows) {
            assert!(!raw.windows(key.len()).any(|w| w == key.as_bytes()));
        }
        assert_eq!(load(&dirs).as_deref(), Some(key));
        remove(&dirs);
        assert!(load(&dirs).is_none());
        let _ = std::fs::remove_dir_all(root);
    }
}
