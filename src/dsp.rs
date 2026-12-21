//! Filtros de audio, traducidos línea a línea de OBS 33 (`plugins/obs-filters`,
//! GPL-2.0-or-later) para que los mismos números den el mismo resultado.
//! Todo va a 48 kHz, la frecuencia de OBS, y en mono (OBS con «Mono» procesa dos
//! canales iguales, que da lo mismo).

use crate::config::{Filtro, TipoFiltro};
use nnnoiseless::DenoiseState;

pub const FRECUENCIA: u32 = 48_000;
/// Bloque de proceso: los 10 ms que RNNoise exige (y el búfer de OBS para ese filtro).
pub const BLOQUE: usize = nnnoiseless::FRAME_SIZE;

// `libobs/media-io/audio-math.h`
#[inline]
pub fn db_a_mul(db: f32) -> f32 {
    if db.is_finite() { 10.0f32.powf(db / 20.0) } else { 0.0 }
}
#[inline]
pub fn mul_a_db(mul: f32) -> f32 {
    if mul == 0.0 { f32::NEG_INFINITY } else { 20.0 * mul.log10() }
}

/// Lo que cada filtro deja ver en los medidores tras un bloque.
#[derive(Clone, Copy, Default)]
pub struct Lectura {
    /// Puerta: apertura (0 = cerrada, 1 = abierta). Compresor y limitador: dB reducidos (positivo).
    /// Ruido: probabilidad de voz de RNNoise.
    pub valor: f32,
}

// ---------------------------------------------------------------- puerta (noise-gate-filter.c)

struct Puerta {
    sample_rate_i: f32,
    open_threshold: f32,
    close_threshold: f32,
    decay_rate: f32,
    attack_rate: f32,
    release_rate: f32,
    hold_time: f32,
    is_open: bool,
    attenuation: f32,
    level: f32,
    held_time: f32,
}

impl Puerta {
    fn new() -> Self {
        Puerta {
            sample_rate_i: 1.0 / FRECUENCIA as f32,
            open_threshold: 0.0,
            close_threshold: 0.0,
            decay_rate: 0.0,
            attack_rate: 0.0,
            release_rate: 0.0,
            hold_time: 0.0,
            is_open: false,
            attenuation: 0.0,
            level: 0.0,
            held_time: 0.0,
        }
    }

    /// `noise_gate_update`, salvo que no reinicia el estado (OBS cierra la puerta en cada
    /// cambio de ajustes; aquí se mueve un control y la voz no se corta).
    fn ajustar(&mut self, apertura_db: f32, cierre_db: f32, ataque_ms: i32, espera_ms: i32, liberacion_ms: i32) {
        let sr = FRECUENCIA as f32;
        let ms = |v: i32| v as f32 / 1000.0;
        self.open_threshold = db_a_mul(apertura_db);
        self.close_threshold = db_a_mul(cierre_db);
        self.attack_rate = 1.0 / (ms(ataque_ms) * sr);
        self.release_rate = 1.0 / (ms(liberacion_ms) * sr);
        let threshold_diff = self.open_threshold - self.close_threshold;
        let min_decay_period = (1.0 / 75.0) * sr;
        self.decay_rate = threshold_diff / min_decay_period;
        self.hold_time = ms(espera_ms);
    }

    fn procesar(&mut self, datos: &mut [f32]) -> Lectura {
        for x in datos.iter_mut() {
            let cur_level = x.abs();
            if cur_level > self.open_threshold && !self.is_open {
                self.is_open = true;
            }
            if self.level < self.close_threshold && self.is_open {
                self.held_time = 0.0;
                self.is_open = false;
            }
            self.level = self.level.max(cur_level) - self.decay_rate;
            if self.is_open {
                self.attenuation = (self.attenuation + self.attack_rate).min(1.0);
            } else {
                self.held_time += self.sample_rate_i;
                if self.held_time > self.hold_time {
                    self.attenuation = (self.attenuation - self.release_rate).max(0.0);
                }
            }
            *x *= self.attenuation;
        }
        Lectura { valor: self.attenuation }
    }
}

// ------------------------------------- compresor y limitador (compressor-filter.c, limiter-filter.c)

fn gain_coefficient(time_s: f32) -> f32 {
    (-1.0f64 / (FRECUENCIA as f32 * time_s) as f64).exp() as f32
}

struct Compresor {
    attack_gain: f32,
    release_gain: f32,
    threshold: f32,
    slope: f32,
    output_gain: f32,
    envelope: f32,
}

