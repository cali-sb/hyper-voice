//! Motor de audio: un hilo captura el micro y pasa los filtros; otro manda la voz a
//! «CABLE Input» y otro, si está activado, a los cascos para escucharse.
//! Todo por WASAPI compartido con conversión automática a 48 kHz en coma flotante.

use crate::config::{Canales, Config};
use crate::dsp::{self, BLOQUE, Cadena, Lectura};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use wasapi::{Device, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

/// Nombre con el que se busca la salida si no se ha elegido otra.
pub const NOMBRE_CABLE: &str = "CABLE Input (VB-Audio Virtual Cable)";
/// Principio del error cuando no está VB-CABLE (la bandeja y la ventana lo reconocen por él).
pub const FALTA_CABLE: &str = "Falta VB-CABLE";
pub const WEB_CABLE: &str = "https://vb-audio.com/Cable/";

pub fn falta_cable(error: Option<&str>) -> bool {
    error.is_some_and(|e| e.starts_with(FALTA_CABLE))
}

/// Un `f32` no negativo en un `AtomicU32`: el orden de los bits coincide con el de los
/// números, así que `fetch_max` sirve para guardar picos.
#[derive(Default)]
pub struct Medida(AtomicU32);

impl Medida {
    pub fn pico(&self, v: f32) {
        if v.is_finite() && v > 0.0 {
            self.0.fetch_max(v.to_bits(), Ordering::Relaxed);
        }
    }
    pub fn tomar(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::Relaxed))
    }
}

pub const MAX_FILTROS: usize = 16;

#[derive(Default)]
pub struct Medidores {
    pub entrada: Medida,
    pub salida: Medida,
    pub filtros: [Medida; MAX_FILTROS],
    /// Pico que llega a cada filtro.
    pub niveles: [Medida; MAX_FILTROS],
}

#[derive(Default, Clone, serde::Serialize)]
pub struct EstadoDispositivos {
    pub entrada: Option<String>,
    pub salida: Option<String>,
    pub escucha: Option<String>,
    pub error_entrada: Option<String>,
    pub error_salida: Option<String>,
    pub error_escucha: Option<String>,
}

pub struct Compartido {
    pub config: Mutex<Config>,
    /// Sube con cada cambio de configuración.
    pub version: Mutex<u64>,
    pub cambio: Condvar,
    /// Sube cuando hay que reabrir dispositivos.
    pub version_ruta: AtomicU64,
    pub medidores: Medidores,
    pub dispositivos: Mutex<EstadoDispositivos>,
    pub error_atajos: Mutex<Option<String>>,
    pub salir: AtomicBool,
}

impl Compartido {
    pub fn new(config: Config) -> Arc<Self> {
        Arc::new(Compartido {
            config: Mutex::new(config),
            version: Mutex::new(1),
            cambio: Condvar::new(),
            version_ruta: AtomicU64::new(0),
            medidores: Medidores::default(),
            dispositivos: Mutex::new(EstadoDispositivos::default()),
            error_atajos: Mutex::new(None),
            salir: AtomicBool::new(false),
        })
    }

