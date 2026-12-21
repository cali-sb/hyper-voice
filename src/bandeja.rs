//! Icono de la bandeja, su menú y los atajos de teclado globales. Va en el hilo principal,
//! que es el que recibe los mensajes de Windows.

use crate::api::{self, Aviso};
use crate::audio::Compartido;
use crate::config::Config;
use crate::inicio;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Aspecto {
    Activo,
    Silenciado,
    SinMicro,
}

fn icono(a: Aspecto) -> Icon {
    Icon::from_rgba(pixeles(a), 32, 32).expect("icono")
}

/// Dibuja el icono (32×32 RGBA): un micro blanco sobre un círculo de color.
pub fn pixeles(a: Aspecto) -> Vec<u8> {
    const N: i32 = 32;
    let fondo: [u8; 3] = match a {
        Aspecto::Activo => [46, 160, 90],
        Aspecto::Silenciado => [205, 45, 45],
        Aspecto::SinMicro => [120, 120, 120],
    };
    let mut px = vec![0u8; (N * N * 4) as usize];
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = ((fx - 16.0).powi(2) + (fy - 16.0).powi(2)).sqrt();
            let i = ((y * N + x) * 4) as usize;
            if d > 15.5 {
                continue;
            }
            let mut c = fondo;
            // Cápsula del micro.
            let cap = {
                let cy = fy.clamp(10.0, 14.0);
                ((fx - 16.0).powi(2) + (fy - cy).powi(2)).sqrt() <= 4.2
            };
            // Arco en U alrededor de la cápsula.
            let arco = {
                let r = ((fx - 16.0).powi(2) + (fy - 14.0).powi(2)).sqrt();
                fy >= 14.0 && (6.3..=7.9).contains(&r)
            };
            let pie = (15.0..=17.0).contains(&fx) && (21.5..=25.0).contains(&fy);
            let base = (11.5..=20.5).contains(&fx) && (24.5..=26.2).contains(&fy);
            if cap || arco || pie || base {
                c = [255, 255, 255];
            }
            if a == Aspecto::Silenciado && ((fx - fy).abs() <= 1.4) && d < 13.5 {
                c = [255, 255, 255];
            }
            px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    px
}

struct Menus {
    menu: Menu,
    abrir: MenuId,
    silencio: CheckMenuItem,
    escucha: CheckMenuItem,
    arranque: CheckMenuItem,
    salir: MenuId,
    filtros: Vec<(MenuId, CheckMenuItem)>,
    perfiles: Vec<(MenuId, CheckMenuItem)>,
    automatico: CheckMenuItem,
}

/// Lo que obliga a rehacer el menú (nombres y número de perfiles y filtros, perfil activo).
fn firma(cfg: &Config) -> String {
    let mut f = format!("{}|", cfg.activo);
    for p in &cfg.perfiles {
        f.push_str(&p.nombre);
        f.push('\u{1}');
    }
    f.push('|');
    for x in &cfg.perfil().filtros {
        f.push_str(&x.nombre);
        f.push('\u{1}');
    }
    f
}

fn construir_menu(cfg: &Config) -> Menus {
    let menu = Menu::new();
    let abrir = MenuItem::new("Abrir ajustes", true, None);
    let silencio = CheckMenuItem::new("Silenciar micro", true, cfg.silenciado, None);
    let escucha = CheckMenuItem::new("Escucharme", true, cfg.escucha.activa, None);
    let arranque = CheckMenuItem::new("Arrancar con Windows", true, inicio::activo(), None);
    let salir = MenuItem::new("Salir", true, None);
    let _ = menu.append(&abrir);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&silencio);
    let _ = menu.append(&escucha);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let sub = Submenu::new(format!("Perfil: {}", cfg.perfil().nombre), true);
    let mut perfiles = Vec::new();
    for (i, p) in cfg.perfiles.iter().enumerate() {
        let item = CheckMenuItem::new(&p.nombre, true, i == cfg.activo, None);
        let _ = sub.append(&item);
        perfiles.push((item.id().clone(), item));
    }
    let _ = sub.append(&PredefinedMenuItem::separator());
    let automatico = CheckMenuItem::new("Cambiar solo según el micro conectado", true, cfg.automatico, None);
    let _ = sub.append(&automatico);
    let _ = menu.append(&sub);
    let mut filtros = Vec::new();
    for f in &cfg.perfil().filtros {
        let item = CheckMenuItem::new(&f.nombre, true, f.activo, None);
        let _ = menu.append(&item);
        filtros.push((item.id().clone(), item));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&arranque);
    let _ = menu.append(&salir);
    Menus { abrir: abrir.id().clone(), salir: salir.id().clone(), menu, silencio, escucha, arranque, filtros, perfiles, automatico }
}

