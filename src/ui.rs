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
use std::collections::VecDeque;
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
            .with_inner_size([1440.0, 820.0])
            .with_min_inner_size([960.0, 600.0])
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
    /// Probabilidad de voz reciente de cada filtro (gráfica de RNNoise).
    historial: Vec<VecDeque<f32>>,
    ultimo_historial: Instant,
    ver_atajos: bool,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        aplicar_tema(ctx);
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
            historial: Vec::new(),
            ultimo_historial: Instant::now(),
            ver_atajos: false,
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

const ACENTO: Color32 = Color32::from_rgb(80, 223, 165);
const ACENTO_SUAVE: Color32 = Color32::from_rgb(20, 46, 38);
const ROJO: Color32 = Color32::from_rgb(243, 110, 120);
const FONDO: Color32 = Color32::from_rgb(16, 21, 29);
const TARJETA: Color32 = Color32::from_rgb(23, 29, 38);
const BORDE: Color32 = Color32::from_rgb(42, 50, 62);
const HUECO: Color32 = Color32::from_rgb(12, 17, 25);
const TEXTO_SUAVE: Color32 = Color32::from_rgb(147, 158, 176);
const ERROR: Color32 = Color32::from_rgb(230, 120, 90);

const COLOR_CIERRE: Color32 = Color32::from_rgb(235, 95, 80);
const COLOR_APERTURA: Color32 = Color32::from_rgb(90, 210, 120);
const COLOR_UMBRAL: Color32 = Color32::from_rgb(120, 170, 255);

fn aplicar_tema(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = FONDO;
    v.window_fill = TARJETA;
    v.window_stroke = egui::Stroke::new(1.0, BORDE);
    v.extreme_bg_color = HUECO;
    v.faint_bg_color = Color32::from_rgb(20, 26, 35);
    v.selection.bg_fill = Color32::from_rgb(38, 120, 92);
    v.selection.stroke = egui::Stroke::new(1.0, ACENTO);
    v.slider_trailing_fill = true;
    let radio = egui::CornerRadius::same(6);
    for (w, fondo) in [
        (&mut v.widgets.inactive, Color32::from_rgb(32, 38, 49)),
        (&mut v.widgets.hovered, Color32::from_rgb(48, 58, 73)),
        (&mut v.widgets.active, Color32::from_rgb(56, 68, 86)),
        (&mut v.widgets.open, Color32::from_rgb(40, 48, 61)),
    ] {
        w.weak_bg_fill = fondo;
        w.bg_fill = fondo;
        w.corner_radius = radio;
    }
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(48, 54, 66));
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, BORDE);
    v.widgets.noninteractive.corner_radius = radio;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 24.0;
    });
}

fn a_db(v: f32) -> f32 {
    if v > 0.0 { 20.0 * v.log10() } else { f32::NEG_INFINITY }
}

fn texto_db(nivel: f32) -> String {
    if nivel > 0.0 && a_db(nivel) > -60.0 { format!("{:.1} dB", a_db(nivel)) } else { "-inf".into() }
}

/// Barra de nivel de −60 a 0 dBFS con los colores de OBS (verde, amarillo desde −20, rojo desde
/// −9) y, encima, rayas en los dB de `marcas`.
fn barra(ui: &mut egui::Ui, ancho: f32, nivel: f32, marcas: &[(f32, Color32)]) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ancho, 12.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, Color32::from_rgb(44, 52, 64));
    let db = a_db(nivel).max(-60.0);
    let x = |d: f32| rect.left() + rect.width() * ((d + 60.0) / 60.0).clamp(0.0, 1.0);
    let tramos = [(-60.0, -20.0, Color32::from_rgb(60, 190, 130)), (-20.0, -9.0, Color32::from_rgb(242, 206, 103)), (-9.0, 0.0, Color32::from_rgb(255, 112, 124))];
    for (a, b, c) in tramos {
        if db > a {
            let r = egui::Rect::from_min_max(egui::pos2(x(a), rect.top()), egui::pos2(x(db.min(b)), rect.bottom()));
            p.rect_filled(r, 0.0, c);
        }
    }
    for marca in [-50.0, -40.0, -30.0, -20.0, -10.0] {
        p.line_segment([egui::pos2(x(marca), rect.bottom() - 3.0), egui::pos2(x(marca), rect.bottom())], (1.0, Color32::from_gray(20)));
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

fn medidor(ui: &mut egui::Ui, etiqueta: &str, nivel: f32) {
    ui.horizontal(|ui| {
        ui.add_sized([52.0, 16.0], egui::Label::new(RichText::new(etiqueta).color(TEXTO_SUAVE)));
        let ancho = (ui.available_width() - 76.0).max(60.0);
        barra(ui, ancho, nivel, &[]);
        ui.add_sized([68.0, 16.0], egui::Label::new(RichText::new(texto_db(nivel)).monospace()));
    });
}

/// Interruptor de encendido, como el de los filtros del diseño.
fn interruptor(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(32.0, 18.0), egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let fondo = if *on { ACENTO } else { Color32::from_rgb(65, 73, 88) };
    let p = ui.painter();
    p.rect_filled(rect, 9.0, fondo);
    let x = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, t);
    p.circle_filled(egui::pos2(x, rect.center().y), 6.0, if *on { Color32::from_rgb(16, 24, 26) } else { Color32::from_rgb(201, 209, 222) });
    resp
}

