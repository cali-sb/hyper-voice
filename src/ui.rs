//! Ventana de ajustes (`hyper-voice.exe --ajustes`). Es un proceso aparte que habla con
//! el programa de la bandeja por la API local: al cerrarla no queda nada en memoria.

use crate::api::PUERTO;
use crate::audio::{InfoDispositivo, MAX_FILTROS, NOMBRE_CABLE};
use crate::bandeja::{Aspecto, pixeles};
use crate::calibrar;
use crate::config::{Canales, Config, Filtro, MAX_PERFILES, TipoFiltro, rangos};
use crate::inicio;
use eframe::egui::{self, Color32, RichText};
use serde_json::Value;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TITULO: &str = "Hyper Voice";

// Cliente HTTP mínimo para la API local: una conexión por petición, HTTP/1.0 (el servidor
// cierra al terminar, así que la respuesta es todo lo que llega). Antes era `ureq`, pero
// dentro de este proceso cada petición dejaba ~70 KB sin liberar (1 GB por cada 8 minutos con
// los medidores a 30 por segundo); la causa no apareció fuera de la ventana.
struct Cliente {
    espera: Duration,
}

fn agente(espera: Duration) -> Cliente {
    Cliente { espera }
}

fn conectar(espera: Duration) -> std::io::Result<std::net::TcpStream> {
    let s = std::net::TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, PUERTO).into(), Duration::from_secs(2))?;
    s.set_read_timeout(Some(espera))?;
    s.set_write_timeout(Some(Duration::from_secs(2)))?;
    s.set_nodelay(true)?;
    Ok(s)
}

fn peticion(a: &Cliente, metodo: &str, ruta: &str, cuerpo: Option<&str>) -> Result<Value, String> {
    use std::io::{Read, Write};
    let mut s = conectar(a.espera).map_err(|e| format!("sin conexión con el programa de la bandeja ({e})"))?;
    let mut texto = format!("{metodo} {ruta} HTTP/1.0\r\nHost: 127.0.0.1:{PUERTO}\r\n");
    if let Some(c) = cuerpo {
        texto.push_str(&format!("X-Hyper-Voice: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{c}", c.len()));
    } else {
        texto.push_str("\r\n");
    }
    s.write_all(texto.as_bytes()).map_err(|e| e.to_string())?;
    let mut respuesta = Vec::new();
    s.take(8 << 20).read_to_end(&mut respuesta).map_err(|e| e.to_string())?;
    let respuesta = String::from_utf8_lossy(&respuesta);
    let (cabeza, cuerpo) = respuesta.split_once("\r\n\r\n").ok_or("respuesta incompleta")?;
    let codigo: u16 = cabeza.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("respuesta no válida")?;
    let v: Value = serde_json::from_str(cuerpo).map_err(|e| e.to_string())?;
    if (200..300).contains(&codigo) { Ok(v) } else { Err(v["error"].as_str().unwrap_or("error").to_string()) }
}

fn get(a: &Cliente, ruta: &str) -> Result<Value, String> {
    peticion(a, "GET", ruta, None)
}

fn post(a: &Cliente, ruta: &str, cuerpo: String) -> Result<Value, String> {
    peticion(a, "POST", ruta, Some(&cuerpo))
}

/// Medidores: una sola conexión abierta por la que el programa manda una línea JSON cada 33 ms.
fn flujo_medidores(red: &Mutex<Compartido>, ctx: &egui::Context) -> std::io::Result<()> {
    use std::io::{BufRead, Write};
    let mut s = conectar(Duration::from_secs(2))?;
    write!(s, "GET /api/medidores/flujo HTTP/1.1\r\nHost: 127.0.0.1:{PUERTO}\r\nConnection: Upgrade\r\nUpgrade: hv-medidores\r\n\r\n")?;
    let mut r = std::io::BufReader::new(s);
    let mut linea = String::new();
    r.read_line(&mut linea)?;
    if !linea.contains(" 101 ") {
        return Err(std::io::Error::other(format!("respuesta inesperada: {}", linea.trim())));
    }
    loop {
        linea.clear();
        if r.read_line(&mut linea)? == 0 {
            return Ok(());
        }
        if linea.trim().is_empty() {
            break;
        }
    }
    loop {
        linea.clear();
        if r.read_line(&mut linea)? == 0 {
            return Ok(());
        }
        let Ok(v) = serde_json::from_str::<Value>(&linea) else { continue };
        let mut m = red.lock().unwrap();
        m.entrada = v["entrada"].as_f64().unwrap_or(0.0) as f32;
        m.salida = v["salida"].as_f64().unwrap_or(0.0) as f32;
        m.filtros.clear();
        m.filtros.extend(v["filtros"].as_array().into_iter().flatten().map(|x| x.as_f64().unwrap_or(0.0) as f32));
        let niveles: Vec<f32> = v["niveles"].as_array().into_iter().flatten().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect();
        if let Some(r) = m.registro.as_mut() {
            r.push(niveles.clone());
        }
        m.niveles = niveles;
        drop(m);
        ctx.request_repaint();
    }
}

#[derive(Default, Clone)]
struct Estado {
    version: u64,
    config: Option<Config>,
    dispositivos: Value,
    error_atajos: Option<String>,
}

impl Estado {
    fn de(v: &Value) -> Option<Estado> {
        Some(Estado {
            version: v["version"].as_u64()?,
            config: serde_json::from_value(v["config"].clone()).ok(),
            dispositivos: v["dispositivos"].clone(),
            error_atajos: v["error_atajos"].as_str().map(String::from),
        })
    }
}

#[derive(Default)]
struct Compartido {
    estado: Option<Estado>,
    conectado: bool,
    entrada: f32,
    salida: f32,
    filtros: Vec<f32>,
    /// Pico que llega a cada filtro.
    niveles: Vec<f32>,
    /// Mientras se calibra: cada línea de niveles que llega, sin suavizar.
    registro: Option<Vec<Vec<f32>>>,
    mensaje: Option<(bool, String)>,
}

enum Orden {
    Config(Config),
    Importar,
    Dispositivos,
}