pub fn abrir_ajustes() {
    match std::env::current_exe() {
        Ok(exe) => {
            if let Err(e) = std::process::Command::new(exe).arg("--ajustes").spawn() {
                log::error!("no se pudo abrir la ventana de ajustes: {e}");
            }
        }
        Err(e) => log::error!("no sé dónde está el programa: {e}"),
    }
}

struct Atajos {
    gestor: Option<GlobalHotKeyManager>,
    silencio: Option<HotKey>,
    escucha: Option<HotKey>,
    perfil: Option<HotKey>,
    texto: (String, String, String),
}

impl Atajos {
    fn aplicar(&mut self, c: &Compartido, cfg: &Config) {
        let nuevo = (
            cfg.atajos.silencio.trim().to_string(),
            cfg.atajos.escucha.trim().to_string(),
            cfg.atajos.perfil.trim().to_string(),
        );
        if nuevo == self.texto {
            return;
        }
        self.texto = nuevo.clone();
        let Some(g) = &self.gestor else { return };
        for h in [self.silencio.take(), self.escucha.take(), self.perfil.take()].into_iter().flatten() {
            let _ = g.unregister(h);
        }
        let mut errores = Vec::new();
        let mut registrar = |texto: &str, que: &str| -> Option<HotKey> {
            if texto.is_empty() {
                return None;
            }
            match texto.parse::<HotKey>() {
                Ok(h) => match g.register(h) {
                    Ok(()) => Some(h),
                    Err(e) => {
                        errores.push(format!("{que} «{texto}»: {e} (¿lo usa otro programa?)"));
                        None
                    }
                },
                Err(e) => {
                    errores.push(format!("{que} «{texto}» no es válido: {e}"));
                    None
                }
            }
        };
        self.silencio = registrar(&nuevo.0, "Atajo de silencio");
        self.escucha = registrar(&nuevo.1, "Atajo de escucha");
        self.perfil = registrar(&nuevo.2, "Atajo de perfil");
        let err = if errores.is_empty() { None } else { Some(errores.join("; ")) };
        let mut e = c.error_atajos.lock().unwrap();
        if *e != err {
            *e = err;
            drop(e);
            c.avisar();
        }
    }
}

