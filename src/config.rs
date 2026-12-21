//! Configuración: qué micro, qué filtros y en qué orden, y los extras.
//! Se guarda en `%APPDATA%\mic-filtros\config.json`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Rangos de los controles, los mismos que OBS 33 (`plugins/obs-filters`).
pub mod rangos {
    pub const PUERTA_DB: (f32, f32) = (-96.0, 0.0);
    pub const PUERTA_MS: (i32, i32) = (0, 10000);
    pub const COMP_RELACION: (f32, f32) = (1.0, 32.0);
    pub const COMP_UMBRAL: (f32, f32) = (-60.0, 0.0);
    pub const COMP_ATAQUE: (i32, i32) = (1, 500);
    pub const COMP_LIBERACION: (i32, i32) = (1, 1000);
    pub const COMP_GANANCIA: (f32, f32) = (-32.0, 32.0);
    pub const LIM_UMBRAL: (f32, f32) = (-60.0, 0.0);
    pub const LIM_LIBERACION: (i32, i32) = (1, 1000);
    pub const ESCUCHA_DB: (f32, f32) = (-60.0, 0.0);
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum TipoFiltro {
    /// Eliminación de ruido con RNNoise (el método por defecto de OBS); no tiene ajustes.
    Ruido,
    Puerta {
        umbral_cierre: f32,
        umbral_apertura: f32,
        ataque_ms: i32,
        espera_ms: i32,
        liberacion_ms: i32,
    },
    Compresor {
        relacion: f32,
        umbral: f32,
        ataque_ms: i32,
        liberacion_ms: i32,
        ganancia_salida: f32,
    },
    Limitador {
        umbral: f32,
        liberacion_ms: i32,
    },
}

impl TipoFiltro {
    /// Valores por defecto de OBS al añadir el filtro.
    pub fn por_defecto(clave: &str) -> Option<TipoFiltro> {
        Some(match clave {
            "ruido" => TipoFiltro::Ruido,
            "puerta" => TipoFiltro::Puerta {
                umbral_cierre: -32.0,
                umbral_apertura: -26.0,
                ataque_ms: 25,
                espera_ms: 200,
                liberacion_ms: 150,
            },
            "compresor" => TipoFiltro::Compresor {
                relacion: 10.0,
                umbral: -18.0,
                ataque_ms: 6,
                liberacion_ms: 60,
                ganancia_salida: 0.0,
            },
            "limitador" => TipoFiltro::Limitador { umbral: -6.0, liberacion_ms: 60 },
            _ => return None,
        })
    }

    pub fn nombre_tipo(&self) -> &'static str {
        match self {
            TipoFiltro::Ruido => "Eliminación de ruido",
            TipoFiltro::Puerta { .. } => "Puerta anti-ruidos",
            TipoFiltro::Compresor { .. } => "Compresor",
            TipoFiltro::Limitador { .. } => "Limitador",
        }
    }