pub fn ejecutar() -> eframe::Result {
    let icono = egui::IconData { rgba: pixeles(Aspecto::Activo), width: 32, height: 32 };
    let opciones = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITULO)
            .with_inner_size([600.0, 820.0])
            .with_min_inner_size([460.0, 400.0])
            .with_icon(Arc::new(icono)),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(TITULO, opciones, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))))
}

const CAL_SILENCIO: Duration = Duration::from_secs(5);
const CAL_PREPARAR: Duration = Duration::from_secs(4);
const CAL_RUIDOS: Duration = Duration::from_secs(8);
const CAL_VOZ: Duration = Duration::from_secs(10);

enum FaseCal {
    Intro,
    Silencio(Instant),
    PrepararRuidos(Instant),
    Ruidos(Instant),
    Preparar(Instant),
    Voz(Instant),
    Resultado(Result<calibrar::Propuesta, String>),
}

struct Calibracion {
    fase: FaseCal,
    /// Perfil y filtros al empezar: si cambian a medias, la medida no vale.
    perfil: usize,
    forma: Vec<(String, bool)>,
    silencio: Vec<Vec<f32>>,
    ruidos: Vec<Vec<f32>>,
}

fn forma(cfg: &Config) -> Vec<(String, bool)> {
    cfg.perfil().filtros.iter().map(|f| (f.tipo.nombre_tipo().to_string(), f.activo)).collect()
}

enum AccionCal {
    Empezar,
    Cancelar,
    Aplicar,
    Repetir,
}

fn progreso(ui: &mut egui::Ui, desde: Instant, total: Duration, texto: &str) {
    let t = desde.elapsed().as_secs_f32();
    let quedan = (total.as_secs_f32() - t).max(0.0).ceil() as u32;
    ui.add(egui::ProgressBar::new((t / total.as_secs_f32()).min(1.0)).text(format!("{texto} {quedan} s")));
}

struct App {
    red: Arc<Mutex<Compartido>>,
    ordenes: Sender<Orden>,
    dispositivos: Arc<Mutex<(Vec<InfoDispositivo>, Vec<InfoDispositivo>)>>,
    cfg: Option<Config>,
    version: u64,
    sucio: bool,
    ultima_edicion: Instant,
    ultimo_envio: Instant,
    medidores: (f32, f32, Vec<f32>),
    /// Lo que llega a cada filtro, con la misma caída suave que los medidores.
    niveles: Vec<f32>,
    calibracion: Option<Calibracion>,
    arranque: bool,
    atajo_silencio: String,
    atajo_escucha: String,
    atajo_perfil: String,
    confirmar_borrar: bool,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        ctx.set_visuals(egui::Visuals::dark());
        let red = Arc::new(Mutex::new(Compartido::default()));
        let dispositivos = Arc::new(Mutex::new((Vec::new(), Vec::new())));
        let (tx, rx) = channel();

        // Estado: espera larga a que algo cambie.
        {
            let red = red.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let a = agente(Duration::from_secs(30));
                let mut version = 0u64;
                loop {
                    match get(&a, &format!("/api/estado?desde={version}")) {
                        Ok(v) => {
                            if let Some(e) = Estado::de(&v) {
                                version = e.version;
                                let mut r = red.lock().unwrap();
                                r.estado = Some(e);
                                r.conectado = true;
                            }
                        }
                        Err(_) => {
                            red.lock().unwrap().conectado = false;
                            version = 0;
                            std::thread::sleep(Duration::from_secs(1));
                        }
                    }
                    ctx.request_repaint();
                }
            });
        }
        // Medidores: unas 30 veces por segundo.
        {
            let red = red.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                loop {
                    let _ = flujo_medidores(&red, &ctx);
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
        }
        // Órdenes: guardar la configuración, importar de OBS, refrescar dispositivos.
        {
            let red = red.clone();
            let disp = dispositivos.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || hilo_ordenes(rx, red, disp, ctx));
        }
        let _ = tx.send(Orden::Dispositivos);

        App {
            red,
            ordenes: tx,
            dispositivos,
            cfg: None,
            version: 0,
            sucio: false,
            ultima_edicion: Instant::now() - Duration::from_secs(10),
            ultimo_envio: Instant::now() - Duration::from_secs(10),
            medidores: (0.0, 0.0, Vec::new()),
            niveles: Vec::new(),
            calibracion: None,
            arranque: inicio::activo(),
            atajo_silencio: String::new(),
            atajo_escucha: String::new(),
            atajo_perfil: String::new(),
            confirmar_borrar: false,
        }
    }
}

fn hilo_ordenes(
    rx: Receiver<Orden>,
    red: Arc<Mutex<Compartido>>,
    disp: Arc<Mutex<(Vec<InfoDispositivo>, Vec<InfoDispositivo>)>>,
    ctx: egui::Context,
) {
    let a = agente(Duration::from_secs(10));
    while let Ok(mut orden) = rx.recv() {
        // Si se acumulan cambios de configuración, solo cuenta el último.
        while let Ok(siguiente) = rx.try_recv() {
            match (&orden, &siguiente) {
                (Orden::Config(_), Orden::Config(_)) => orden = siguiente,
                _ => {
                    ejecutar_orden(&a, orden, &red, &disp);
                    orden = siguiente;
                }
            }
        }
        ejecutar_orden(&a, orden, &red, &disp);
        ctx.request_repaint();
    }
}

fn ejecutar_orden(
    a: &Cliente,
    orden: Orden,
    red: &Mutex<Compartido>,
    disp: &Mutex<(Vec<InfoDispositivo>, Vec<InfoDispositivo>)>,
) {
    match orden {
        Orden::Config(c) => {
            let cuerpo = serde_json::to_string(&c).unwrap_or_default();
            match post(a, "/api/config", cuerpo) {
                Ok(v) => {
                    if let Some(e) = Estado::de(&v) {
                        red.lock().unwrap().estado = Some(e);
                    }
                }
                Err(e) => red.lock().unwrap().mensaje = Some((true, format!("No se guardó: {e}"))),
            }
        }
        Orden::Importar => match post(a, "/api/importar-obs", "{}".into()) {
            Ok(v) => {
                let mut texto = format!("Importado {}.", v["origen"].as_str().unwrap_or(""));
                for av in v["avisos"].as_array().into_iter().flatten() {
                    texto.push_str("\n• ");
                    texto.push_str(av.as_str().unwrap_or(""));
                }
                let mut r = red.lock().unwrap();
                if let Some(e) = Estado::de(&v["estado"]) {
                    r.estado = Some(e);
                }
                r.mensaje = Some((false, texto));
            }
            Err(e) => red.lock().unwrap().mensaje = Some((true, format!("No se pudo importar: {e}"))),
        },
        Orden::Dispositivos => {
            if let Ok(v) = get(a, "/api/dispositivos") {
                let l = |k: &str| serde_json::from_value::<Vec<InfoDispositivo>>(v[k].clone()).unwrap_or_default();
                *disp.lock().unwrap() = (l("entradas"), l("salidas"));
            }
        }
    }
}

