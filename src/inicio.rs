//! «Arrancar con Windows»: valor `HyperVoice` en `HKCU\...\Run`.

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

const CLAVE: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALOR: &str = "HyperVoice";
/// Nombre del valor cuando el programa se llamaba «mic-filtros».
const VALOR_ANTIGUO: &str = "MicFiltros";

fn comando() -> Option<String> {
    std::env::current_exe().ok().map(|p| format!("\"{}\"", p.display()))
}

pub fn activo() -> bool {
    let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(CLAVE, KEY_READ) else { return false };
    match (k.get_value::<String, _>(VALOR), comando()) {
        (Ok(v), Some(c)) => v.eq_ignore_ascii_case(&c),
        _ => false,
    }
}

pub fn poner(activar: bool) -> anyhow::Result<()> {
    let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(CLAVE, KEY_SET_VALUE)?;
    if activar {
        let c = comando().ok_or_else(|| anyhow::anyhow!("no sé dónde está el programa"))?;
        k.set_value(VALOR, &c)?;
    } else {
        match k.delete_value(VALOR) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Si «Arrancar con Windows» estaba puesto con el nombre antiguo, lo pasa al nuevo (apuntando a este exe).
pub fn traer_antiguo() {
    let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(CLAVE, KEY_READ | KEY_SET_VALUE) else { return };
    if k.get_value::<String, _>(VALOR_ANTIGUO).is_ok() && k.delete_value(VALOR_ANTIGUO).is_ok() {
        if let Err(e) = poner(true) {
            log::warn!("no pude pasar «Arrancar con Windows» al nombre nuevo: {e:#}");
        } else {
            log::info!("«Arrancar con Windows» pasado al nombre nuevo");
        }
    }
}