impl Compresor {
    fn new() -> Self {
        Compresor { attack_gain: 0.0, release_gain: 0.0, threshold: 0.0, slope: 0.0, output_gain: 1.0, envelope: 0.0 }
    }

    fn ajustar_compresor(&mut self, relacion: f32, umbral: f32, ataque_ms: i32, liberacion_ms: i32, ganancia: f32) {
        self.threshold = umbral;
        self.attack_gain = gain_coefficient(ataque_ms as f32 / 1000.0);
        self.release_gain = gain_coefficient(liberacion_ms as f32 / 1000.0);
        self.output_gain = db_a_mul(ganancia);
        self.slope = 1.0 - (1.0 / relacion);
    }

    /// El limitador de OBS es este mismo compresor con relación infinita, sin ganancia y
    /// con `ATK_TIME 0.001f` dividido otra vez entre 1000 (1 µs: ataque instantáneo en la práctica).
    fn ajustar_limitador(&mut self, umbral: f32, liberacion_ms: i32) {
        self.threshold = umbral;
        self.attack_gain = gain_coefficient(0.001 / 1000.0);
        self.release_gain = gain_coefficient(liberacion_ms as f32 / 1000.0);
        self.output_gain = 1.0;
        self.slope = 1.0;
    }

    /// `analyze_envelope` + `process_compression` para un canal.
    fn procesar(&mut self, datos: &mut [f32]) -> Lectura {
        let mut env = self.envelope;
        let mut ganancia_min = 1.0f32;
        for x in datos.iter_mut() {
            let env_in = x.abs();
            if env < env_in {
                env = env_in + self.attack_gain * (env - env_in);
            } else {
                env = env_in + self.release_gain * (env - env_in);
            }
            let env_db = mul_a_db(env);
            // f32::min, como fminf, descarta el NaN de 0·∞ (relación 1 con silencio).
            let gain = db_a_mul((self.slope * (self.threshold - env_db)).min(0.0));
            ganancia_min = ganancia_min.min(gain);
            *x *= gain * self.output_gain;
        }
        self.envelope = env;
        Lectura { valor: -mul_a_db(ganancia_min).max(-120.0) }
    }
}

// ------------------------------------------------- eliminación de ruido (noise-suppress-filter.c)

struct Ruido {
    estado: Box<DenoiseState<'static>>,
    entrada: [f32; BLOQUE],
    salida: [f32; BLOQUE],
}

impl Ruido {
    fn new() -> Self {
        Ruido { estado: DenoiseState::new(), entrada: [0.0; BLOQUE], salida: [0.0; BLOQUE] }
    }

    /// `process_rnnoise` a 48 kHz: RNNoise espera muestras en la escala de 16 bits.
    fn procesar(&mut self, datos: &mut [f32]) -> Lectura {
        debug_assert_eq!(datos.len(), BLOQUE);
        for (e, x) in self.entrada.iter_mut().zip(datos.iter()) {
            *e = *x * 32768.0;
        }
        let voz = self.estado.process_frame(&mut self.salida, &self.entrada);
        for (x, s) in datos.iter_mut().zip(self.salida.iter()) {
            *x = *s / 32768.0;
        }
        Lectura { valor: voz }
    }
}

// ------------------------------------------------------------------------------------ cadena

enum Proceso {
    Ruido(Ruido),
    Puerta(Puerta),
    Compresor(Compresor),
}

struct Eslabon {
    activo: bool,
    clave: std::mem::Discriminant<TipoFiltro>,
    proceso: Proceso,
}

/// Los filtros en el orden de la configuración, con su estado entre bloques.
pub struct Cadena {
    eslabones: Vec<Eslabon>,
}

impl Cadena {
    pub fn new(filtros: &[Filtro]) -> Self {
        let mut c = Cadena { eslabones: Vec::new() };
        c.ajustar(filtros);
        c
    }

