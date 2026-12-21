//! Asistente «Calibrar»: propone umbrales de la puerta y umbral y ganancia del compresor a
//! partir de tres medidas: silencio, los ruidos de siempre (teclado, clics, mechero…) sin
//! hablar, y voz.
//!
//! Trabaja con lo que le llega a cada filtro (los picos de `/api/medidores/flujo`, unos 30 por
//! segundo), que es lo que cada uno compara con su umbral. Ojo: lo que entra en la puerta suele
//! haber pasado ya por la eliminación de ruido, que deja el silencio casi a cero. Ahí la puerta
//! sirve para cortar lo que RNNoise deja pasar (golpes y ruidos secos), así que sus umbrales
//! salen de esos ruidos y de la voz, no del silencio.

use crate::config::{Filtro, TipoFiltro, rangos};

/// Picos (lineales) de cada muestra: `[muestra][filtro]`.
pub struct Medidas {
    pub silencio: Vec<Vec<f32>>,
    pub ruidos: Vec<Vec<f32>>,
    pub voz: Vec<Vec<f32>>,
}

pub struct Propuesta {
    /// Filtros que cambian: índice en el perfil y ajustes nuevos.
    pub cambios: Vec<(usize, TipoFiltro)>,
    /// Lo que cambia, para enseñarlo antes de aplicarlo.
    pub textos: Vec<String>,
    /// Ruido y voz medidos.
    pub resumen: String,
    pub avisos: Vec<String>,
}

/// Nivel al que se quiere la voz normal a la salida del compresor.
const OBJETIVO_DB: f32 = -15.0;
/// Por debajo de esto el silencio no cuenta: con la eliminación de ruido puede quedar casi a cero.
const SUELO_DB: f32 = -70.0;
/// La apertura de la puerta, como mucho tan baja como esto por debajo de la voz normal…
const APERTURA_BAJO_VOZ: f32 = 16.0;
/// …y como poco tan alta como esto por debajo de ella, para no cortar la voz baja.
const APERTURA_MAX_BAJO_VOZ: f32 = 10.0;
/// Distancia entre apertura y clausura.
const HISTERESIS: f32 = 8.0;

fn db(x: f32) -> f32 {
    if x > 0.0 { (20.0 * x.log10()).max(-100.0) } else { -100.0 }
}

fn percentil(v: &[f32], p: f32) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    let mut o = v.to_vec();
    o.sort_by(|a, b| a.total_cmp(b));
    let i = ((o.len() - 1) as f32 * p).round() as usize;
    Some(o[i])
}

fn columna(muestras: &[Vec<f32>], i: usize, desplazamiento: f32) -> Vec<f32> {
    muestras.iter().filter_map(|m| m.get(i)).map(|&x| db(x) + desplazamiento).collect()
}

/// Número en dB para leer: sin «.0» y con el signo menos tipográfico.
fn num(x: f32) -> String {
    format!("{x:.1}").trim_end_matches(".0").replace('-', "−")
}

fn nivel(x: f32) -> String {
    if x <= SUELO_DB { format!("por debajo de {} dB", num(SUELO_DB)) } else { format!("{} dB", num(x.round())) }
}