// ------------------------------------------------------------------------------- dibujo

fn a_db(v: f32) -> f32 {
    if v > 0.0 { 20.0 * v.log10() } else { f32::NEG_INFINITY }
}

/// Barra de nivel de −60 a 0 dBFS con los colores de OBS (verde, amarillo desde −20, rojo desde
/// −9) y, encima, rayas en los dB de `marcas`.
fn barra(ui: &mut egui::Ui, ancho: f32, nivel: f32, marcas: &[(f32, Color32)]) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ancho, 14.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, Color32::from_gray(35));
    let db = a_db(nivel).max(-60.0);
    let x = |d: f32| rect.left() + rect.width() * ((d + 60.0) / 60.0).clamp(0.0, 1.0);
    let tramos = [(-60.0, -20.0, Color32::from_rgb(60, 180, 90)), (-20.0, -9.0, Color32::from_rgb(220, 190, 50)), (-9.0, 0.0, Color32::from_rgb(220, 60, 50))];
    for (a, b, c) in tramos {
        if db > a {
            let r = egui::Rect::from_min_max(egui::pos2(x(a), rect.top()), egui::pos2(x(db.min(b)), rect.bottom()));
            p.rect_filled(r, 0.0, c);
        }
    }
    for marca in [-50.0, -40.0, -30.0, -20.0, -10.0] {
        p.line_segment([egui::pos2(x(marca), rect.bottom() - 3.0), egui::pos2(x(marca), rect.bottom())], (1.0, Color32::from_gray(90)));
    }
    for &(d, c) in marcas {
        if d >= -60.0 {
            let xm = x(d);
            p.line_segment([egui::pos2(xm, rect.top() - 3.0), egui::pos2(xm, rect.bottom() + 3.0)], (2.5, Color32::BLACK));
            p.line_segment([egui::pos2(xm, rect.top() - 3.0), egui::pos2(xm, rect.bottom() + 3.0)], (1.5, c));
        }
    }
    resp
}

fn texto_db(nivel: f32) -> String {
    if nivel > 0.0 && a_db(nivel) > -60.0 { format!("{:.1} dB", a_db(nivel)) } else { "-inf".into() }
}

fn medidor(ui: &mut egui::Ui, etiqueta: &str, nivel: f32) {
    ui.horizontal(|ui| {
        ui.add_sized([56.0, 16.0], egui::Label::new(etiqueta));
        let ancho = (ui.available_width() - 70.0).max(60.0);
        barra(ui, ancho, nivel, &[]);
        ui.add_sized([64.0, 16.0], egui::Label::new(RichText::new(texto_db(nivel)).monospace()));
    });
}

const COLOR_CIERRE: Color32 = Color32::from_rgb(235, 95, 80);
const COLOR_APERTURA: Color32 = Color32::from_rgb(90, 210, 120);
const COLOR_UMBRAL: Color32 = Color32::from_rgb(120, 170, 255);

/// Fila «Le llega» de la puerta, el compresor y el limitador: el pico que entra en el filtro con
/// sus umbrales marcados. Es lo que el filtro compara con ellos.
fn le_llega(ui: &mut egui::Ui, tipo: &TipoFiltro, nivel: f32) {
    let (marcas, ayuda): (Vec<(f32, Color32)>, &str) = match tipo {
        TipoFiltro::Puerta { umbral_cierre, umbral_apertura, .. } => (
            vec![(*umbral_cierre, COLOR_CIERRE), (*umbral_apertura, COLOR_APERTURA)],
            "Pico que entra en la puerta. Raya verde: apertura (la voz tiene que pasarla). Raya roja: clausura (el ruido de fondo tiene que quedar por debajo).",
        ),
        TipoFiltro::Compresor { umbral, .. } => (vec![(*umbral, COLOR_UMBRAL)], "Pico que entra en el compresor. Raya azul: umbral; lo que lo pasa se comprime."),
        TipoFiltro::Limitador { umbral, .. } => (vec![(*umbral, COLOR_UMBRAL)], "Pico que entra en el limitador. Raya azul: umbral; nada sale por encima."),
        TipoFiltro::Ruido => return,
    };
    ui.label("Le llega");
    ui.horizontal(|ui| {
        barra(ui, 260.0, nivel, &marcas).on_hover_text(ayuda);
        ui.label(RichText::new(texto_db(nivel)).monospace());
    });
    ui.end_row();
}

fn nombre_dispositivo(lista: &[InfoDispositivo], id: &Option<String>, vacio: &str) -> String {
    match id {
        None => vacio.to_string(),
        Some(id) => lista.iter().find(|d| &d.id == id).map(|d| d.nombre.clone()).unwrap_or_else(|| format!("(no conectado) {id}")),
    }
}

fn elegir_dispositivo(ui: &mut egui::Ui, sal: &str, lista: &[InfoDispositivo], id: &mut Option<String>, vacio: &str) -> bool {
    let mut cambiado = false;
    egui::ComboBox::from_id_salt(sal)
        .width(ui.available_width() - 8.0)
        .selected_text(nombre_dispositivo(lista, id, vacio))
        .show_ui(ui, |ui| {
            if ui.selectable_label(id.is_none(), vacio).clicked() && id.is_some() {
                *id = None;
                cambiado = true;
            }
            for d in lista {
                let sel = id.as_deref() == Some(d.id.as_str());
                if ui.selectable_label(sel, &d.nombre).clicked() && !sel {
                    *id = Some(d.id.clone());
                    cambiado = true;
                }
            }
        });
    cambiado
}