/// Etiqueta pequeña con fondo, como «3 de 4 activos».
fn pastilla(ui: &mut egui::Ui, texto: &str) {
    egui::Frame::new().fill(ACENTO_SUAVE).corner_radius(5).inner_margin(egui::Margin::symmetric(7, 3)).show(ui, |ui| {
        ui.label(RichText::new(texto).color(ACENTO).size(11.5));
    });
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
        .width(ui.available_width() - 4.0)
        .truncate()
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

/// Nombre de un ajuste en una columna fija, para que los deslizadores queden alineados.
fn nombre_ajuste(ui: &mut egui::Ui, texto: RichText, ancho: f32) -> egui::Response {
    ui.allocate_ui_with_layout(egui::vec2(ancho, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_width(ancho);
        ui.add(egui::Label::new(texto).truncate())
    })
    .inner
}

/// Un ajuste en una fila: nombre, deslizador y valor editable.
fn ajuste_f(ui: &mut egui::Ui, texto: RichText, ayuda: Option<&str>, v: &mut f32, (a, b): (f32, f32), paso: f64, sufijo: &str) -> bool {
    let mut c = false;
    let decimales = if paso < 1.0 { 1 } else { 0 };
    ui.horizontal(|ui| {
        let total = ui.available_width();
        let r = nombre_ajuste(ui, texto, (total * 0.46).min(140.0));
        if let Some(t) = ayuda {
            r.on_hover_text(t);
        }
        ui.spacing_mut().slider_width = (ui.available_width() - 82.0).max(40.0);
        let r = ui.add(egui::Slider::new(v, a..=b).step_by(paso).show_value(false));
        let r = match ayuda {
            Some(t) => r.on_hover_text(t),
            None => r,
        };
        c |= r.changed();
        c |= ui.add_sized([72.0, 22.0], egui::DragValue::new(v).range(a..=b).speed(paso).suffix(sufijo).max_decimals(decimales)).changed();
    });
    c
}

/// `deslizador`: los tiempos de la puerta en OBS son solo casillas numéricas (0 a 10 000 ms).
fn ajuste_ms(ui: &mut egui::Ui, texto: &str, v: &mut i32, (a, b): (i32, i32), deslizador: bool) -> bool {
    let mut c = false;
    ui.horizontal(|ui| {
        let total = ui.available_width();
        nombre_ajuste(ui, RichText::new(texto), (total * 0.46).min(140.0));
        if deslizador {
            ui.spacing_mut().slider_width = (ui.available_width() - 82.0).max(40.0);
            c |= ui.add(egui::Slider::new(v, a..=b).show_value(false)).changed();
        } else {
            ui.add_space((ui.available_width() - 80.0).max(0.0));
        }
        c |= ui.add_sized([72.0, 22.0], egui::DragValue::new(v).range(a..=b).suffix(" ms").speed(1.0)).changed();
    });
    c
}

/// Lo que el filtro está haciendo ahora mismo, para el pie de su gráfica.
fn lectura_texto(tipo: &TipoFiltro, activo: bool, valor: f32) -> (String, Color32) {
    if !activo {
        return ("apagado".into(), TEXTO_SUAVE);
    }
    match tipo {
        TipoFiltro::Ruido => (format!("voz {:.0} %", valor * 100.0), ACENTO),
        TipoFiltro::Puerta { .. } => {
            if valor >= 0.5 {
                ("abierta".into(), COLOR_APERTURA)
            } else {
                ("cerrada".into(), COLOR_CIERRE)
            }
        }
        TipoFiltro::Compresor { .. } | TipoFiltro::Limitador { .. } => {
            let gr = if valor > 0.05 { valor } else { 0.0 };
            (format!("reduce {gr:.1} dB"), ACENTO)
        }
    }
}

/// Gráfica de cada filtro con lo que está pasando de verdad:
/// - eliminación de ruido: historial de la probabilidad de voz de RNNoise;
/// - puerta, compresor y limitador: curva de entrada y salida (−60 a 0 dB) con sus umbrales y
///   un punto en tu nivel actual.
fn grafica(ui: &mut egui::Ui, ancho: f32, tipo: &TipoFiltro, activo: bool, valor: f32, nivel: f32, historial: &VecDeque<f32>) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ancho, 104.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 6.0, HUECO);
    let x = |d: f32| rect.left() + 6.0 + (rect.width() - 12.0) * ((d + 60.0) / 60.0).clamp(0.0, 1.0);
    let y = |d: f32| rect.bottom() - 6.0 - (rect.height() - 12.0) * ((d + 60.0) / 60.0).clamp(0.0, 1.0);
    let rejilla = Color32::from_rgb(34, 42, 55);
    for d in [-50.0, -40.0, -30.0, -20.0, -10.0] {
        p.line_segment([egui::pos2(x(d), rect.top()), egui::pos2(x(d), rect.bottom())], (0.7, rejilla));
        p.line_segment([egui::pos2(rect.left(), y(d)), egui::pos2(rect.right(), y(d))], (0.7, rejilla));
    }
    let color = if activo { ACENTO } else { TEXTO_SUAVE };
    let discontinua = |a: egui::Pos2, b: egui::Pos2, c: Color32| {
        p.extend(egui::Shape::dashed_line(&[a, b], egui::Stroke::new(1.2, c), 4.0, 3.0));
    };
    let db = a_db(nivel);
    let punto = |ui_p: &egui::Painter, entrada: f32, salida: f32| {
        if entrada > -60.0 {
            let c = egui::pos2(x(entrada), y(salida.max(-60.0)));
            ui_p.circle_filled(c, 5.0, Color32::from_rgba_unmultiplied(80, 223, 165, 60));
            ui_p.circle_filled(c, 3.5, Color32::WHITE);
        }
    };
    let ayuda = match tipo {
        TipoFiltro::Ruido => {
            let n = historial.len().max(1);
            let paso = (rect.width() - 12.0) / 90.0;
            for (k, v) in historial.iter().enumerate() {
                let h = (rect.height() - 14.0) * v.clamp(0.0, 1.0) + 2.0;
                let cx = rect.right() - 6.0 - (n - 1 - k) as f32 * paso;
                let r = egui::Rect::from_center_size(egui::pos2(cx, rect.center().y), egui::vec2((paso - 1.0).max(1.0), h));
                p.rect_filled(r, 1.0, color.gamma_multiply(0.35 + 0.65 * v.clamp(0.0, 1.0)));
            }
            "Probabilidad de que lo que entra sea voz, según RNNoise, en los últimos segundos."
        }
        TipoFiltro::Puerta { umbral_cierre, umbral_apertura, .. } => {
            let (c, a) = (*umbral_cierre, *umbral_apertura);
            let franja = egui::Rect::from_min_max(egui::pos2(x(c.min(a)), rect.top()), egui::pos2(x(c.max(a)), rect.bottom()));
            p.rect_filled(franja, 0.0, Color32::from_rgba_unmultiplied(80, 223, 165, 18));
            p.line(vec![egui::pos2(x(-60.0), y(-60.0)), egui::pos2(x(a), y(-60.0)), egui::pos2(x(a), y(a)), egui::pos2(x(0.0), y(0.0))], egui::Stroke::new(2.2, color));
            discontinua(egui::pos2(x(c), rect.top()), egui::pos2(x(c), rect.bottom()), COLOR_CIERRE);
            discontinua(egui::pos2(x(a), rect.top()), egui::pos2(x(a), rect.bottom()), COLOR_APERTURA);
            if activo {
                punto(&p, db, if valor >= 0.5 { db } else { -60.0 });
            }
            "Curva de la puerta: por debajo de la apertura (verde) no sale nada; por encima, la voz pasa tal cual. Una vez abierta, no se cierra hasta bajar de la clausura (roja). El punto es lo que le llega ahora."
        }
        TipoFiltro::Compresor { .. } | TipoFiltro::Limitador { .. } => {
            let (r, t, limitador) = match tipo {
                TipoFiltro::Compresor { relacion, umbral, .. } => (relacion.max(1.0), *umbral, false),
                TipoFiltro::Limitador { umbral, .. } => (f32::INFINITY, *umbral, true),
                _ => unreachable!(),
            };
            let curva = |e: f32| if e <= t { e } else { t + (e - t) / r };
            discontinua(egui::pos2(x(-60.0), y(-60.0)), egui::pos2(x(0.0), y(0.0)), Color32::from_rgb(80, 96, 119));
            p.line(vec![egui::pos2(x(-60.0), y(-60.0)), egui::pos2(x(t), y(t)), egui::pos2(x(0.0), y(curva(0.0)))], egui::Stroke::new(2.2, color));
            discontinua(egui::pos2(x(t), rect.top()), egui::pos2(x(t), rect.bottom()), COLOR_UMBRAL);
            if activo {
                punto(&p, db, curva(db));
            }
            if limitador {
                "Curva del limitador: lo que pasa del umbral (azul) se queda en él. El punto es lo que le llega ahora."
            } else {
                "Curva del compresor: lo que pasa del umbral (azul) se reduce según la relación (la diagonal discontinua sería sin comprimir). No incluye la ganancia de salida. El punto es lo que le llega ahora."
            }
        }
    };
    let (t, c) = lectura_texto(tipo, activo, valor);
    let galley = ui.painter().layout_no_wrap(t, egui::FontId::monospace(11.5), c);
    let pos = egui::pos2(rect.right() - galley.size().x - 9.0, rect.bottom() - galley.size().y - 7.0);
    p.rect_filled(egui::Rect::from_min_size(pos - egui::vec2(4.0, 2.0), galley.size() + egui::vec2(8.0, 4.0)), 3.0, Color32::from_rgba_unmultiplied(12, 17, 25, 220));
    p.galley(pos, galley, c);
    resp.on_hover_text(ayuda);
}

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
    ui.horizontal(|ui| {
        ui.label(RichText::new("Le llega").color(TEXTO_SUAVE));
        let ancho = (ui.available_width() - 64.0).max(40.0);
        barra(ui, ancho, nivel, &marcas).on_hover_text(ayuda);
        ui.label(RichText::new(texto_db(nivel)).monospace().size(11.5));
    });
    ui.add_space(4.0);
}