    /// Recorta cada valor a su rango, como hacen los controles de OBS.
    pub fn acotar(&mut self) {
        use rangos::*;
        let f = |v: &mut f32, (a, b): (f32, f32)| *v = if v.is_finite() { v.clamp(a, b) } else { a };
        let i = |v: &mut i32, (a, b): (i32, i32)| *v = (*v).clamp(a, b);
        match self {
            TipoFiltro::Ruido => {}
            TipoFiltro::Puerta { umbral_cierre, umbral_apertura, ataque_ms, espera_ms, liberacion_ms } => {
                f(umbral_cierre, PUERTA_DB);
                f(umbral_apertura, PUERTA_DB);
                i(ataque_ms, PUERTA_MS);
                i(espera_ms, PUERTA_MS);
                i(liberacion_ms, PUERTA_MS);
            }
            TipoFiltro::Compresor { relacion, umbral, ataque_ms, liberacion_ms, ganancia_salida } => {
                f(relacion, COMP_RELACION);
                f(umbral, COMP_UMBRAL);
                i(ataque_ms, COMP_ATAQUE);
                i(liberacion_ms, COMP_LIBERACION);
                f(ganancia_salida, COMP_GANANCIA);
            }
            TipoFiltro::Limitador { umbral, liberacion_ms } => {
                f(umbral, LIM_UMBRAL);
                i(liberacion_ms, LIM_LIBERACION);
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Filtro {
    pub nombre: String,
    pub activo: bool,
    #[serde(flatten)]
    pub tipo: TipoFiltro,
}

/// Cómo se pasa la entrada (normalmente estéreo) a una sola voz.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Canales {
    /// Media de todos los canales: lo que hace OBS con «Mono» activado.
    /// Con el micro solo en la entrada 1 de la Focusrite queda 6 dB más bajo.
    #[default]
    MonoObs,
    Entrada1,
    Entrada2,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Escucha {
    pub activa: bool,
    /// Id del dispositivo de salida; `None` = el predeterminado de Windows.
    pub dispositivo: Option<String>,
    pub volumen_db: f32,
}

impl Default for Escucha {
    fn default() -> Self {
        Escucha { activa: false, dispositivo: None, volumen_db: -6.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Atajos {
    /// Formato de `global-hotkey`, p. ej. `Ctrl+Alt+M`. Vacío = sin atajo.
    pub silencio: String,
    pub escucha: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Id de WASAPI del micro (el mismo que guarda OBS); `None` = el predeterminado.
    pub entrada: Option<String>,
    pub canales: Canales,
    /// Id del dispositivo al que se manda la voz; `None` = buscar «CABLE Input».
    pub salida: Option<String>,
    pub silenciado: bool,
    pub filtros: Vec<Filtro>,
    pub escucha: Escucha,
    pub atajos: Atajos,
}

impl Default for Config {
    /// Lo que tenía OBS el 21/12/2026 en «Mic/Aux» de la colección «Principal».
    fn default() -> Self {
        Config {
            entrada: None,
            canales: Canales::MonoObs,
            salida: None,
            silenciado: false,
            filtros: vec![
                Filtro { nombre: "Eliminación de ruido".into(), activo: true, tipo: TipoFiltro::Ruido },
                Filtro {
                    nombre: "Puerta anti-ruidos".into(),
                    activo: true,
                    tipo: TipoFiltro::Puerta {
                        umbral_cierre: -48.0,
                        umbral_apertura: -40.0,
                        ataque_ms: 5,
                        espera_ms: 200,
                        liberacion_ms: 150,
                    },
                },
                Filtro {
                    nombre: "Compresor SM7B".into(),
                    activo: true,
                    tipo: TipoFiltro::Compresor {
                        relacion: 4.0,
                        umbral: -22.0,
                        ataque_ms: 5,
                        liberacion_ms: 80,
                        ganancia_salida: 9.0,
                    },
                },
                Filtro {
                    nombre: "Limitador".into(),
                    activo: true,
                    tipo: TipoFiltro::Limitador { umbral: -3.0, liberacion_ms: 60 },
                },
            ],
            escucha: Escucha::default(),
            atajos: Atajos { silencio: "Ctrl+Alt+M".into(), escucha: String::new() },
        }
    }
}

impl Config {
    pub fn acotar(&mut self) {
        for f in &mut self.filtros {
            f.tipo.acotar();
            if f.nombre.trim().is_empty() {
                f.nombre = f.tipo.nombre_tipo().into();
            }
        }
        let (a, b) = rangos::ESCUCHA_DB;
        if !self.escucha.volumen_db.is_finite() {
            self.escucha.volumen_db = a;
        }
        self.escucha.volumen_db = self.escucha.volumen_db.clamp(a, b);
    }

    /// Lo que obliga a reabrir los dispositivos al cambiar.
    pub fn misma_ruta(&self, otra: &Config) -> bool {
        self.entrada == otra.entrada
            && self.salida == otra.salida
            && self.escucha.dispositivo == otra.escucha.dispositivo
    }
}

pub fn carpeta() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("mic-filtros")
}

fn ruta() -> PathBuf {
    carpeta().join("config.json")
}

pub fn cargar() -> Config {
    match std::fs::read_to_string(ruta()) {
        Ok(texto) => match serde_json::from_str::<Config>(&texto) {
            Ok(mut c) => {
                c.acotar();
                c
            }
            Err(e) => {
                log::error!("config.json no se puede leer ({e}); se aparta y se usan los valores de OBS");
                let _ = std::fs::rename(ruta(), carpeta().join("config.json.roto"));
                Config::default()
            }
        },
        Err(_) => Config::default(),
    }
}

/// Escribe en un temporal y lo renombra, para no dejar el fichero a medias.
pub fn guardar(c: &Config) {
    let _ = std::fs::create_dir_all(carpeta());
    let tmp = carpeta().join("config.json.tmp");
    let res = serde_json::to_vec_pretty(c)
        .map_err(std::io::Error::other)
        .and_then(|datos| std::fs::write(&tmp, datos))
        .and_then(|_| std::fs::rename(&tmp, ruta()));
    if let Err(e) = res {
        log::error!("no se pudo guardar la configuración: {e}");
    }
}