fn deslizador_f(ui: &mut egui::Ui, texto: &str, v: &mut f32, (a, b): (f32, f32), paso: f64, sufijo: &str) -> bool {
    ui.label(texto);
    let r = ui.add(egui::Slider::new(v, a..=b).step_by(paso).suffix(sufijo).max_decimals(if paso < 1.0 { 1 } else { 0 }));
    ui.end_row();
    r.changed()
}

/// Umbral con el nombre del color de su raya en «Le llega» y una explicación al pasar el ratón.
fn deslizador_umbral(ui: &mut egui::Ui, texto: &str, color: Color32, ayuda: &str, v: &mut f32, (a, b): (f32, f32), paso: f64) -> bool {
    ui.label(RichText::new(texto).color(color)).on_hover_text(ayuda);
    let r = ui
        .add(egui::Slider::new(v, a..=b).step_by(paso).suffix(" dB").max_decimals(if paso < 1.0 { 1 } else { 0 }))
        .on_hover_text(ayuda);
    ui.end_row();
    r.changed()
}

fn deslizador_i(ui: &mut egui::Ui, texto: &str, v: &mut i32, (a, b): (i32, i32)) -> bool {
    ui.label(texto);
    let r = ui.add(egui::Slider::new(v, a..=b).suffix(" ms"));
    ui.end_row();
    r.changed()
}

/// Los tiempos de la puerta en OBS son casillas numéricas de 0 a 10 000 ms, no deslizadores.
fn casilla_ms(ui: &mut egui::Ui, texto: &str, v: &mut i32, (a, b): (i32, i32)) -> bool {
    ui.label(texto);
    let r = ui.add(egui::DragValue::new(v).range(a..=b).suffix(" ms").speed(1.0));
    ui.end_row();
    r.changed()
}

fn lectura(ui: &mut egui::Ui, tipo: &TipoFiltro, activo: bool, valor: f32) {
    if !activo {
        ui.label(RichText::new("apagado").weak());
        return;
    }
    match tipo {
        TipoFiltro::Ruido => {
            ui.label(RichText::new(format!("voz {:>3.0} %", valor * 100.0)).monospace());
        }
        TipoFiltro::Puerta { .. } => {
            let (t, c) = if valor >= 0.5 { ("abierta", Color32::from_rgb(90, 200, 110)) } else { ("cerrada", Color32::from_rgb(200, 90, 80)) };
            ui.label(RichText::new(t).color(c).monospace());
        }
        TipoFiltro::Compresor { .. } | TipoFiltro::Limitador { .. } => {
            let gr = if valor > 0.05 { valor } else { 0.0 };
            ui.label(RichText::new(format!("−{gr:>4.1} dB")).monospace()).on_hover_text("Reducción de ganancia");
        }
    }
}

/// Devuelve si hubo cambios. `mover`: -1 arriba, 1 abajo; `borrar`.
fn panel_filtro(ui: &mut egui::Ui, i: usize, n: usize, f: &mut Filtro, valor: f32, nivel: f32, mover: &mut Option<(usize, isize)>, borrar: &mut Option<usize>) -> bool {
    let mut cambio = false;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        // Primero lo de la derecha (botones y lectura) y luego, en el hueco que quede, lo de la
        // izquierda: así el tipo se acorta con «…» en vez de quedar debajo de la lectura.
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Quitar").clicked() {
                    *borrar = Some(i);
                }
                if ui.add_enabled(i + 1 < n, egui::Button::new("Bajar").small()).clicked() {
                    *mover = Some((i, 1));
                }
                if ui.add_enabled(i > 0, egui::Button::new("Subir").small()).clicked() {
                    *mover = Some((i, -1));
                }
                lectura(ui, &f.tipo, f.activo, valor);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    cambio |= ui.checkbox(&mut f.activo, "").on_hover_text("Activar o desactivar el filtro").changed();
                    cambio |= ui.add(egui::TextEdit::singleline(&mut f.nombre).desired_width(170.0)).changed();
                    // El tipo solo si el nombre no lo dice ya.
                    if f.nombre.trim() != f.tipo.nombre_tipo() {
                        ui.add(egui::Label::new(RichText::new(f.tipo.nombre_tipo()).weak()).truncate());
                    }
                });
            });
        });
        let id = ("filtro", i);
        egui::Grid::new(id).num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
            le_llega(ui, &f.tipo, nivel);
            match &mut f.tipo {
            TipoFiltro::Ruido => {
                ui.label(RichText::new("Método: RNNoise").weak());
                ui.end_row();
            }
            TipoFiltro::Puerta { umbral_cierre, umbral_apertura, ataque_ms, espera_ms, liberacion_ms } => {
                cambio |= deslizador_umbral(ui, "Umbral de clausura", COLOR_CIERRE, "Raya roja. Cuando lo que llega baja de aquí, la puerta se cierra y deja de pasar sonido. Ponlo por encima de tu ruido de fondo.", umbral_cierre, rangos::PUERTA_DB, 1.0);
                cambio |= deslizador_umbral(ui, "Umbral de apertura", COLOR_APERTURA, "Raya verde. Cuando lo que llega sube de aquí, la puerta se abre y pasa tu voz. Ponlo por debajo de tu voz más baja.", umbral_apertura, rangos::PUERTA_DB, 1.0);
                cambio |= casilla_ms(ui, "Tiempo de Ataque", ataque_ms, rangos::PUERTA_MS);
                cambio |= casilla_ms(ui, "Tiempo de espera", espera_ms, rangos::PUERTA_MS);
                cambio |= casilla_ms(ui, "Tiempo de liberación", liberacion_ms, rangos::PUERTA_MS);
            }
            TipoFiltro::Compresor { relacion, umbral, ataque_ms, liberacion_ms, ganancia_salida } => {
                cambio |= deslizador_f(ui, "Relación", relacion, rangos::COMP_RELACION, 0.5, ":1");
                cambio |= deslizador_umbral(ui, "Umbral", COLOR_UMBRAL, "Raya azul. Lo que pasa de aquí se comprime según la relación: la voz fuerte baja y queda más pareja con la normal.", umbral, rangos::COMP_UMBRAL, 0.1);
                cambio |= deslizador_i(ui, "Ataque", ataque_ms, rangos::COMP_ATAQUE);
                cambio |= deslizador_i(ui, "Liberar", liberacion_ms, rangos::COMP_LIBERACION);
                cambio |= deslizador_f(ui, "Ganancia de salida", ganancia_salida, rangos::COMP_GANANCIA, 0.1, " dB");
            }
            TipoFiltro::Limitador { umbral, liberacion_ms } => {
                cambio |= deslizador_umbral(ui, "Umbral", COLOR_UMBRAL, "Raya azul. Techo: nada sale por encima de este nivel, aunque grites.", umbral, rangos::LIM_UMBRAL, 0.1);
                cambio |= deslizador_i(ui, "Liberar", liberacion_ms, rangos::LIM_LIBERACION);
            }
            }
        });
    });
    cambio
}