pub fn proponer(filtros: &[Filtro], m: &Medidas) -> Result<Propuesta, String> {
    if !filtros.iter().any(|f| f.activo && matches!(f.tipo, TipoFiltro::Puerta { .. } | TipoFiltro::Compresor { .. })) {
        return Err("Este perfil no tiene ninguna puerta ni ningún compresor activos: no hay nada que calibrar.".into());
    }
    if m.silencio.len() < 30 || m.voz.len() < 60 {
        return Err("No han llegado bastantes medidas del programa de la bandeja. Vuelve a intentarlo.".into());
    }
    let mut p = Propuesta { cambios: Vec::new(), textos: Vec::new(), resumen: String::new(), avisos: Vec::new() };
    // Lo que cambia la ganancia de un compresor afecta a lo que llega a los filtros de después.
    let mut desplazamiento = 0.0f32;
    let mut compresor_hecho = false;

    for (i, f) in filtros.iter().enumerate() {
        let es_ajustable = f.activo
            && (matches!(f.tipo, TipoFiltro::Puerta { .. }) || (matches!(f.tipo, TipoFiltro::Compresor { .. }) && !compresor_hecho));
        if !es_ajustable {
            continue;
        }
        let silencio = percentil(&columna(&m.silencio, i, desplazamiento), 0.9).unwrap_or(-100.0).max(SUELO_DB);
        // Los golpes y ruidos secos: lo más alto de lo que se oyó sin hablar.
        let ruidos = percentil(&columna(&m.ruidos, i, desplazamiento), 0.95).map(|r| r.max(silencio));
        let todo = columna(&m.voz, i, desplazamiento);
        // Voz: lo que está a menos de 30 dB de lo más alto y por encima del silencio (fuera pausas).
        let alto = percentil(&todo, 0.95).unwrap_or(-100.0);
        let voz: Vec<f32> = todo.iter().copied().filter(|&x| x > (alto - 30.0).max(silencio + 10.0)).collect();
        if (voz.len() as f32) < todo.len() as f32 * 0.25 {
            return Err(format!(
                "Casi no se te ha oído en «{}»: habla más cerca del micro o sube su volumen en Windows, y repite.",
                f.nombre
            ));
        }
        let (v10, v50, v90) = (percentil(&voz, 0.1).unwrap(), percentil(&voz, 0.5).unwrap(), percentil(&voz, 0.9).unwrap());
        if p.resumen.is_empty() {
            p.resumen = format!(
                "Lo que le llega a «{}»: silencio {}, ruidos sin hablar hasta {}, voz normal {}, voz fuerte {}.",
                f.nombre,
                nivel(silencio),
                ruidos.map(nivel).unwrap_or_else(|| "sin medir".into()),
                nivel(v50),
                nivel(v90)
            );
        }
        match &f.tipo {
            TipoFiltro::Puerta { umbral_cierre, umbral_apertura, ataque_ms, espera_ms, liberacion_ms } => {
                // Por encima del silencio y de los ruidos, y referida a la voz normal…
                let minimo = (silencio + 10.0).max(ruidos.map(|r| r + 3.0).unwrap_or(-100.0)).max(v50 - APERTURA_BAJO_VOZ);
                // …pero sin llegar a la voz baja.
                let techo = (v10 - 3.0).min(v50 - APERTURA_MAX_BAJO_VOZ);
                let apertura = if minimo <= techo {
                    minimo
                } else {
                    if ruidos.is_some_and(|r| r + 3.0 > techo) {
                        p.avisos.push(format!(
                            "Algunos ruidos le llegan a «{}» casi tan fuertes como tu voz baja: la puerta no puede separarlos del todo y dejará pasar los más fuertes. Aleja el teclado del micro o acércate tú.",
                            f.nombre
                        ));
                    }
                    techo
                };
                let (a, b) = rangos::PUERTA_DB;
                let apertura = apertura.clamp(a, b).round();
                let cierre = (apertura - HISTERESIS).max(silencio + 2.0).min(apertura - 2.0).clamp(a, b).round();
                if apertura != *umbral_apertura || cierre != *umbral_cierre {
                    p.textos.push(format!(
                        "«{}»: umbral de clausura de {} a {} dB y de apertura de {} a {} dB.",
                        f.nombre,
                        num(*umbral_cierre),
                        num(cierre),
                        num(*umbral_apertura),
                        num(apertura)
                    ));
                    p.cambios.push((
                        i,
                        TipoFiltro::Puerta {
                            umbral_cierre: cierre,
                            umbral_apertura: apertura,
                            ataque_ms: *ataque_ms,
                            espera_ms: *espera_ms,
                            liberacion_ms: *liberacion_ms,
                        },
                    ));
                }
            }
            TipoFiltro::Compresor { relacion, umbral, ataque_ms, liberacion_ms, ganancia_salida } => {
                compresor_hecho = true;
                let r = relacion.max(1.0);
                // Empieza a comprimir justo por debajo de la voz normal: la fuerte baja más.
                let (a, b) = rangos::COMP_UMBRAL;
                let nuevo_umbral = (v50 - 3.0).clamp(a, b).round();
                let comprimido = |x: f32| if x > nuevo_umbral { nuevo_umbral + (x - nuevo_umbral) / r } else { x };
                let (ga, gb) = rangos::COMP_GANANCIA;
                let ganancia = ((OBJETIVO_DB - comprimido(v50)) * 2.0).round() / 2.0;
                let ganancia = ganancia.clamp(ga, gb);
                if ganancia >= gb {
                    p.avisos.push("Tu voz llega muy baja: aun con la ganancia al máximo quedará floja. Sube el volumen del micro en Windows o en la interfaz.".into());
                }
                p.resumen.push_str(&format!(
                    " Con la propuesta, tu voz normal saldría del compresor a unos {} dB y la fuerte a unos {} dB.",
                    num((comprimido(v50) + ganancia).round()),
                    num((comprimido(v90) + ganancia).round())
                ));
                desplazamiento += ganancia - ganancia_salida;
                if nuevo_umbral != *umbral || ganancia != *ganancia_salida {
                    p.textos.push(format!(
                        "«{}»: umbral de {} a {} dB y ganancia de salida de {} a {} dB.",
                        f.nombre,
                        num(*umbral),
                        num(nuevo_umbral),
                        num(*ganancia_salida),
                        num(ganancia)
                    ));
                    p.cambios.push((
                        i,
                        TipoFiltro::Compresor {
                            relacion: *relacion,
                            umbral: nuevo_umbral,
                            ataque_ms: *ataque_ms,
                            liberacion_ms: *liberacion_ms,
                            ganancia_salida: ganancia,
                        },
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(p)
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn lineal(d: f32) -> f32 {
        10f32.powf(d / 20.0)
    }

    fn filtros() -> Vec<Filtro> {
        vec![
            Filtro { nombre: "Puerta".into(), activo: true, tipo: TipoFiltro::por_defecto("puerta").unwrap() },
            Filtro { nombre: "Compresor".into(), activo: true, tipo: TipoFiltro::por_defecto("compresor").unwrap() },
        ]
    }

    fn puerta(p: &Propuesta) -> (f32, f32) {
        let (_, t) = p.cambios.iter().find(|(i, _)| *i == 0).unwrap();
        let TipoFiltro::Puerta { umbral_cierre, umbral_apertura, .. } = t else { panic!() };
        (*umbral_cierre, *umbral_apertura)
    }

    /// Como en la prueba real: tras RNNoise el silencio es casi cero y la voz va de −32 a −19 dB.
    fn medidas_tras_rnnoise(ruido_db: Option<f32>) -> Medidas {
        let silencio = (0..150).map(|_| vec![lineal(-95.0); 2]).collect();
        let ruidos = match ruido_db {
            Some(r) => (0..240).map(|k| vec![lineal(if k % 10 == 0 { r } else { -95.0 }); 2]).collect(),
            None => Vec::new(),
        };
        let voz = (0..300).map(|k| vec![lineal(if k % 6 == 0 { -90.0 } else { -32.0 + (k % 14) as f32 }); 2]).collect();
        Medidas { silencio, ruidos, voz }
    }

    #[test]
    fn tras_rnnoise_la_puerta_va_por_la_voz_y_no_por_el_silencio() {
        let p = proponer(&filtros(), &medidas_tras_rnnoise(None)).unwrap();
        let (cierre, apertura) = puerta(&p);
        // Voz normal ≈ −25: apertura ≈ −41 y clausura 8 por debajo (como el ajuste a oído −48/−40).
        assert!((-44.0..=-36.0).contains(&apertura), "apertura {apertura}");
        assert_eq!(cierre, apertura - HISTERESIS);
    }

    #[test]
    fn la_puerta_queda_por_encima_de_los_ruidos() {
        let p = proponer(&filtros(), &medidas_tras_rnnoise(Some(-42.0))).unwrap();
        let (_, apertura) = puerta(&p);
        assert!(apertura >= -39.5, "apertura {apertura}");
        assert!(p.avisos.is_empty(), "{:?}", p.avisos);
    }

    #[test]
    fn ruidos_tan_fuertes_como_la_voz_avisan() {
        let p = proponer(&filtros(), &medidas_tras_rnnoise(Some(-25.0))).unwrap();
        let (_, apertura) = puerta(&p);
        assert!(apertura <= -32.0 - 3.0 + 1.0, "no debe cortar la voz baja: {apertura}");
        assert!(!p.avisos.is_empty());
    }

    #[test]
    fn compresor_lleva_la_voz_normal_al_objetivo() {
        let m = medidas_tras_rnnoise(None);
        let p = proponer(&filtros(), &m).unwrap();
        let (_, t) = p.cambios.iter().find(|(i, _)| *i == 1).unwrap();
        let TipoFiltro::Compresor { relacion, umbral, ganancia_salida, .. } = t else { panic!() };
        let v50 = -25.0;
        let salida = if v50 > *umbral { umbral + (v50 - umbral) / relacion } else { v50 } + ganancia_salida;
        assert!((salida - OBJETIVO_DB).abs() < 1.5, "salida {salida}");
    }

    #[test]
    fn sin_voz_no_propone_nada() {
        let mut m = medidas_tras_rnnoise(None);
        m.voz = m.silencio.iter().cycle().take(300).cloned().collect();
        assert!(proponer(&filtros(), &m).is_err());
    }
}
