//! Importa el micro y sus filtros de una colección de escenas de OBS.

use crate::config::{Canales, Config, Filtro, TipoFiltro};
use serde_json::Value;
use std::path::PathBuf;

#[derive(serde::Serialize)]
pub struct Importado {
    pub config: Config,
    pub avisos: Vec<String>,
    pub origen: String,
}

fn carpeta_obs() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("obs-studio")
}

/// La colección activa según `user.ini` (OBS 31+) o `global.ini`.
fn coleccion_activa() -> Option<PathBuf> {
    for ini in ["user.ini", "global.ini"] {
        let Ok(texto) = std::fs::read_to_string(carpeta_obs().join(ini)) else { continue };
        for linea in texto.lines() {
            if let Some(v) = linea.trim().strip_prefix("SceneCollectionFile=") {
                let v = v.trim();
                let fichero = if v.to_ascii_lowercase().ends_with(".json") { v.to_string() } else { format!("{v}.json") };
                let p = carpeta_obs().join("basic").join("scenes").join(fichero);
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn num(s: &Value, clave: &str, defecto: f64) -> f64 {
    s.get(clave).and_then(Value::as_f64).unwrap_or(defecto)
}

/// `ruta`: fichero de la colección (por defecto, la activa). `fuente`: nombre de la fuente
/// de audio (por defecto, el primer «Mic/Aux» global).
pub fn importar(base: &Config, ruta: Option<&str>, fuente: Option<&str>) -> anyhow::Result<Importado> {
    let ruta = match ruta {
        Some(r) if !r.trim().is_empty() => PathBuf::from(r.trim()),
        _ => coleccion_activa().ok_or_else(|| anyhow::anyhow!("no encuentro la colección de escenas activa de OBS"))?,
    };
    let json: Value = serde_json::from_slice(&std::fs::read(&ruta)?)?;

    // Las fuentes globales (AuxAudioDevice1…) y las de las escenas.
    let mut candidatas: Vec<&Value> = Vec::new();
    for k in ["AuxAudioDevice1", "AuxAudioDevice2", "AuxAudioDevice3", "AuxAudioDevice4"] {
        if let Some(v) = json.get(k) {
            candidatas.push(v);
        }
    }
    if let Some(Value::Array(fuentes)) = json.get("sources") {
        candidatas.extend(fuentes.iter().filter(|f| f.get("id").and_then(Value::as_str) == Some("wasapi_input_capture")));
    }
    let src = match fuente {
        Some(n) if !n.trim().is_empty() => candidatas
            .iter()
            .find(|f| f.get("name").and_then(Value::as_str) == Some(n.trim()))
            .copied()
            .ok_or_else(|| anyhow::anyhow!("no hay ninguna fuente de micro llamada «{n}»"))?,
        _ => *candidatas.first().ok_or_else(|| anyhow::anyhow!("la colección no tiene ninguna fuente de micro"))?,
    };
    let nombre_fuente = src.get("name").and_then(Value::as_str).unwrap_or("?").to_string();

    let mut avisos = Vec::new();
    let mut cfg = base.clone();
    let id = src.pointer("/settings/device_id").and_then(Value::as_str).unwrap_or("default");
    cfg.perfil_mut().entrada = if id == "default" { None } else { Some(id.to_string()) };
    let flags = src.get("flags").and_then(Value::as_u64).unwrap_or(0);
    cfg.perfil_mut().canales = Canales::MonoObs;
    if flags & 2 == 0 {
        avisos.push("En OBS la fuente no tiene «Mono»: aquí siempre se trabaja en mono (media de los canales).".into());
    }

    let mut filtros = Vec::new();
    for f in src.get("filters").and_then(Value::as_array).into_iter().flatten() {
        let nombre = f.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let activo = f.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let s = f.get("settings").cloned().unwrap_or(Value::Null);
        let id = f.get("id").and_then(Value::as_str).unwrap_or("");
        let vid = f.get("versioned_id").and_then(Value::as_str).unwrap_or(id);
        let tipo = match id {
            "noise_suppress_filter" => {
                // v2 usa RNNoise por defecto; la v1 de Windows, Speex.
                let metodo = s.get("method").and_then(Value::as_str).unwrap_or(if vid.ends_with("_v2") { "rnnoise" } else { "speex" });
                if metodo != "rnnoise" {
                    avisos.push(format!("«{nombre}» usa el método «{metodo}» en OBS; aquí siempre es RNNoise."));
                }
                TipoFiltro::Ruido
            }
            // Valores por defecto de OBS para lo que la colección no guarda.
            "noise_gate_filter" => TipoFiltro::Puerta {
                umbral_cierre: num(&s, "close_threshold", -32.0) as f32,
                umbral_apertura: num(&s, "open_threshold", -26.0) as f32,
                ataque_ms: num(&s, "attack_time", 25.0) as i32,
                espera_ms: num(&s, "hold_time", 200.0) as i32,
                liberacion_ms: num(&s, "release_time", 150.0) as i32,
            },
            "compressor_filter" => {
                let sc = s.get("sidechain_source").and_then(Value::as_str).unwrap_or("none");
                if !sc.is_empty() && sc != "none" {
                    avisos.push(format!("«{nombre}» usa «{sc}» como fuente de reducción en OBS; aquí no existe."));
                }
                TipoFiltro::Compresor {
                    relacion: num(&s, "ratio", 10.0) as f32,
                    umbral: num(&s, "threshold", -18.0) as f32,
                    ataque_ms: num(&s, "attack_time", 6.0) as i32,
                    liberacion_ms: num(&s, "release_time", 60.0) as i32,
                    ganancia_salida: num(&s, "output_gain", 0.0) as f32,
                }
            }
            "limiter_filter" => TipoFiltro::Limitador {
                umbral: num(&s, "threshold", -6.0) as f32,
                liberacion_ms: num(&s, "release_time", 60.0) as i32,
            },
            otro => {
                avisos.push(format!("«{nombre}» ({otro}) no se importa."));
                continue;
            }
        };
        filtros.push(Filtro { nombre, activo, tipo });
    }
    if filtros.is_empty() {
        anyhow::bail!("«{nombre_fuente}» no tiene filtros que se puedan importar");
    }
    if filtros.len() > crate::audio::MAX_FILTROS {
        filtros.truncate(crate::audio::MAX_FILTROS);
        avisos.push(format!("Solo se importan los {} primeros filtros.", crate::audio::MAX_FILTROS));
    }
    cfg.perfil_mut().filtros = filtros;
    cfg.acotar();
    Ok(Importado { config: cfg, avisos, origen: format!("«{nombre_fuente}» de {}", ruta.display()) })
}