    pub fn config(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    pub fn version(&self) -> u64 {
        *self.version.lock().unwrap()
    }

    /// Avisa a quien espera cambios (la API) sin tocar la configuración.
    pub fn avisar(&self) {
        *self.version.lock().unwrap() += 1;
        self.cambio.notify_all();
    }

    fn estado<F: FnOnce(&mut EstadoDispositivos)>(&self, f: F) {
        let antes = self.dispositivos.lock().unwrap().clone();
        let mut d = self.dispositivos.lock().unwrap();
        f(&mut d);
        let cambiado = serde_json::to_string(&*d).ok() != serde_json::to_string(&antes).ok();
        drop(d);
        if cambiado {
            self.avisar();
        }
    }
}

// ------------------------------------------------------------------------------ dispositivos

#[derive(Clone, serde::Serialize, serde::Deserialize, Debug)]
pub struct InfoDispositivo {
    pub id: String,
    pub nombre: String,
}

pub fn listar(direccion: Direction) -> Vec<InfoDispositivo> {
    let mut v = Vec::new();
    let Ok(en) = DeviceEnumerator::new() else { return v };
    let Ok(col) = en.get_device_collection(direccion) else { return v };
    for d in &col {
        if let Ok(d) = d {
            if let (Ok(id), Ok(nombre)) = (d.get_id(), d.get_friendlyname()) {
                v.push(InfoDispositivo { id, nombre });
            }
        }
    }
    v
}

fn abrir(direccion: Direction, id: Option<&str>, buscar_cable: bool) -> anyhow::Result<Device> {
    let en = DeviceEnumerator::new()?;
    if let Some(id) = id {
        return en.get_device(id).map_err(|e| anyhow::anyhow!("no está el dispositivo elegido ({e})"));
    }
    if buscar_cable {
        let col = en.get_device_collection(direccion)?;
        for d in &col {
            let d = d?;
            if d.get_friendlyname().map(|n| n == NOMBRE_CABLE).unwrap_or(false) {
                return Ok(d);
            }
        }
        // Nunca se cae a la salida por defecto: serían los altavoces y uno se oiría a sí mismo.
        anyhow::bail!("{FALTA_CABLE}: instálalo (es gratis) y reinicia el PC");
    }
    Ok(en.get_default_device(direccion)?)
}

/// Sube la prioridad del hilo con MMCSS («Pro Audio»), como los programas de audio.
fn prioridad_audio() {
    use windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
    let nombre: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
    let mut indice = 0u32;
    unsafe {
        AvSetMmThreadCharacteristicsW(nombre.as_ptr(), &mut indice);
    }
}

// --------------------------------------------------------------------------------- arranque

pub fn arrancar(c: Arc<Compartido>) -> Vec<thread::JoinHandle<()>> {
    // 400 ms de margen en cada cola; en marcha se mantienen en unos 20 ms.
    let (prod_cable, cons_cable) = RingBuffer::<f32>::new(FRECUENCIA_USIZE * 4 / 10);
    let (prod_escucha, cons_escucha) = RingBuffer::<f32>::new(FRECUENCIA_USIZE * 4 / 10);
    let mut hilos = Vec::new();
    let c1 = c.clone();
    hilos.push(
        thread::Builder::new()
            .name("captura".into())
            .spawn(move || hilo_captura(c1, prod_cable, prod_escucha))
            .unwrap(),
    );
    let c2 = c.clone();
    hilos.push(
        thread::Builder::new()
            .name("cable".into())
            .spawn(move || hilo_salida(c2, cons_cable, Salida::Cable))
            .unwrap(),
    );
    let c3 = c;
    hilos.push(
        thread::Builder::new()
            .name("escucha".into())
            .spawn(move || hilo_salida(c3, cons_escucha, Salida::Escucha))
            .unwrap(),
    );
    hilos
}

const FRECUENCIA_USIZE: usize = dsp::FRECUENCIA as usize;

// ---------------------------------------------------------------------------------- captura

fn hilo_captura(c: Arc<Compartido>, mut cable: Producer<f32>, mut escucha: Producer<f32>) {
    let _ = wasapi::initialize_mta();
    prioridad_audio();
    while !c.salir.load(Ordering::Relaxed) {
        let ruta = c.version_ruta.load(Ordering::Relaxed);
        match captura(&c, ruta, &mut cable, &mut escucha) {
            Ok(()) => {}
            Err(e) => {
                log::warn!("captura: {e:#}");
                c.estado(|d| {
                    d.entrada = None;
                    d.error_entrada = Some(format!("{e:#}"));
                });
                // Reintento cada 2 s (micro desenchufado, Windows reiniciando el audio…).
                for _ in 0..40 {
                    if c.salir.load(Ordering::Relaxed) || c.version_ruta.load(Ordering::Relaxed) != ruta {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

fn captura(c: &Compartido, ruta: u64, cable: &mut Producer<f32>, escucha: &mut Producer<f32>) -> anyhow::Result<()> {
    let mut cfg = c.config();
    let dispositivo = abrir(Direction::Capture, cfg.perfil().entrada.as_deref(), false)?;
    let nombre = dispositivo.get_friendlyname().unwrap_or_default();
    let mut cliente = dispositivo.get_iaudioclient()?;
    let canales = cliente.get_mixformat()?.get_nchannels().max(1) as usize;
    let formato = WaveFormat::new(32, 32, SampleType::Float, FRECUENCIA_USIZE, canales, None);
    let (periodo, _) = cliente.get_device_period()?;
    cliente.initialize_client(
        &formato,
        Direction::Capture,
        StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: periodo },
        None,
    )?;
    let evento = cliente.set_get_eventhandle()?;
    let lector = cliente.get_audiocaptureclient()?;
    cliente.start_stream()?;
    log::info!("captura abierta: {nombre} ({canales} canales)");
    c.estado(|d| {
        d.entrada = Some(nombre.clone());
        d.error_entrada = None;
    });

    let mut cadena = Cadena::new(&cfg.perfil().filtros);
    let mut modo = cfg.perfil().canales;
    let mut version = c.version();
    let mut bytes: Vec<u8> = Vec::new();
    let mut pendiente: Vec<f32> = Vec::with_capacity(BLOQUE * 8);
    let mut bloque = [0.0f32; BLOQUE];
    let mut lecturas: Vec<Option<Lectura>> = Vec::with_capacity(MAX_FILTROS);
    let mut niveles: Vec<f32> = Vec::with_capacity(MAX_FILTROS);
    let mut esperas_vacias = 0;

    let resultado = (|| -> anyhow::Result<()> {
        loop {
            if c.salir.load(Ordering::Relaxed) || c.version_ruta.load(Ordering::Relaxed) != ruta {
                return Ok(());
            }
            let v = c.version();
            if v != version {
                version = v;
                cfg = c.config();
                cadena.ajustar(&cfg.perfil().filtros);
                modo = cfg.perfil().canales;
            }
            if evento.wait_for_event(500).is_err() {
                esperas_vacias += 1;
                if esperas_vacias >= 6 {
                    anyhow::bail!("el micro dejó de mandar audio");
                }
                continue;
            }
            esperas_vacias = 0;
            while let Some(n) = lector.get_next_packet_size()? {
                if n == 0 {
                    break;
                }
                let necesarios = n as usize * canales * 4;
                if bytes.len() < necesarios {
                    bytes.resize(necesarios, 0);
                }
                let (leidos, _) = lector.read_from_device(&mut bytes[..necesarios])?;
                let muestras = &bytes[..leidos as usize * canales * 4];
                for trama in muestras.chunks_exact(canales * 4) {
                    let canal = |i: usize| f32::from_le_bytes(trama[i * 4..i * 4 + 4].try_into().unwrap());
                    let v = match modo {
                        // downmix_to_mono_planar de libobs: suma y divide entre los canales.
                        Canales::MonoObs => (0..canales).map(canal).sum::<f32>() / canales as f32,
                        Canales::Entrada1 => canal(0),
                        Canales::Entrada2 => canal(1.min(canales - 1)),
                    };
                    pendiente.push(v);
                }
            }
            let mut usados = 0;
            while pendiente.len() - usados >= BLOQUE {
                bloque.copy_from_slice(&pendiente[usados..usados + BLOQUE]);
                usados += BLOQUE;
                procesar_bloque(c, &cfg, &mut cadena, &mut bloque, &mut lecturas, &mut niveles, cable, escucha);
            }
            pendiente.drain(..usados);
        }
    })();
    let _ = cliente.stop_stream();
    resultado
}

fn procesar_bloque(
    c: &Compartido,
    cfg: &Config,
    cadena: &mut Cadena,
    bloque: &mut [f32; BLOQUE],
    lecturas: &mut Vec<Option<Lectura>>,
    niveles: &mut Vec<f32>,
    cable: &mut Producer<f32>,
    escucha: &mut Producer<f32>,
) {
    let m = &c.medidores;
    m.entrada.pico(bloque.iter().fold(0.0f32, |a, x| a.max(x.abs())));
    cadena.procesar(bloque, lecturas, niveles);
    for (i, n) in niveles.iter().enumerate().take(MAX_FILTROS) {
        m.niveles[i].pico(n.max(f32::MIN_POSITIVE));
    }
    for (i, l) in lecturas.iter().enumerate().take(MAX_FILTROS) {
        if let Some(l) = l {
            m.filtros[i].pico(l.valor.max(f32::MIN_POSITIVE));
        }
    }
    if cfg.silenciado {
        bloque.fill(0.0);
    }
    m.salida.pico(bloque.iter().fold(0.0f32, |a, x| a.max(x.abs())));
    empujar(cable, bloque);
    if cfg.escucha.activa {
        empujar(escucha, bloque);
    }
}

/// Mete lo que quepa; si la salida no consume (dispositivo caído), se pierde lo nuevo.
fn empujar(p: &mut Producer<f32>, datos: &[f32]) {
    let n = p.slots().min(datos.len());
    if n == 0 {
        return;
    }
    if let Ok(chunk) = p.write_chunk_uninit(n) {
        chunk.fill_from_iter(datos[..n].iter().copied());
    }
}

// ----------------------------------------------------------------------------------- salidas

#[derive(Clone, Copy, PartialEq)]
enum Salida {
    Cable,
    Escucha,
}

fn hilo_salida(c: Arc<Compartido>, mut cola: Consumer<f32>, tipo: Salida) {
    let _ = wasapi::initialize_mta();
    prioridad_audio();
    while !c.salir.load(Ordering::Relaxed) {
        if tipo == Salida::Escucha && !c.config.lock().unwrap().escucha.activa {
            vaciar(&mut cola, usize::MAX);
            c.estado(|d| {
                d.escucha = None;
                d.error_escucha = None;
            });
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        let ruta = c.version_ruta.load(Ordering::Relaxed);
        if let Err(e) = salida(&c, ruta, &mut cola, tipo) {
            log::warn!("salida {}: {e:#}", if tipo == Salida::Cable { "cable" } else { "escucha" });
            c.estado(|d| {
                let texto = Some(format!("{e:#}"));
                if tipo == Salida::Cable {
                    d.salida = None;
                    d.error_salida = texto;
                } else {
                    d.escucha = None;
                    d.error_escucha = texto;
                }
            });
            for _ in 0..40 {
                if c.salir.load(Ordering::Relaxed) || c.version_ruta.load(Ordering::Relaxed) != ruta {
                    break;
                }
                vaciar(&mut cola, usize::MAX);
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn vaciar(cola: &mut Consumer<f32>, max: usize) {
    let n = cola.slots().min(max);
    if n > 0 {
        if let Ok(ch) = cola.read_chunk(n) {
            ch.commit_all();
        }
    }
}

fn salida(c: &Compartido, ruta: u64, cola: &mut Consumer<f32>, tipo: Salida) -> anyhow::Result<()> {
    let cfg = c.config();
    let dispositivo = match tipo {
        Salida::Cable => abrir(Direction::Render, cfg.salida.as_deref(), cfg.salida.is_none())?,
        Salida::Escucha => abrir(Direction::Render, cfg.escucha.dispositivo.as_deref(), false)?,
    };
    let nombre = dispositivo.get_friendlyname().unwrap_or_default();
    let mut cliente = dispositivo.get_iaudioclient()?;
    let formato = WaveFormat::new(32, 32, SampleType::Float, FRECUENCIA_USIZE, 2, None);
    let (periodo_hns, _) = cliente.get_device_period()?;
    cliente.initialize_client(
        &formato,
        Direction::Render,
        StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 300_000 },
        None,
    )?;
    let evento = cliente.set_get_eventhandle()?;
    let escritor = cliente.get_audiorenderclient()?;
    let tam = cliente.get_buffer_size()? as usize;
    let periodo = ((periodo_hns as usize * FRECUENCIA_USIZE) / 10_000_000).max(BLOQUE / 2);
    // Objetivo de cola: dos bloques (20 ms). Si crece más (relojes de los dos dispositivos
    // que no van igual), se tira lo viejo; si se vacía, se rellena con silencio.
    let objetivo = BLOQUE * 2;
    let maximo = objetivo + BLOQUE * 4;
    let mut bytes: Vec<u8> = vec![0; tam * 8];
    vaciar(cola, usize::MAX);
    cliente.start_stream()?;
    log::info!("salida abierta: {nombre}");
    c.estado(|d| {
        if tipo == Salida::Cable {
            d.salida = Some(nombre.clone());
            d.error_salida = None;
        } else {
            d.escucha = Some(nombre.clone());
            d.error_escucha = None;
        }
    });

    let mut version = c.version();
    let mut ganancia = if tipo == Salida::Escucha { dsp::db_a_mul(cfg.escucha.volumen_db) } else { 1.0 };
    let mut esperas = 0;
    let resultado = (|| -> anyhow::Result<()> {
        loop {
            if c.salir.load(Ordering::Relaxed) || c.version_ruta.load(Ordering::Relaxed) != ruta {
                return Ok(());
            }
            let v = c.version();
            if v != version {
                version = v;
                let cfg = c.config();
                if tipo == Salida::Escucha {
                    if !cfg.escucha.activa {
                        return Ok(());
                    }
                    ganancia = dsp::db_a_mul(cfg.escucha.volumen_db);
                }
            }
            if evento.wait_for_event(500).is_err() {
                esperas += 1;
                if esperas >= 6 {
                    anyhow::bail!("la salida dejó de pedir audio");
                }
                continue;
            }
            esperas = 0;
            let ocupado = cliente.get_current_padding()? as usize;
            let libre = tam.saturating_sub(ocupado);
            let mut hay = cola.slots();
            if hay > maximo {
                vaciar(cola, hay - objetivo);
                hay = objetivo;
            }
            let n = hay.min(libre);
            if n > 0 {
                let ch = cola.read_chunk(n)?;
                let (a, b) = ch.as_slices();
                for (i, x) in a.iter().chain(b.iter()).enumerate() {
                    let s = (x * ganancia).to_le_bytes();
                    bytes[i * 8..i * 8 + 4].copy_from_slice(&s);
                    bytes[i * 8 + 4..i * 8 + 8].copy_from_slice(&s);
                }
                ch.commit_all();
                escritor.write_to_device(&bytes[..n * 8], None)?;
            } else if ocupado < periodo {
                let n = periodo.min(libre);
                if n > 0 {
                    bytes[..n * 8].fill(0);
                    escritor.write_to_device(&bytes[..n * 8], None)?;
                }
            }
        }
    })();
    let _ = cliente.stop_stream();
    resultado
}

pub fn parar(c: &Compartido, hilos: Vec<thread::JoinHandle<()>>) {
    c.salir.store(true, Ordering::Relaxed);
    for h in hilos {
        let _ = h.join();
    }
}
