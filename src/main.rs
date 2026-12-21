//! Hyper Voice: captura el micro, le aplica los filtros de OBS (eliminación de ruido,
//! puerta, compresor, limitador) y manda la voz a «CABLE Input», sin OBS.
//!
//! `hyper-voice.exe`            → programa de la bandeja (motor de audio y API).
//! `hyper-voice.exe --ajustes`  → ventana de ajustes (proceso aparte; al cerrarla no ocupa nada).

#![windows_subsystem = "windows"]

mod api;
mod audio;
mod bandeja;
mod calibrar;
mod config;
mod dsp;
mod inicio;
mod obs;
mod perfiles;
mod ui;

use std::sync::mpsc::channel;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};

fn ancho(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Crea un mutex con nombre; `false` si ya existía (otra instancia en marcha).
/// El mutex se queda abierto mientras viva el proceso.
fn unica(nombre: &str) -> bool {
    let n = ancho(nombre);
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, n.as_ptr());
        !(h.is_null() || GetLastError() == ERROR_ALREADY_EXISTS)
    }
}

fn registro() {
    use simplelog::{ConfigBuilder, LevelFilter, WriteLogger};
    let _ = std::fs::create_dir_all(config::carpeta());
    let ruta = config::carpeta().join("hyper-voice.log");
    // Se empieza de cero si pasa de 1 MB.
    if std::fs::metadata(&ruta).map(|m| m.len() > 1 << 20).unwrap_or(false) {
        let _ = std::fs::rename(&ruta, config::carpeta().join("hyper-voice.log.1"));
    }
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&ruta) {
        let mut cb = ConfigBuilder::new();
        let _ = cb.set_time_offset_to_local();
        let _ = WriteLogger::init(LevelFilter::Info, cb.build(), f);
    }
}

fn main() {
    if std::env::args().any(|a| a == "--ajustes") {
        if !unica("Local\\hyper-voice-ajustes") {
            // Ya está abierta: traerla delante.
            let t = ancho(ui::TITULO);
            unsafe {
                let w = FindWindowW(std::ptr::null(), t.as_ptr());
                if !w.is_null() {
                    ShowWindow(w, SW_RESTORE);
                    SetForegroundWindow(w);
                }
            }
            return;
        }
        let _ = ui::ejecutar();
        return;
    }

    if !unica("Local\\hyper-voice") {
        // Ya está en la bandeja: abrir los ajustes.
        bandeja::abrir_ajustes();
        return;
    }
    config::traer_carpeta_antigua();
    registro();
    log::info!("arranca Hyper Voice {}", env!("CARGO_PKG_VERSION"));
    inicio::traer_antiguo();

    let c = audio::Compartido::new(config::cargar());
    let (tx, rx) = channel();
    if let Err(e) = api::arrancar(c.clone(), tx.clone()) {
        log::error!("API: {e:#}");
    }
    let hilos = audio::arrancar(c.clone());
    perfiles::arrancar(c.clone(), tx.clone());
    bandeja::ejecutar(c.clone(), tx, rx);
    log::info!("se cierra");
    audio::parar(&c, hilos);
}