pub fn ejecutar(c: Arc<Compartido>, avisos_tx: Sender<Aviso>, avisos: Receiver<Aviso>) {
    let mut cfg = c.config();
    let mut menus = construir_menu(&cfg);
    let mut aspecto = Aspecto::Activo;
    let mut avisado_cable = false;
    let bandeja: TrayIcon = TrayIconBuilder::new()
        .with_menu(Box::new(menus.menu.clone()))
        .with_menu_on_left_click(false)
        .with_tooltip("Hyper Voice")
        .with_icon(icono(aspecto))
        .build()
        .expect("no se pudo crear el icono de la bandeja");

    let mut atajos = Atajos {
        gestor: GlobalHotKeyManager::new().map_err(|e| log::error!("atajos: {e}")).ok(),
        silencio: None,
        escucha: None,
        perfil: None,
        texto: (String::from("\u{0}"), String::new(), String::new()),
    };
    atajos.aplicar(&c, &cfg);

    let mut ultimo_repaso = Instant::now() - Duration::from_secs(10);
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    'bucle: loop {
        unsafe {
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    break 'bucle;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            match ev {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => abrir_ajustes(),
                _ => {}
            }
        }

        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let id = ev.id;
            if id == menus.abrir {
                abrir_ajustes();
            } else if id == menus.salir {
                break 'bucle;
            } else if id == *menus.silencio.id() {
                api::aplicar(&c, &avisos_tx, |cfg| cfg.silenciado = !cfg.silenciado);
            } else if id == *menus.escucha.id() {
                api::aplicar(&c, &avisos_tx, |cfg| cfg.escucha.activa = !cfg.escucha.activa);
            } else if id == *menus.arranque.id() {
                let quiere = !inicio::activo();
                if let Err(e) = inicio::poner(quiere) {
                    log::error!("arrancar con Windows: {e}");
                }
                menus.arranque.set_checked(inicio::activo());
            } else if id == *menus.automatico.id() {
                api::aplicar(&c, &avisos_tx, |cfg| cfg.automatico = !cfg.automatico);
            } else if let Some(i) = menus.perfiles.iter().position(|(pid, _)| *pid == id) {
                api::aplicar(&c, &avisos_tx, |cfg| cfg.activo = i);
                // Un CheckMenuItem cambia su marca al pulsarlo: se rehace el menú siempre.
                cfg = c.config();
                menus = construir_menu(&cfg);
                bandeja.set_menu(Some(Box::new(menus.menu.clone())));
            } else if let Some(i) = menus.filtros.iter().position(|(fid, _)| *fid == id) {
                api::aplicar(&c, &avisos_tx, |cfg| {
                    if let Some(f) = cfg.perfil_mut().filtros.get_mut(i) {
                        f.activo = !f.activo;
                    }
                });
            }
        }

        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.state() != HotKeyState::Pressed {
                continue;
            }
            if atajos.silencio.map(|h| h.id()) == Some(ev.id()) {
                api::aplicar(&c, &avisos_tx, |cfg| cfg.silenciado = !cfg.silenciado);
            } else if atajos.escucha.map(|h| h.id()) == Some(ev.id()) {
                api::aplicar(&c, &avisos_tx, |cfg| cfg.escucha.activa = !cfg.escucha.activa);
            } else if atajos.perfil.map(|h| h.id()) == Some(ev.id()) {
                api::aplicar(&c, &avisos_tx, api::siguiente_perfil);
            }
        }

        let mut cambio = false;
        while let Ok(Aviso::Cambio) = avisos.try_recv() {
            cambio = true;
        }
        // Además de los avisos, un repaso cada segundo para el estado de los dispositivos.
        if cambio || ultimo_repaso.elapsed() >= Duration::from_secs(1) {
            ultimo_repaso = Instant::now();
            let nueva = c.config();
            if nueva != cfg {
                if firma(&nueva) != firma(&cfg) {
                    menus = construir_menu(&nueva);
                    bandeja.set_menu(Some(Box::new(menus.menu.clone())));
                } else {
                    menus.silencio.set_checked(nueva.silenciado);
                    menus.escucha.set_checked(nueva.escucha.activa);
                    menus.automatico.set_checked(nueva.automatico);
                    for ((_, item), f) in menus.filtros.iter().zip(&nueva.perfil().filtros) {
                        item.set_checked(f.activo);
                    }
                }
                atajos.aplicar(&c, &nueva);
                cfg = nueva;
            }
            let d = c.dispositivos.lock().unwrap().clone();
            // Sin VB-CABLE no sale la voz a ningún sitio: se abre la ventana, que explica qué hacer.
            if crate::audio::falta_cable(d.error_salida.as_deref()) && !avisado_cable {
                avisado_cable = true;
                log::warn!("falta VB-CABLE: se abren los ajustes");
                abrir_ajustes();
            }
            let nuevo_aspecto = if d.entrada.is_none() || d.salida.is_none() {
                Aspecto::SinMicro
            } else if cfg.silenciado {
                Aspecto::Silenciado
            } else {
                Aspecto::Activo
            };
            if nuevo_aspecto != aspecto {
                aspecto = nuevo_aspecto;
                let _ = bandeja.set_icon(Some(icono(aspecto)));
            }
            let texto = match aspecto {
                Aspecto::Activo => format!("Hyper Voice: {}", cfg.perfil().nombre),
                Aspecto::Silenciado => format!("Hyper Voice: SILENCIADO ({})", cfg.perfil().nombre),
                Aspecto::SinMicro => format!(
                    "Hyper Voice: {}",
                    d.error_entrada.or(d.error_salida).unwrap_or_else(|| "abriendo dispositivos…".into())
                ),
            };
            let texto: String = texto.chars().take(120).collect();
            let _ = bandeja.set_tooltip(Some(texto));
        }

        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 100, QS_ALLINPUT);
        }
    }
}
