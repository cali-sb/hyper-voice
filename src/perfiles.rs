//! Cambio automático de perfil según los micros conectados (si `automatico` está activo):
//! - al conectar un micro que tiene perfil, se pasa a ese perfil;
//! - si el micro del perfil activo no está, se pasa al primero de la lista cuyo micro sí
//!   esté (un perfil con el micro predeterminado de Windows siempre cuenta como conectado).
//! Elegir un perfil a mano se respeta hasta el siguiente cambio de micros.

use crate::api::{self, Aviso};
use crate::audio::{self, Compartido};
use crate::config::Config;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::Duration;
use wasapi::Direction;

fn conectados() -> HashSet<String> {
    audio::listar(Direction::Capture).into_iter().map(|d| d.id.to_lowercase()).collect()
}

fn esta(id: &Option<String>, ids: &HashSet<String>) -> bool {
    id.as_ref().map(|i| ids.contains(&i.to_lowercase())).unwrap_or(true)
}

/// Qué perfil toca, o `None` si no hay que cambiar.
pub fn decidir(cfg: &Config, antes: &HashSet<String>, ahora: &HashSet<String>) -> Option<usize> {
    for (i, p) in cfg.perfiles.iter().enumerate() {
        if let Some(id) = &p.entrada {
            let id = id.to_lowercase();
            if ahora.contains(&id) && !antes.contains(&id) {
                return (i != cfg.activo).then_some(i);
            }
        }
    }
    if !esta(&cfg.perfil().entrada, ahora) {
        let i = cfg.perfiles.iter().position(|p| esta(&p.entrada, ahora))?;
        return (i != cfg.activo).then_some(i);
    }
    None
}

pub fn arrancar(c: Arc<Compartido>, bandeja: Sender<Aviso>) {
    let _ = std::thread::Builder::new().name("perfiles".into()).spawn(move || {
        let _ = wasapi::initialize_mta();
        let mut antes: Option<HashSet<String>> = None;
        while !c.salir.load(Ordering::Relaxed) {
            let ahora = conectados();
            // Al arrancar no hay «recién conectados»: solo se mira si falta el micro activo.
            let previos = antes.take().unwrap_or_else(|| ahora.clone());
            let cfg = c.config();
            if cfg.automatico {
                if let Some(i) = decidir(&cfg, &previos, &ahora) {
                    log::info!("perfil automático: «{}» → «{}»", cfg.perfil().nombre, cfg.perfiles[i].nombre);
                    api::aplicar(&c, &bandeja, |cfg| cfg.activo = i);
                }
            }
            antes = Some(ahora);
            for _ in 0..20 {
                if c.salir.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::config::Perfil;

    fn cfg() -> Config {
        let mut c = Config::default();
        c.perfiles = vec![
            Perfil { nombre: "SM7B".into(), entrada: Some("{A}".into()), ..Perfil::default() },
            Perfil { nombre: "USB".into(), entrada: Some("{B}".into()), ..Perfil::default() },
            Perfil { nombre: "Por defecto".into(), entrada: None, ..Perfil::default() },
        ];
        c
    }
    fn ids(v: &[&str]) -> HashSet<String> {
        v.iter().map(|s| s.to_lowercase()).collect()
    }

    #[test]
    fn al_conectar_un_micro_pasa_a_su_perfil() {
        let c = cfg();
        assert_eq!(decidir(&c, &ids(&["{A}"]), &ids(&["{A}", "{B}"])), Some(1));
    }

    #[test]
    fn al_desconectar_vuelve_al_primero_conectado() {
        let mut c = cfg();
        c.activo = 1;
        assert_eq!(decidir(&c, &ids(&["{A}", "{B}"]), &ids(&["{A}"])), Some(0));
        assert_eq!(decidir(&c, &ids(&["{B}"]), &ids(&[])), Some(2));
    }

    #[test]
    fn respeta_la_eleccion_a_mano_si_no_cambia_nada() {
        let mut c = cfg();
        c.activo = 0;
        assert_eq!(decidir(&c, &ids(&["{A}", "{B}"]), &ids(&["{A}", "{B}"])), None);
    }
}
