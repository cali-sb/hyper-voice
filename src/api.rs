//! API local en `http://127.0.0.1:47632` para la ventana de ajustes y el Stream Deck.
//!
//! Solo escucha en 127.0.0.1 y exige la cabecera `Host` propia (contra DNS rebinding).
//! Lo que cambia algo va por POST y exige la cabecera `X-Hyper-Voice`: una página web no
//! puede mandarla sin una consulta previa (OPTIONS) que aquí se rechaza, así que no puede
//! silenciar ni cambiar nada. Leer el estado (GET) no lo deja leer el navegador (sin CORS).

use crate::audio::{self, Compartido, MAX_FILTROS};
use crate::config::{self, Config, MAX_PERFILES};
use crate::obs;
use serde_json::{Value, json};
use std::io::Read;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};
use wasapi::Direction;

pub const PUERTO: u16 = 47632;

/// Lo que la API pide a la bandeja (que vive en el hilo principal).
pub enum Aviso {
    Cambio,
}

pub fn arrancar(c: Arc<Compartido>, bandeja: Sender<Aviso>) -> anyhow::Result<()> {
    let servidor = Server::http(("127.0.0.1", PUERTO)).map_err(|e| anyhow::anyhow!("puerto {PUERTO}: {e}"))?;
    std::thread::Builder::new().name("api".into()).spawn(move || {
        for peticion in servidor.incoming_requests() {
            let c = c.clone();
            let b = bandeja.clone();
            // Un hilo por petición: las de `/api/estado?desde=` esperan hasta 25 s.
            let _ = std::thread::Builder::new().name("api-peticion".into()).spawn(move || atender(&c, &b, peticion));
        }
    })?;
    Ok(())
}

fn cabecera(p: &Request, nombre: &'static str) -> Option<String> {
    p.headers().iter().find(|h| h.field.equiv(nombre)).map(|h| h.value.as_str().to_string())
}

fn responder(p: Request, codigo: u16, cuerpo: Value) {
    let tipo = Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap();
    let r = Response::from_string(cuerpo.to_string()).with_status_code(codigo).with_header(tipo);
    let _ = p.respond(r);
}

fn atender(c: &Compartido, bandeja: &Sender<Aviso>, mut p: Request) {
    let host_ok = cabecera(&p, "Host")
        .map(|h| h == format!("127.0.0.1:{PUERTO}") || h == format!("localhost:{PUERTO}"))
        .unwrap_or(false);
    let metodo_ok = match p.method() {
        Method::Get => true,
        Method::Post => cabecera(&p, "X-Hyper-Voice").is_some(),
        _ => false,
    };
    if !host_ok || !metodo_ok {
        return responder(p, 403, json!({"error": "petición rechazada"}));
    }
    let url = p.url().to_string();
    let (ruta, consulta) = url.split_once('?').unwrap_or((&url, ""));
    let ruta = ruta.trim_end_matches('/').to_string();
    let metodo = p.method().clone();
    let mut cuerpo = String::new();
    if metodo == Method::Post {
        let _ = p.as_reader().take(1 << 20).read_to_string(&mut cuerpo);
    }

    let partes: Vec<&str> = ruta.split('/').filter(|s| !s.is_empty()).collect();
    if metodo == Method::Get && partes == ["api", "medidores", "flujo"] {
        return flujo_medidores(c, p);
    }
    let resultado: Result<Value, (u16, String)> = match (&metodo, partes.as_slice()) {
        (Method::Get, ["api", "estado"]) => {
            let desde = consulta
                .split('&')
                .find_map(|kv| kv.strip_prefix("desde="))
                .and_then(|v| v.parse::<u64>().ok());
            if let Some(desde) = desde {
                esperar_cambio(c, desde, Duration::from_secs(25));
            }
            Ok(estado(c))
        }
        (Method::Get, ["api", "medidores"]) => Ok(medidores(c)),
        (Method::Get, ["api", "dispositivos"]) => Ok(json!({
            "entradas": audio::listar(Direction::Capture),
            "salidas": audio::listar(Direction::Render),
        })),
        (Method::Post, ["api", "config"]) => {
            if !cabecera(&p, "Content-Type").map(|t| t.starts_with("application/json")).unwrap_or(false) {
                Err((415, "hace falta Content-Type: application/json".into()))
            } else {
                match serde_json::from_str::<Config>(&cuerpo) {
                    Ok(nueva) if nueva.perfiles.len() <= MAX_PERFILES && nueva.perfiles.iter().all(|p| p.filtros.len() <= MAX_FILTROS) => {
                        aplicar(c, bandeja, |cfg| *cfg = nueva);
                        Ok(estado(c))
                    }
                    Ok(_) => Err((400, format!("como mucho {MAX_PERFILES} perfiles y {MAX_FILTROS} filtros en cada uno"))),
                    Err(e) => Err((400, format!("configuración no válida: {e}"))),
                }
            }
        }
        (Method::Post, ["api", "silencio", accion]) => match *accion {
            "alternar" | "activar" | "desactivar" => {
                let a = accion.to_string();
                aplicar(c, bandeja, |cfg| {
                    cfg.silenciado = match a.as_str() {
                        "activar" => true,
                        "desactivar" => false,
                        _ => !cfg.silenciado,
                    }
                });
                Ok(estado(c))
            }
            _ => Err((404, "acción desconocida".into())),
        },
        (Method::Post, ["api", "escucha", "alternar"]) => {
            aplicar(c, bandeja, |cfg| cfg.escucha.activa = !cfg.escucha.activa);
            Ok(estado(c))
        }
        (Method::Post, ["api", "filtro", indice, "alternar"]) => match indice.parse::<usize>() {
            Ok(i) if i < c.config().perfil().filtros.len() => {
                aplicar(c, bandeja, |cfg| {
                    if let Some(f) = cfg.perfil_mut().filtros.get_mut(i) {
                        f.activo = !f.activo;
                    }
                });
                Ok(estado(c))
            }
            _ => Err((404, "no hay ese filtro".into())),
        },
        (Method::Post, ["api", "perfil", "siguiente"]) => {
            aplicar(c, bandeja, siguiente_perfil);
            Ok(estado(c))
        }
        (Method::Post, ["api", "perfil", indice, "activar"]) => match indice.parse::<usize>() {
            Ok(i) if i < c.config().perfiles.len() => {
                aplicar(c, bandeja, |cfg| cfg.activo = i);
                Ok(estado(c))
            }
            _ => Err((404, "no hay ese perfil".into())),
        },
        (Method::Post, ["api", "importar-obs"]) => {
            let v: Value = serde_json::from_str(&cuerpo).unwrap_or(Value::Null);
            let ruta = v.get("ruta").and_then(Value::as_str);
            let fuente = v.get("fuente").and_then(Value::as_str);
            match obs::importar(&c.config(), ruta, fuente) {
                Ok(imp) => {
                    let nueva = imp.config.clone();
                    aplicar(c, bandeja, |cfg| *cfg = nueva);
                    Ok(json!({"avisos": imp.avisos, "origen": imp.origen, "estado": estado(c)}))
                }
                Err(e) => Err((422, format!("{e:#}"))),
            }
        }
        _ => Err((404, "no existe".into())),
    };
    match resultado {
        Ok(v) => responder(p, 200, v),
        Err((codigo, texto)) => responder(p, codigo, json!({"error": texto})),
    }
}