    /// Aplica una configuración nueva. Si el orden y los tipos no cambian, conserva el estado
    /// (envolventes, puerta abierta, memoria de RNNoise) para que no haya saltos.
    pub fn ajustar(&mut self, filtros: &[Filtro]) {
        let misma_forma = filtros.len() == self.eslabones.len()
            && filtros.iter().zip(&self.eslabones).all(|(f, e)| std::mem::discriminant(&f.tipo) == e.clave);
        if !misma_forma {
            self.eslabones = filtros
                .iter()
                .map(|f| Eslabon {
                    activo: false,
                    clave: std::mem::discriminant(&f.tipo),
                    proceso: match f.tipo {
                        TipoFiltro::Ruido => Proceso::Ruido(Ruido::new()),
                        TipoFiltro::Puerta { .. } => Proceso::Puerta(Puerta::new()),
                        TipoFiltro::Compresor { .. } | TipoFiltro::Limitador { .. } => {
                            Proceso::Compresor(Compresor::new())
                        }
                    },
                })
                .collect();
        }
        for (f, e) in filtros.iter().zip(self.eslabones.iter_mut()) {
            e.activo = f.activo;
            match (&f.tipo, &mut e.proceso) {
                (TipoFiltro::Puerta { umbral_cierre, umbral_apertura, ataque_ms, espera_ms, liberacion_ms }, Proceso::Puerta(p)) => {
                    p.ajustar(*umbral_apertura, *umbral_cierre, *ataque_ms, *espera_ms, *liberacion_ms)
                }
                (TipoFiltro::Compresor { relacion, umbral, ataque_ms, liberacion_ms, ganancia_salida }, Proceso::Compresor(c)) => {
                    c.ajustar_compresor(*relacion, *umbral, *ataque_ms, *liberacion_ms, *ganancia_salida)
                }
                (TipoFiltro::Limitador { umbral, liberacion_ms }, Proceso::Compresor(c)) => {
                    c.ajustar_limitador(*umbral, *liberacion_ms)
                }
                _ => {}
            }
        }
    }

    /// Procesa un bloque de `BLOQUE` muestras y deja en `lecturas` lo de cada filtro
    /// (`None` si está apagado) y en `niveles` el pico que le llega a cada uno (aunque esté
    /// apagado): es lo que la puerta, el compresor y el limitador comparan con su umbral.
    pub fn procesar(&mut self, datos: &mut [f32], lecturas: &mut Vec<Option<Lectura>>, niveles: &mut Vec<f32>) {
        lecturas.clear();
        niveles.clear();
        for e in &mut self.eslabones {
            niveles.push(datos.iter().fold(0.0f32, |a, x| a.max(x.abs())));
            if !e.activo {
                lecturas.push(None);
                continue;
            }
            let l = match &mut e.proceso {
                Proceso::Ruido(r) => r.procesar(datos),
                Proceso::Puerta(p) => p.procesar(datos),
                Proceso::Compresor(c) => c.procesar(datos),
            };
            lecturas.push(Some(l));
        }
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::config::Config;

    fn seno(amplitud: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| amplitud * (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48000.0).sin()).collect()
    }

    #[test]
    fn limitador_no_pasa_del_umbral() {
        let mut c = Compresor::new();
        c.ajustar_limitador(-6.0, 60);
        let mut d = seno(1.0, 48000);
        c.procesar(&mut d);
        let pico = d[24000..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(mul_a_db(pico) <= -5.9, "pico {} dB", mul_a_db(pico));
    }

    #[test]
    fn compresor_4_a_1() {
        // −10 dBFS de pico con umbral −22 y 4:1 → baja 9 dB, más 9 de ganancia ≈ −10.
        let mut c = Compresor::new();
        c.ajustar_compresor(4.0, -22.0, 5, 80, 9.0);
        let mut d = seno(db_a_mul(-10.0), 48000);
        c.procesar(&mut d);
        let pico = d[40000..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let db = mul_a_db(pico);
        assert!((-11.5..=-9.0).contains(&db), "pico {db} dB");
    }

    #[test]
    fn puerta_cierra_y_abre() {
        let mut p = Puerta::new();
        p.ajustar(-40.0, -48.0, 5, 200, 150);
        let mut bajo = seno(db_a_mul(-60.0), 48000);
        p.procesar(&mut bajo);
        assert!(bajo[47000..].iter().all(|x| x.abs() < 1e-6));
        let mut alto = seno(db_a_mul(-20.0), 4800);
        let l = p.procesar(&mut alto);
        assert_eq!(l.valor, 1.0);
    }

    #[test]
    fn cadena_por_defecto_no_da_nan() {
        let cfg = Config::default();
        let mut cadena = Cadena::new(&cfg.perfil().filtros);
        let mut lect = Vec::new();
        let mut silencio = vec![0.0f32; BLOQUE];
        for _ in 0..50 {
            cadena.procesar(&mut silencio, &mut lect, &mut Vec::new());
        }
        assert!(silencio.iter().all(|x| x.is_finite()));
        let mut voz = seno(0.3, BLOQUE);
        cadena.procesar(&mut voz, &mut lect, &mut Vec::new());
        assert!(voz.iter().all(|x| x.is_finite()));
    }
}