/// Ajustes del filtro con los nombres de OBS.
fn ajustes_filtro(ui: &mut egui::Ui, tipo: &mut TipoFiltro) -> bool {
    let mut cambio = false;
    match tipo {
        TipoFiltro::Ruido => {
            ui.label(RichText::new("Método: RNNoise").color(TEXTO_SUAVE));
            ui.label(RichText::new("Quita el ruido de fondo antes que los demás filtros.").color(TEXTO_SUAVE).size(12.0));
        }
        TipoFiltro::Puerta { umbral_cierre, umbral_apertura, ataque_ms, espera_ms, liberacion_ms } => {
            cambio |= ajuste_f(
                ui,
                RichText::new("Umbral de clausura").color(COLOR_CIERRE),
                Some("Raya roja. Cuando lo que llega baja de aquí, la puerta se cierra y deja de pasar sonido. Ponlo por encima de tu ruido de fondo."),
                umbral_cierre,
                rangos::PUERTA_DB,
                1.0,
                " dB",
            );
            cambio |= ajuste_f(
                ui,
                RichText::new("Umbral de apertura").color(COLOR_APERTURA),
                Some("Raya verde. Cuando lo que llega sube de aquí, la puerta se abre y pasa tu voz. Ponlo por debajo de tu voz más baja."),
                umbral_apertura,
                rangos::PUERTA_DB,
                1.0,
                " dB",
            );
            cambio |= ajuste_ms(ui, "Tiempo de Ataque", ataque_ms, rangos::PUERTA_MS, false);
            cambio |= ajuste_ms(ui, "Tiempo de espera", espera_ms, rangos::PUERTA_MS, false);
            cambio |= ajuste_ms(ui, "Tiempo de liberación", liberacion_ms, rangos::PUERTA_MS, false);
        }
        TipoFiltro::Compresor { relacion, umbral, ataque_ms, liberacion_ms, ganancia_salida } => {
            cambio |= ajuste_f(ui, RichText::new("Relación"), None, relacion, rangos::COMP_RELACION, 0.5, ":1");
            cambio |= ajuste_f(
                ui,
                RichText::new("Umbral").color(COLOR_UMBRAL),
                Some("Raya azul. Lo que pasa de aquí se comprime según la relación: la voz fuerte baja y queda más pareja con la normal."),
                umbral,
                rangos::COMP_UMBRAL,
                0.1,
                " dB",
            );
            cambio |= ajuste_ms(ui, "Ataque", ataque_ms, rangos::COMP_ATAQUE, true);
            cambio |= ajuste_ms(ui, "Liberar", liberacion_ms, rangos::COMP_LIBERACION, true);
            cambio |= ajuste_f(ui, RichText::new("Ganancia de salida"), None, ganancia_salida, rangos::COMP_GANANCIA, 0.1, " dB");
        }
        TipoFiltro::Limitador { umbral, liberacion_ms } => {
            cambio |= ajuste_f(
                ui,
                RichText::new("Umbral").color(COLOR_UMBRAL),
                Some("Raya azul. Techo: nada sale por encima de este nivel, aunque grites."),
                umbral,
                rangos::LIM_UMBRAL,
                0.1,
                " dB",
            );
            cambio |= ajuste_ms(ui, "Liberar", liberacion_ms, rangos::LIM_LIBERACION, true);
        }
    }
    cambio
}