pub fn siguiente_perfil(cfg: &mut Config) {
    cfg.activo = (cfg.activo + 1) % cfg.perfiles.len().max(1);
}

/// Cambia la configuración, la guarda y avisa a todos (audio, bandeja y quien espere).
pub fn aplicar<F: FnOnce(&mut Config)>(c: &Compartido, bandeja: &Sender<Aviso>, f: F) {
    let mut cfg = c.config.lock().unwrap();
    let antes = cfg.clone();
    f(&mut cfg);
    cfg.acotar();
    if *cfg == antes {
        return;
    }
    let ruta_cambia = !cfg.misma_ruta(&antes);
    config::guardar(&cfg);
    drop(cfg);
    if ruta_cambia {
        c.version_ruta.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    c.avisar();
    let _ = bandeja.send(Aviso::Cambio);
}

fn esperar_cambio(c: &Compartido, desde: u64, max: Duration) {
    let limite = Instant::now() + max;
    let mut v = c.version.lock().unwrap();
    while *v == desde {
        let ahora = Instant::now();
        if ahora >= limite || c.salir.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        v = c.cambio.wait_timeout(v, limite - ahora).unwrap().0;
    }
}

pub fn estado(c: &Compartido) -> Value {
    json!({
        "version": c.version(),
        "config": c.config(),
        "dispositivos": *c.dispositivos.lock().unwrap(),
        "error_atajos": *c.error_atajos.lock().unwrap(),
    })
}

/// Medidores para la ventana de ajustes: se cambia la conexión a un flujo propio
/// (`Upgrade: hv-medidores`) y se manda una línea JSON cada 33 ms hasta que la ventana se cierra.
/// Una conexión abierta en vez de 30 peticiones por segundo.
fn flujo_medidores(c: &Compartido, p: Request) {
    use std::io::Write;
    let mut s = p.upgrade("hv-medidores", Response::empty(101));
    while !c.salir.load(std::sync::atomic::Ordering::Relaxed) {
        let mut linea = medidores(c).to_string();
        linea.push('\n');
        if s.write_all(linea.as_bytes()).and_then(|_| s.flush()).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(33));
    }
}

/// Picos desde la lectura anterior.
fn medidores(c: &Compartido) -> Value {
    let m = &c.medidores;
    let n = c.config.lock().unwrap().perfil().filtros.len().min(MAX_FILTROS);
    let filtros: Vec<f32> = (0..n).map(|i| m.filtros[i].tomar()).collect();
    let niveles: Vec<f32> = (0..n).map(|i| m.niveles[i].tomar()).collect();
    json!({
        "niveles": niveles,
        "entrada": m.entrada.tomar(),
        "salida": m.salida.tomar(),
        "filtros": filtros,
    })
}