impl App {
    /// Panel del asistente «Calibrar». Devuelve si cambió la configuración.
    fn panel_calibrar(&mut self, ui: &mut egui::Ui, cfg: &mut Config) -> bool {
        let Some(cal) = self.calibracion.as_mut() else { return false };
        let ahora = Instant::now();
        match &cal.fase {
            FaseCal::Silencio(t) if ahora - *t >= CAL_SILENCIO => {
                cal.silencio = self.red.lock().unwrap().registro.take().unwrap_or_default();
                cal.fase = FaseCal::PrepararRuidos(ahora);
            }
            FaseCal::PrepararRuidos(t) if ahora - *t >= CAL_PREPARAR => {
                self.red.lock().unwrap().registro = Some(Vec::new());
                cal.fase = FaseCal::Ruidos(ahora);
            }
            FaseCal::Ruidos(t) if ahora - *t >= CAL_RUIDOS => {
                cal.ruidos = self.red.lock().unwrap().registro.take().unwrap_or_default();
                cal.fase = FaseCal::Preparar(ahora);
            }
            FaseCal::Preparar(t) if ahora - *t >= CAL_PREPARAR => {
                self.red.lock().unwrap().registro = Some(Vec::new());
                cal.fase = FaseCal::Voz(ahora);
            }
            FaseCal::Voz(t) if ahora - *t >= CAL_VOZ => {
                let voz = self.red.lock().unwrap().registro.take().unwrap_or_default();
                let resultado = if cfg.activo != cal.perfil || forma(cfg) != cal.forma {
                    Err("Has cambiado de perfil o de filtros mientras se medía: repite la calibración.".into())
                } else {
                    let m = calibrar::Medidas { silencio: std::mem::take(&mut cal.silencio), ruidos: std::mem::take(&mut cal.ruidos), voz };
                    calibrar::proponer(&cfg.perfil().filtros, &m)
                };
                cal.fase = FaseCal::Resultado(resultado);
            }
            _ => {}
        }

        let mut accion = None;
        egui::Frame::group(ui.style()).fill(Color32::from_rgb(28, 38, 52)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Calibrar").strong().size(15.0));
            match &cal.fase {
                FaseCal::Intro => {
                    ui.label("Hyper Voice va a escuchar el micro en tres pasos (unos 35 segundos) y te propondrá los umbrales de la puerta y el umbral y la ganancia del compresor:");
                    ui.label("1. Silencio (5 s).   2. Los ruidos de siempre sin hablar (8 s).   3. Tu voz (10 s).");
                    ui.label("No cambia nada hasta que lo aceptes, y mientras tanto la voz sigue saliendo como siempre.");
                    ui.label(RichText::new("Ponte como cuando juegas o hablas: a tu distancia del micro y con el PC, los ventiladores y lo demás como siempre.").weak());
                    ui.horizontal(|ui| {
                        if ui.button("Empezar").clicked() {
                            accion = Some(AccionCal::Empezar);
                        }
                        if ui.button("Cancelar").clicked() {
                            accion = Some(AccionCal::Cancelar);
                        }
                    });
                }
                FaseCal::Silencio(t) => {
                    ui.label(RichText::new("Paso 1 de 3: silencio. No hables, no teclees y no muevas el micro.").strong());
                    progreso(ui, *t, CAL_SILENCIO, "Midiendo el ruido de fondo…");
                    if ui.button("Cancelar").clicked() {
                        accion = Some(AccionCal::Cancelar);
                    }
                }
                FaseCal::PrepararRuidos(t) => {
                    ui.label(RichText::new("Paso 2 de 3: ahora, sin hablar, haz durante 8 segundos los ruidos que haces normalmente con el micro abierto.").strong());
                    ui.label("Teclea, haz clic, usa el mechero, deja el vaso en la mesa, mueve la silla… Así la puerta aprende a dejarlos fuera.");
                    progreso(ui, *t, CAL_PREPARAR, "Empieza en");
                    if ui.button("Cancelar").clicked() {
                        accion = Some(AccionCal::Cancelar);
                    }
                }
                FaseCal::Ruidos(t) => {
                    ui.label(RichText::new("Haz ruidos ahora, sin hablar…").strong().color(COLOR_CIERRE));
                    progreso(ui, *t, CAL_RUIDOS, "Midiendo los ruidos…");
                    if ui.button("Cancelar").clicked() {
                        accion = Some(AccionCal::Cancelar);
                    }
                }
                FaseCal::Preparar(t) => {
                    ui.label(RichText::new("Paso 3 de 3: ahora habla 10 segundos con tu volumen normal, como en una partida.").strong());
                    ui.label("Puedes leer cualquier texto en voz alta o contar del uno al treinta. Alguna frase más fuerte, como cuando te emocionas, ayuda.");
                    progreso(ui, *t, CAL_PREPARAR, "Empieza en");
                    if ui.button("Cancelar").clicked() {
                        accion = Some(AccionCal::Cancelar);
                    }
                }
                FaseCal::Voz(t) => {
                    ui.label(RichText::new("Habla ahora…").strong().color(COLOR_APERTURA));
                    progreso(ui, *t, CAL_VOZ, "Midiendo tu voz…");
                    if ui.button("Cancelar").clicked() {
                        accion = Some(AccionCal::Cancelar);
                    }
                }
                FaseCal::Resultado(Ok(p)) => {
                    ui.label(RichText::new(&p.resumen).weak());
                    if p.textos.is_empty() {
                        ui.label("Tus ajustes ya encajan con lo medido: no hace falta cambiar nada.");
                    } else {
                        ui.label("Propuesta:");
                        for t in &p.textos {
                            ui.label(format!("• {t}"));
                        }
                    }
                    for a in &p.avisos {
                        ui.colored_label(Color32::from_rgb(230, 160, 70), a);
                    }
                    ui.label(RichText::new("Es un punto de partida: después afínalo de oído con «Escucharme».").weak());
                    ui.horizontal(|ui| {
                        if !p.cambios.is_empty() && ui.button("Aplicar").clicked() {
                            accion = Some(AccionCal::Aplicar);
                        }
                        if ui.button("Repetir").clicked() {
                            accion = Some(AccionCal::Repetir);
                        }
                        if ui.button(if p.cambios.is_empty() { "Cerrar" } else { "Descartar" }).clicked() {
                            accion = Some(AccionCal::Cancelar);
                        }
                    });
                }
                FaseCal::Resultado(Err(e)) => {
                    ui.colored_label(Color32::from_rgb(230, 120, 90), e);
                    ui.horizontal(|ui| {
                        if ui.button("Repetir").clicked() {
                            accion = Some(AccionCal::Repetir);
                        }
                        if ui.button("Cerrar").clicked() {
                            accion = Some(AccionCal::Cancelar);
                        }
                    });
                }
            }
        });
        if matches!(cal.fase, FaseCal::Silencio(_) | FaseCal::PrepararRuidos(_) | FaseCal::Ruidos(_) | FaseCal::Preparar(_) | FaseCal::Voz(_)) {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }

        let mut cambio = false;
        match accion {
            Some(AccionCal::Empezar) => {
                self.red.lock().unwrap().registro = Some(Vec::new());
                cal.fase = FaseCal::Silencio(Instant::now());
            }
            Some(AccionCal::Repetir) => {
                self.red.lock().unwrap().registro = None;
                *cal = Calibracion { fase: FaseCal::Intro, perfil: cfg.activo, forma: forma(cfg), silencio: Vec::new(), ruidos: Vec::new() };
            }
            Some(AccionCal::Aplicar) => {
                if let FaseCal::Resultado(Ok(p)) = &cal.fase {
                    if cfg.activo == cal.perfil && forma(cfg) == cal.forma {
                        for (i, t) in &p.cambios {
                            cfg.perfil_mut().filtros[*i].tipo = t.clone();
                        }
                        cambio = true;
                    }
                }
                self.calibracion = None;
            }
            Some(AccionCal::Cancelar) => {
                self.red.lock().unwrap().registro = None;
                self.calibracion = None;
            }
            None => {}
        }
        cambio
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Datos de los hilos de red.
        let (estado, conectado, mensaje) = {
            let mut r = self.red.lock().unwrap();
            // Medidores con caída suave, como los de OBS.
            let caer = |viejo: f32, nuevo: f32| nuevo.max(viejo * 0.85);
            self.medidores.0 = caer(self.medidores.0, r.entrada);
            self.medidores.1 = caer(self.medidores.1, r.salida);
            self.medidores.2.resize(r.filtros.len(), 0.0);
            for (m, n) in self.medidores.2.iter_mut().zip(&r.filtros) {
                *m = caer(*m, *n);
            }
            self.niveles.resize(r.niveles.len(), 0.0);
            for (m, n) in self.niveles.iter_mut().zip(&r.niveles) {
                *m = caer(*m, *n);
            }
            r.niveles.iter_mut().for_each(|x| *x = 0.0);
            r.entrada = 0.0;
            r.salida = 0.0;
            r.filtros.iter_mut().for_each(|x| *x = 0.0);
            (r.estado.clone(), r.conectado, r.mensaje.clone())
        };
        if let Some(e) = &estado {
            // Lo que llega del programa manda, salvo mientras se está editando aquí.
            let editando = self.sucio || self.ultima_edicion.elapsed() < Duration::from_millis(800) || ctx.input(|i| i.pointer.any_down());
            if e.version != self.version && !editando {
                self.version = e.version;
                if let Some(c) = &e.config {
                    if self.cfg.as_ref() != Some(c) {
                        self.atajo_silencio = c.atajos.silencio.clone();
                        self.atajo_escucha = c.atajos.escucha.clone();
                        self.atajo_perfil = c.atajos.perfil.clone();
                        self.cfg = Some(c.clone());
                    }
                }
            }
        }