/// Tarjeta de un filtro. Devuelve si hubo cambios. `mover`: -1 a la izquierda, 1 a la derecha.
#[allow(clippy::too_many_arguments)]
fn tarjeta_filtro(
    ui: &mut egui::Ui,
    i: usize,
    n: usize,
    f: &mut Filtro,
    valor: f32,
    nivel: f32,
    historial: &VecDeque<f32>,
    ancho: f32,
    alto: f32,
    mover: &mut Option<(usize, isize)>,
    borrar: &mut Option<usize>,
) -> bool {
    let mut cambio = false;
    egui::Frame::new()
        .fill(TARJETA)
        .stroke(egui::Stroke::new(1.0, if f.activo { BORDE } else { Color32::from_rgb(34, 40, 50) }))
        .corner_radius(10)
        .inner_margin(12)
        .show(ui, |ui| {
            let interior = ancho - 26.0;
            ui.set_width(interior);
            ui.set_height(alto - 26.0);
            ui.vertical(|ui| {
            ui.set_width(interior);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button(RichText::new("•••").color(TEXTO_SUAVE), |ui| {
                        if ui.add_enabled(i > 0, egui::Button::new("Mover a la izquierda")).clicked() {
                            *mover = Some((i, -1));
                            ui.close();
                        }
                        if ui.add_enabled(i + 1 < n, egui::Button::new("Mover a la derecha")).clicked() {
                            *mover = Some((i, 1));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(RichText::new("Quitar este filtro").color(ERROR)).clicked() {
                            *borrar = Some(i);
                            ui.close();
                        }
                    })
                    .response
                    .on_hover_text("Mover o quitar");
                    cambio |= interruptor(ui, &mut f.activo).on_hover_text(if f.activo { "Encendido: pulsa para apagarlo" } else { "Apagado: pulsa para encenderlo" }).changed();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("{:02}", i + 1)).monospace().color(TEXTO_SUAVE));
                        cambio |= ui
                            .add(egui::TextEdit::singleline(&mut f.nombre).font(egui::TextStyle::Body).desired_width(ui.available_width()))
                            .on_hover_text("Nombre del filtro (puedes cambiarlo)")
                            .changed();
                    });
                });
            });
            if f.nombre.trim() != f.tipo.nombre_tipo() {
                ui.label(RichText::new(f.tipo.nombre_tipo()).color(TEXTO_SUAVE).size(11.5));
            }
            ui.add_space(4.0);
            if !f.activo {
                ui.multiply_opacity(0.45);
            }
            grafica(ui, interior, &f.tipo, f.activo, valor, nivel, historial);
            ui.add_space(6.0);
            le_llega(ui, &f.tipo, nivel);
            egui::ScrollArea::vertical().id_salt(("ajustes", i)).auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(interior - 10.0);
                cambio |= ajustes_filtro(ui, &mut f.tipo);
            });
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

        if self.cfg.is_none() || !conectado {
            egui::CentralPanel::default().show(ui, |ui| {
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
            });
            ctx.request_repaint_after(Duration::from_millis(500));
            return;
        }
        let (entradas, salidas) = self.dispositivos.lock().unwrap().clone();
        let disp = estado.as_ref().map(|e| e.dispositivos.clone()).unwrap_or(Value::Null);
        let error_atajos = estado.as_ref().and_then(|e| e.error_atajos.clone());
        let mut cfg = self.cfg.clone().unwrap();
        let mut cambio = false;
        let mut reiniciar_medidas = false;

        // Historial de la probabilidad de voz de cada filtro, para la gráfica de RNNoise.
        let n_filtros = cfg.perfil().filtros.len();
        self.historial.resize_with(n_filtros, VecDeque::new);
        if self.ultimo_historial.elapsed() >= Duration::from_millis(50) {
            self.ultimo_historial = Instant::now();
            for (i, h) in self.historial.iter_mut().enumerate() {
                h.push_back(self.medidores.2.get(i).copied().unwrap_or(0.0));
                while h.len() > 90 {
                    h.pop_front();
                }
            }
        }

        // ------------------------------------------------ cabecera: micro, medidores y perfil
        egui::Panel::top("cabecera")
            .frame(egui::Frame::new().fill(FONDO).inner_margin(egui::Margin::symmetric(18, 14)).stroke(egui::Stroke::new(1.0, BORDE)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (texto, fondo, letra) = if cfg.silenciado {
                        ("Silenciado", ROJO, Color32::from_rgb(37, 11, 16))
                    } else {
                        ("Micro activo", ACENTO, Color32::from_rgb(10, 28, 23))
                    };
                    let boton = egui::Button::new(RichText::new(texto).strong().size(16.0).color(letra)).fill(fondo).corner_radius(8).min_size(egui::vec2(160.0, 44.0));
                    if ui.add(boton).on_hover_text(format!("Pulsa para {} ({})", if cfg.silenciado { "activar el micro" } else { "silenciar" }, cfg.atajos.silencio)).clicked() {
                        cfg.silenciado = !cfg.silenciado;
                        cambio = true;
                    }
                    ui.add_space(16.0);
                    // En medio, los medidores con lo que sobre; a la derecha, el perfil.
                    let ancho_medidores = (ui.available_width() - 360.0).max(200.0);
                    ui.vertical(|ui| {
                        ui.set_width(ancho_medidores);
                        ui.add_space(6.0);
                        medidor(ui, "Entrada", self.medidores.0);
                        ui.add_space(4.0);
                        medidor(ui, "Salida", self.medidores.1);
                    });
                    ui.add_space(20.0);
                        ui.vertical(|ui| {
                            ui.set_width(330.0);
                            ui.label(RichText::new("Perfil activo").color(TEXTO_SUAVE).size(12.0));
                            ui.horizontal(|ui| {
                                let actual = cfg.perfil().nombre.clone();
                                egui::ComboBox::from_id_salt("perfil").width(190.0).truncate().selected_text(actual).show_ui(ui, |ui| {
                                    for i in 0..cfg.perfiles.len() {
                                        let nombre = cfg.perfiles[i].nombre.clone();
                                        if ui.selectable_label(i == cfg.activo, nombre).clicked() && i != cfg.activo {
                                            cfg.activo = i;
                                            reiniciar_medidas = true;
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
                                    reiniciar_medidas = true;
                                    cambio = true;
                                }
                            });
                            cambio |= ui
                                .checkbox(&mut cfg.automatico, "Cambiar solo según el micro conectado")
                                .on_hover_text("Al conectar un micro con perfil se pasa a ese perfil; si se desconecta el del perfil activo, al primero de la lista cuyo micro esté conectado («Predeterminado de Windows» siempre lo está). El orden de la lista es la prioridad.")
                                .changed();
                        });
                });
                // Errores de dispositivos, con la ayuda de VB-CABLE si es lo que falta.
                for (k, que) in [("error_entrada", "Micro"), ("error_salida", "Salida"), ("error_escucha", "Escucha")] {
                    if let Some(t) = disp[k].as_str() {
                        ui.add_space(6.0);
                        ui.colored_label(ERROR, format!("{que}: {t}"));
                        if k == "error_salida" && crate::audio::falta_cable(Some(t)) {
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Hyper Voice manda la voz a «CABLE Input» y los programas (TeamSpeak, Discord, OBS…) la recogen en «CABLE Output», que hace de micro. Sin VB-CABLE la voz no llega a ningún sitio.");
                                if ui.button("Descargar VB-CABLE").clicked() {
                                    let _ = std::process::Command::new("explorer").arg(crate::audio::WEB_CABLE).spawn();
                                }
                                ui.label(RichText::new("Instalar VBCABLE_Setup_x64.exe como administrador y reiniciar el PC.").color(TEXTO_SUAVE));
                            });
                        }
                    }
                }
            });

        // ------------------------------------------------ barra de estado
        egui::Panel::bottom("estado")
            .frame(egui::Frame::new().fill(FONDO).inner_margin(egui::Margin::symmetric(18, 6)).stroke(egui::Stroke::new(1.0, BORDE)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let hay_error = ["error_entrada", "error_salida", "error_escucha"].iter().any(|k| disp[*k].is_string());
                    let (texto, color) = if cfg.silenciado {
                        ("Silenciado", ROJO)
                    } else if hay_error {
                        ("Con problemas en algún dispositivo", ERROR)
                    } else {
                        ("En funcionamiento", ACENTO)
                    };
                    let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, color);
                    ui.label(RichText::new(texto).color(color).size(12.0));
                    if let Some((error, texto)) = &mensaje {
                        ui.add_space(12.0);
                        ui.colored_label(if *error { ERROR } else { Color32::from_rgb(140, 200, 150) }, texto);
                        if ui.small_button("Cerrar").clicked() {
                            self.red.lock().unwrap().mensaje = None;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.checkbox(&mut self.arranque, "Arrancar con Windows").changed() {
                            if let Err(e) = inicio::poner(self.arranque) {
                                self.red.lock().unwrap().mensaje = Some((true, format!("Arrancar con Windows: {e}")));
                            }
                            self.arranque = inicio::activo();
                        }
                        ui.add_space(8.0);
                        ui.toggle_value(&mut self.ver_atajos, "Atajos y Stream Deck");
                    });
                });
            });

        // ------------------------------------------------ entrada, salida y Escucharme
        egui::Panel::bottom("conexiones")
            .frame(egui::Frame::new().fill(FONDO).inner_margin(egui::Margin { left: 18, right: 18, top: 0, bottom: 12 }))
            .show(ui, |ui| {
                egui::Frame::new().fill(TARJETA).stroke(egui::Stroke::new(1.0, BORDE)).corner_radius(10).inner_margin(14).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.columns(3, |col| {
                        let [c0, c1, c2] = col else { unreachable!() };
                        let ancho = [c0.available_width() - 12.0, c1.available_width() - 12.0, c2.available_width()];
                        // Entrada: es del perfil activo.
                        c0.vertical(|ui| {
                            ui.set_width(ancho[0]);
                            ui.label(RichText::new("Entrada del perfil").strong());
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Nombre").color(TEXTO_SUAVE));
                                ui.spacing_mut().item_spacing.x = 4.0;
                                cambio |= ui
                                    .add(egui::TextEdit::singleline(&mut cfg.perfil_mut().nombre).desired_width((ancho[0] - 250.0).max(80.0)))
                                    .on_hover_text("Nombre del perfil")
                                    .changed();
                                let a = cfg.activo;
                                if ui.add_enabled(a > 0, egui::Button::new("Subir").small()).on_hover_text("Más prioridad al cambiar solo").clicked() {
                                    cfg.perfiles.swap(a, a - 1);
                                    cfg.activo = a - 1;
                                    cambio = true;
                                }
                                if ui.add_enabled(a + 1 < cfg.perfiles.len(), egui::Button::new("Bajar").small()).on_hover_text("Menos prioridad al cambiar solo").clicked() {
                                    cfg.perfiles.swap(a, a + 1);
                                    cfg.activo = a + 1;
                                    cambio = true;
                                }
                                if self.confirmar_borrar {
                                    if ui.add(egui::Button::new(RichText::new("¿Borrar? Sí").color(ERROR)).small()).clicked() {
                                        cfg.perfiles.remove(a);
                                        cfg.activo = a.saturating_sub(1);
                                        reiniciar_medidas = true;
                                        self.confirmar_borrar = false;
                                        cambio = true;
                                    }
                                    if ui.small_button("No").clicked() {
                                        self.confirmar_borrar = false;
                                    }
                                } else if ui.add_enabled(cfg.perfiles.len() > 1, egui::Button::new("Borrar").small()).on_hover_text("Borrar este perfil").clicked() {
                                    self.confirmar_borrar = true;
                                }
                            });
                            ui.add_space(4.0);
                            egui::Grid::new("entrada").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                                let p = cfg.perfil_mut();
                                ui.label(RichText::new("Micro").color(TEXTO_SUAVE));
                                cambio |= elegir_dispositivo(ui, "entrada", &entradas, &mut p.entrada, "Predeterminado de Windows");
                                ui.end_row();
                                ui.label(RichText::new("Canales").color(TEXTO_SUAVE));
                                egui::ComboBox::from_id_salt("canales")
                                    .width(ui.available_width() - 4.0)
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
                            if let Some(n) = disp["entrada"].as_str() {
                                ui.label(RichText::new(format!("Abierto: {n}")).color(TEXTO_SUAVE).size(12.0));
                            }
                        });
                        // Salida.
                        c1.vertical(|ui| {
                            ui.set_width(ancho[1]);
                            ui.label(RichText::new("Salida").strong());
                            ui.add_space(4.0);
                            cambio |= elegir_dispositivo(ui, "salida", &salidas, &mut cfg.salida, &format!("{NOMBRE_CABLE} (automático)"));
                            ui.label(RichText::new("Dispositivo de entrada para aplicaciones: CABLE Output").color(TEXTO_SUAVE).size(12.0));
                            if ui.small_button("Actualizar lista de dispositivos").clicked() {
                                let _ = self.ordenes.send(Orden::Dispositivos);
                            }
                        });
                        // Escucharme.
                        c2.vertical(|ui| {
                            ui.set_width(ancho[2]);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Escucharme").strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    cambio |= interruptor(ui, &mut cfg.escucha.activa).on_hover_text("Oír mi voz con los filtros").changed();
                                });
                            });
                            ui.add_space(4.0);
                            ui.add_enabled_ui(cfg.escucha.activa, |ui| {
                                cambio |= elegir_dispositivo(ui, "escucha", &salidas, &mut cfg.escucha.dispositivo, "Salida predeterminada de Windows");
                                cambio |= ajuste_f(ui, RichText::new("Volumen").color(TEXTO_SUAVE), None, &mut cfg.escucha.volumen_db, rangos::ESCUCHA_DB, 0.5, " dB");
                            });
                        });
                    });
                });
            });

        // ------------------------------------------------ cadena de filtros
        egui::CentralPanel::default().frame(egui::Frame::new().fill(FONDO).inner_margin(egui::Margin { left: 18, right: 18, top: 12, bottom: 12 })).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Cadena de filtros de «{}»", cfg.perfil().nombre)).strong().size(15.0));
                let activos = cfg.perfil().filtros.iter().filter(|f| f.activo).count();
                pastilla(ui, &format!("{activos} de {} activos", cfg.perfil().filtros.len()));
                ui.label(RichText::new("la voz pasa de izquierda a derecha").color(TEXTO_SUAVE).size(12.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(cfg.perfil().filtros.len() < MAX_FILTROS, |ui| {
                        let boton = egui::Button::new(RichText::new("Añadir filtro").color(ACENTO)).fill(ACENTO_SUAVE);
                        egui::containers::menu::MenuButton::from_button(boton).ui(ui, |ui| {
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
                    if ui
                        .add_enabled(self.calibracion.is_none(), egui::Button::new("Calibrar"))
                        .on_hover_text("Mide tu ruido de fondo, tus ruidos y tu voz y propone los umbrales de la puerta y el umbral y la ganancia del compresor")
                        .clicked()
                    {
                        self.calibracion = Some(Calibracion { fase: FaseCal::Intro, perfil: cfg.activo, forma: forma(&cfg), silencio: Vec::new(), ruidos: Vec::new() });
                    }
                    if ui.button("Importar de OBS").on_hover_text("Copia el micro y los filtros de «Mic/Aux» de la colección de escenas activa de OBS a este perfil").clicked() {
                        let _ = self.ordenes.send(Orden::Importar);
                    }
                });
            });
            ui.add_space(10.0);

            let filtros = &mut cfg.perfil_mut().filtros;
            let n = filtros.len();
            let mut mover = None;
            let mut borrar = None;
            if n == 0 {
                ui.label(RichText::new("Sin filtros: la voz pasa tal cual. Añade uno con «Añadir filtro» o tráelos de OBS.").color(TEXTO_SUAVE));
            }
            // Caben cuatro a la vez; con más, la fila se desplaza en horizontal.
            let hueco = 12.0;
            let visibles = n.clamp(1, 4) as f32;
            let ancho = ((ui.available_width() - hueco * (visibles - 1.0)) / visibles).max(270.0);
            let alto = (ui.available_height() - if n as f32 > visibles || ancho * n as f32 > ui.available_width() + 1.0 { 14.0 } else { 0.0 }).max(260.0);
            egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = hueco;
                    for i in 0..n {
                        let valor = self.medidores.2.get(i).copied().unwrap_or(0.0);
                        let nivel = self.niveles.get(i).copied().unwrap_or(0.0);
                        let vacio = VecDeque::new();
                        let historial = self.historial.get(i).unwrap_or(&vacio);
                        cambio |= tarjeta_filtro(ui, i, n, &mut filtros[i], valor, nivel, historial, ancho, alto, &mut mover, &mut borrar);
                    }
                });
            });
            if let Some((i, d)) = mover {
                filtros.swap(i, (i as isize + d) as usize);
                reiniciar_medidas = true;
                cambio = true;
            }
            if let Some(i) = borrar {
                filtros.remove(i);
                reiniciar_medidas = true;
                cambio = true;
            }
        });

        // ------------------------------------------------ ventanas flotantes
        if self.calibracion.is_some() {
            egui::Window::new("Calibrar")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .default_width(560.0)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .frame(egui::Frame::window(&ui.ctx().global_style()).fill(Color32::from_rgb(27, 34, 46)).inner_margin(6))
                .show(&ctx, |ui| {
                    ui.set_width(560.0);
                    cambio |= self.panel_calibrar(ui, &mut cfg);
                });
        }
        if self.ver_atajos {
            let mut abierta = true;
            egui::Window::new("Atajos y Stream Deck").open(&mut abierta).collapsible(false).resizable(false).default_width(460.0).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-18.0, -44.0)).show(&ctx, |ui| {
                egui::Grid::new("atajos").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("Silenciar");
                    let r1 = ui.add(egui::TextEdit::singleline(&mut self.atajo_silencio).hint_text("p. ej. Ctrl+Alt+M").desired_width(180.0));
                    ui.end_row();
                    ui.label("Escucharme");
                    let r2 = ui.add(egui::TextEdit::singleline(&mut self.atajo_escucha).hint_text("vacío = sin atajo").desired_width(180.0));
                    ui.end_row();
                    ui.label("Siguiente perfil");
                    let r3 = ui.add(egui::TextEdit::singleline(&mut self.atajo_perfil).hint_text("vacío = sin atajo").desired_width(180.0));
                    ui.end_row();
                    if (r1.lost_focus() || r2.lost_focus() || r3.lost_focus())
                        && (cfg.atajos.silencio != self.atajo_silencio || cfg.atajos.escucha != self.atajo_escucha || cfg.atajos.perfil != self.atajo_perfil)
                    {
                        cfg.atajos.silencio = self.atajo_silencio.trim().to_string();
                        cfg.atajos.escucha = self.atajo_escucha.trim().to_string();
                        cfg.atajos.perfil = self.atajo_perfil.trim().to_string();
                        cambio = true;
                    }
                });
                if let Some(e) = &error_atajos {
                    ui.colored_label(ERROR, e);
                }
                ui.label(RichText::new("Teclas: Ctrl, Alt, Shift, Win + letra, número o F1…F24. Se aplica al salir del campo.").color(TEXTO_SUAVE));
                ui.label(RichText::new(format!("Stream Deck: plugin «Hyper Voice» (silencio, escucha, perfil y cada filtro). API: http://127.0.0.1:{PUERTO}/api/estado")).color(TEXTO_SUAVE));
            });
            self.ver_atajos = abierta;
        }

        if reiniciar_medidas {
            self.medidores.2.clear();
            self.niveles.clear();
            self.historial.clear();
        }
        if cambio {
            self.cfg = Some(cfg);
            self.sucio = true;
            self.ultima_edicion = Instant::now();
        }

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