        egui::CentralPanel::default().show(ui, |ui| {
            ui.spacing_mut().slider_width = 260.0;
            if !conectado || self.cfg.is_none() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.heading("El programa de la bandeja no está en marcha");
                    ui.add_space(12.0);
                    if ui.button("Arrancarlo").clicked() {
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe).spawn();
                        }
                    }
                });
                ctx.request_repaint_after(Duration::from_millis(500));
                return;
            }
            let (entradas, salidas) = self.dispositivos.lock().unwrap().clone();
            let disp = estado.as_ref().map(|e| e.dispositivos.clone()).unwrap_or(Value::Null);
            let error_atajos = estado.as_ref().and_then(|e| e.error_atajos.clone());
            let mut cfg = self.cfg.clone().unwrap();
            let mut cambio = false;

            // Cabecera: silencio y medidores.
            ui.horizontal(|ui| {
                let (texto, color) = if cfg.silenciado {
                    ("SILENCIADO", Color32::from_rgb(200, 50, 50))
                } else {
                    ("Micro activo", Color32::from_rgb(40, 140, 80))
                };
                if ui.add(egui::Button::new(RichText::new(texto).strong().size(16.0).color(Color32::WHITE)).fill(color).min_size(egui::vec2(170.0, 30.0))).clicked() {
                    cfg.silenciado = !cfg.silenciado;
                    cambio = true;
                }
                ui.vertical(|ui| {
                    medidor(ui, "Entrada", self.medidores.0);
                    medidor(ui, "Salida", self.medidores.1);
                });
            });
            for (k, que) in [("error_entrada", "Micro"), ("error_salida", "Salida"), ("error_escucha", "Escucha")] {
                if let Some(t) = disp[k].as_str() {
                    ui.colored_label(Color32::from_rgb(230, 120, 90), format!("{que}: {t}"));
                    if k == "error_salida" && crate::audio::falta_cable(Some(t)) {
                        ui.label("Hyper Voice manda la voz a «CABLE Input» y los programas (TeamSpeak, Discord, OBS…) la recogen en «CABLE Output», que hace de micro. Sin VB-CABLE la voz no llega a ningún sitio.");
                        if ui.button("Descargar VB-CABLE").clicked() {
                            let _ = std::process::Command::new("explorer").arg(crate::audio::WEB_CABLE).spawn();
                        }
                        ui.label(RichText::new("Instalar VBCABLE_Setup_x64.exe como administrador y reiniciar el PC.").weak());
                    }
                }
            }
            ui.separator();

            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                egui::CollapsingHeader::new(RichText::new("Perfil").strong()).default_open(true).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let actual = cfg.perfil().nombre.clone();
                        egui::ComboBox::from_id_salt("perfil").width(220.0).selected_text(actual).show_ui(ui, |ui| {
                            for i in 0..cfg.perfiles.len() {
                                let nombre = cfg.perfiles[i].nombre.clone();
                                if ui.selectable_label(i == cfg.activo, nombre).clicked() && i != cfg.activo {
                                    cfg.activo = i;
                                    self.medidores.2.clear();
                    self.niveles.clear();
                                    cambio = true;
                                }
                            }
                        });
                        if ui.add_enabled(cfg.perfiles.len() < MAX_PERFILES, egui::Button::new("Nuevo")).on_hover_text("Copia del perfil actual, para otro micro").clicked() {
                            let mut nuevo = cfg.perfil().clone();
                            nuevo.nombre = format!("Perfil {}", cfg.perfiles.len() + 1);
                            nuevo.entrada = None;
                            cfg.perfiles.push(nuevo);
                            cfg.activo = cfg.perfiles.len() - 1;
                            self.medidores.2.clear();
                    self.niveles.clear();
                            cambio = true;
                        }
                        let a = cfg.activo;
                        if ui.add_enabled(a > 0, egui::Button::new("Subir")).on_hover_text("Más prioridad al cambiar solo").clicked() {
                            cfg.perfiles.swap(a, a - 1);
                            cfg.activo = a - 1;
                            cambio = true;
                        }
                        if ui.add_enabled(a + 1 < cfg.perfiles.len(), egui::Button::new("Bajar")).clicked() {
                            cfg.perfiles.swap(a, a + 1);
                            cfg.activo = a + 1;
                            cambio = true;
                        }
                        if self.confirmar_borrar {
                            ui.label("¿Borrar?");
                            if ui.button("Sí").clicked() {
                                cfg.perfiles.remove(a);
                                cfg.activo = a.saturating_sub(1);
                                self.medidores.2.clear();
                    self.niveles.clear();
                                self.confirmar_borrar = false;
                                cambio = true;
                            }
                            if ui.button("No").clicked() {
                                self.confirmar_borrar = false;
                            }
                        } else if ui.add_enabled(cfg.perfiles.len() > 1, egui::Button::new("Borrar")).clicked() {
                            self.confirmar_borrar = true;
                        }
                    });
                    egui::Grid::new("perfil_datos").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        let p = cfg.perfil_mut();
                        ui.label("Nombre");
                        cambio |= ui.add(egui::TextEdit::singleline(&mut p.nombre).desired_width(220.0)).changed();
                        ui.end_row();
                        ui.label("Micro");
                        cambio |= elegir_dispositivo(ui, "entrada", &entradas, &mut p.entrada, "Predeterminado de Windows");
                        ui.end_row();
                        ui.label("Canales");
                        egui::ComboBox::from_id_salt("canales")
                            .selected_text(match p.canales {
                                Canales::MonoObs => "Mono (media de canales, como OBS)",
                                Canales::Entrada1 => "Solo la entrada 1",
                                Canales::Entrada2 => "Solo la entrada 2",
                            })
                            .show_ui(ui, |ui| {
                                cambio |= ui.selectable_value(&mut p.canales, Canales::MonoObs, "Mono (media de canales, como OBS)").changed();
                                cambio |= ui.selectable_value(&mut p.canales, Canales::Entrada1, "Solo la entrada 1 (+6 dB respecto a OBS si la 2 está vacía)").changed();
                                cambio |= ui.selectable_value(&mut p.canales, Canales::Entrada2, "Solo la entrada 2").changed();
                            });
                        ui.end_row();
                    });
                    cambio |= ui
                        .checkbox(&mut cfg.automatico, "Cambiar solo según el micro conectado")
                        .on_hover_text("Al conectar un micro con perfil se pasa a ese perfil; si se desconecta el del perfil activo, al primero de la lista cuyo micro esté conectado («Predeterminado de Windows» siempre lo está).")
                        .changed();
                    if let Some(n) = disp["entrada"].as_str() {
                        ui.label(RichText::new(format!("Abierto: {n}")).weak());
                    }
                });

                egui::CollapsingHeader::new(RichText::new("Salida").strong()).default_open(true).show(ui, |ui| {
                    egui::Grid::new("disp").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        ui.label("Mandar a");
                        cambio |= elegir_dispositivo(ui, "salida", &salidas, &mut cfg.salida, &format!("{NOMBRE_CABLE} (automático)"));
                        ui.end_row();
                    });
                    ui.horizontal(|ui| {
                        if ui.small_button("Actualizar lista de dispositivos").clicked() {
                            let _ = self.ordenes.send(Orden::Dispositivos);
                        }
                    });
                    ui.label(RichText::new("Dispositivo de entrada para aplicaciones: CABLE Output").weak());
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Filtros de «{}»", cfg.perfil().nombre)).strong().size(15.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Importar de OBS").on_hover_text("Copia el micro y los filtros de «Mic/Aux» de la colección de escenas activa de OBS a este perfil").clicked() {
                            let _ = self.ordenes.send(Orden::Importar);
                        }
                        if ui
                            .add_enabled(self.calibracion.is_none(), egui::Button::new("Calibrar"))
                            .on_hover_text("Mide tu ruido de fondo y tu voz y propone los umbrales de la puerta y el umbral y la ganancia del compresor")
                            .clicked()
                        {
                            self.calibracion = Some(Calibracion { fase: FaseCal::Intro, perfil: cfg.activo, forma: forma(&cfg), silencio: Vec::new(), ruidos: Vec::new() });
                        }
                        ui.add_enabled_ui(cfg.perfil().filtros.len() < MAX_FILTROS, |ui| {
                            ui.menu_button("Añadir filtro", |ui| {
                                for (clave, texto) in [("ruido", "Eliminación de ruido"), ("puerta", "Puerta anti-ruidos"), ("compresor", "Compresor"), ("limitador", "Limitador")] {
                                    if ui.button(texto).clicked() {
                                        if let Some(t) = TipoFiltro::por_defecto(clave) {
                                            cfg.perfil_mut().filtros.push(Filtro { nombre: texto.into(), activo: true, tipo: t });
                                            cambio = true;
                                        }
                                        ui.close();
                                    }
                                }
                            });
                        });
                    });
                });
                cambio |= self.panel_calibrar(ui, &mut cfg);
                let filtros = &mut cfg.perfil_mut().filtros;
                let n = filtros.len();
                let mut mover = None;
                let mut borrar = None;
                for i in 0..n {
                    let valor = self.medidores.2.get(i).copied().unwrap_or(0.0);
                    let nivel = self.niveles.get(i).copied().unwrap_or(0.0);
                    cambio |= panel_filtro(ui, i, n, &mut filtros[i], valor, nivel, &mut mover, &mut borrar);
                }
                if let Some((i, d)) = mover {
                    let j = (i as isize + d) as usize;
                    filtros.swap(i, j);
                    self.medidores.2.clear();
                    self.niveles.clear();
                    cambio = true;
                }
                if let Some(i) = borrar {
                    filtros.remove(i);
                    self.medidores.2.clear();
                    self.niveles.clear();
                    cambio = true;
                }
                if n == 0 {
                    ui.label(RichText::new("Sin filtros: la voz pasa tal cual.").weak());
                }

                ui.add_space(6.0);
                egui::CollapsingHeader::new(RichText::new("Escucharme").strong()).default_open(cfg.escucha.activa).show(ui, |ui| {
                    cambio |= ui.checkbox(&mut cfg.escucha.activa, "Oír mi voz con los filtros").changed();
                    egui::Grid::new("escucha").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        ui.label("Por");
                        cambio |= elegir_dispositivo(ui, "escucha", &salidas, &mut cfg.escucha.dispositivo, "Salida predeterminada de Windows");
                        ui.end_row();
                        cambio |= deslizador_f(ui, "Volumen", &mut cfg.escucha.volumen_db, rangos::ESCUCHA_DB, 0.5, " dB");
                    });
                });

                egui::CollapsingHeader::new(RichText::new("Atajos y Stream Deck").strong()).show(ui, |ui| {
                    egui::Grid::new("atajos").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        ui.label("Silenciar");
                        let r1 = ui.add(egui::TextEdit::singleline(&mut self.atajo_silencio).hint_text("p. ej. Ctrl+Alt+M").desired_width(160.0));
                        ui.end_row();
                        ui.label("Escucharme");
                        let r2 = ui.add(egui::TextEdit::singleline(&mut self.atajo_escucha).hint_text("vacío = sin atajo").desired_width(160.0));
                        ui.end_row();
                        ui.label("Siguiente perfil");
                        let r3 = ui.add(egui::TextEdit::singleline(&mut self.atajo_perfil).hint_text("vacío = sin atajo").desired_width(160.0));
                        ui.end_row();
                        if (r1.lost_focus() || r2.lost_focus() || r3.lost_focus())
                            && (cfg.atajos.silencio != self.atajo_silencio
                                || cfg.atajos.escucha != self.atajo_escucha
                                || cfg.atajos.perfil != self.atajo_perfil)
                        {
                            cfg.atajos.silencio = self.atajo_silencio.trim().to_string();
                            cfg.atajos.escucha = self.atajo_escucha.trim().to_string();
                            cfg.atajos.perfil = self.atajo_perfil.trim().to_string();
                            cambio = true;
                        }
                    });
                    if let Some(e) = &error_atajos {
                        ui.colored_label(Color32::from_rgb(230, 120, 90), e);
                    }
                    ui.label(RichText::new("Teclas: Ctrl, Alt, Shift, Win + letra, número o F1…F24. Se aplica al salir del campo.").weak());
                    ui.label(RichText::new(format!("Stream Deck: plugin «Hyper Voice» (silencio, escucha, perfil y cada filtro). API: http://127.0.0.1:{PUERTO}/api/estado")).weak());
                });

                ui.add_space(6.0);
                if ui.checkbox(&mut self.arranque, "Arrancar con Windows").changed() {
                    if let Err(e) = inicio::poner(self.arranque) {
                        self.red.lock().unwrap().mensaje = Some((true, format!("Arrancar con Windows: {e}")));
                    }
                    self.arranque = inicio::activo();
                }
                if let Some((error, texto)) = &mensaje {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let c = if *error { Color32::from_rgb(230, 120, 90) } else { Color32::from_rgb(140, 200, 150) };
                        ui.colored_label(c, texto);
                        if ui.small_button("Cerrar").clicked() {
                            self.red.lock().unwrap().mensaje = None;
                        }
                    });
                }
            });

            if cambio {
                self.cfg = Some(cfg);
                self.sucio = true;
                self.ultima_edicion = Instant::now();
            }
        });

        // Envío con un máximo de unas 12 veces por segundo mientras se arrastra un control.
        if self.sucio && self.ultimo_envio.elapsed() >= Duration::from_millis(80) {
            if let Some(c) = &self.cfg {
                let _ = self.ordenes.send(Orden::Config(c.clone()));
            }
            self.sucio = false;
            self.ultimo_envio = Instant::now();
        }
        if self.sucio {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}
