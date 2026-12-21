//! Asistente «Calibrar»: propone umbrales de la puerta y umbral y ganancia del compresor a
//! partir de unos segundos en silencio y otros hablando.
//!
//! Trabaja con lo que le llega a cada filtro (los picos de `/api/medidores/flujo`, unos 30 por
//! segundo), que es lo que cada uno compara con su umbral: lo que entra en la puerta ya ha
//! pasado por la eliminación de ruido, por ejemplo.

use crate::config::{Filtro, TipoFiltro, rangos};

/// Picos (lineales) de cada muestra: `[muestra][filtro]`.
pub struct Medidas {
    pub silencio: Vec<Vec<f32>>,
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

/// Pico al que se quiere llevar la voz fuerte a la salida del compresor (zona amarilla).
const OBJETIVO_DB: f32 = -10.0;
/// Reducción de ganancia que se busca en la voz fuerte.
const REDUCCION_DB: f32 = 6.0;
/// Por debajo de esto el ruido no cuenta: con la eliminación de ruido puede quedar casi a cero.
const SUELO_DB: f32 = -70.0;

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

fn num(x: f32) -> String {
    format!("{x:.1}").trim_end_matches(".0").replace('-', "−")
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
        if !f.activo {
            continue;
        }
        let silencio = columna(&m.silencio, i, desplazamiento);
        let todo = columna(&m.voz, i, desplazamiento);
        let ruido = percentil(&silencio, 0.9).unwrap_or(-100.0).max(SUELO_DB);
        let voz: Vec<f32> = todo.iter().copied().filter(|&x| x > ruido + 10.0).collect();
        let es_ajustable = matches!(f.tipo, TipoFiltro::Puerta { .. }) || (matches!(f.tipo, TipoFiltro::Compresor { .. }) && !compresor_hecho);
        if !es_ajustable {
            continue;
        }
        if (voz.len() as f32) < todo.len() as f32 * 0.25 {
            return Err(format!(
                "Casi no se te ha oído en «{}»: habla más cerca del micro o sube su volumen en Windows, y repite.",
                f.nombre
            ));
        }
        let (v10, v50, v90) = (percentil(&voz, 0.1).unwrap(), percentil(&voz, 0.5).unwrap(), percentil(&voz, 0.9).unwrap());
        if p.resumen.is_empty() {
            p.resumen = format!(
                "Medido a la entrada de «{}»: ruido de fondo {} dB, voz normal {} dB, voz fuerte {} dB.",
                f.nombre,
                if ruido <= SUELO_DB { format!("por debajo de {}", num(SUELO_DB)) } else { num(ruido.round()) },
                num(v50.round()),
                num(v90.round())
            );
        }
        match &f.tipo {
            TipoFiltro::Puerta { umbral_cierre, umbral_apertura, ataque_ms, espera_ms, liberacion_ms } => {
                if v10 - ruido < 12.0 {
                    p.avisos.push(format!(
                        "En «{}» hay poca distancia entre el ruido de fondo y tu voz más baja: la puerta puede cortar el final de algunas palabras.",
                        f.nombre
                    ));
                }
                let (a, b) = rangos::PUERTA_DB;
                let apertura = (ruido + 10.0).min(v10 - 6.0).max(ruido + 4.0).clamp(a, b).round();
                let cierre = (apertura - 6.0).max(ruido + 2.0).min(apertura - 2.0).clamp(a, b).round();
                if apertura != *umbral_apertura || cierre != *umbral_cierre {
                    p.textos.push(format!(
                        "«{}»: umbral de clausura {} → {} dB, de apertura {} → {} dB.",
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
                let pendiente = 1.0 - 1.0 / relacion.max(1.0);
                let (a, b) = rangos::COMP_UMBRAL;
                let nuevo_umbral = if pendiente > 0.01 { (v90 - REDUCCION_DB / pendiente).clamp(a, b).round() } else { *umbral };
                let reduccion = ((v90 - nuevo_umbral) * pendiente).max(0.0);
                let (ga, gb) = rangos::COMP_GANANCIA;
                let ganancia = ((OBJETIVO_DB - (v90 - reduccion)) * 2.0).round() / 2.0;
                let ganancia = ganancia.clamp(ga, gb);
                if ganancia >= gb {
                    p.avisos.push("Tu voz llega muy baja: aun con la ganancia al máximo quedará floja. Sube el volumen del micro en Windows o en la interfaz.".into());
                }
                desplazamiento += ganancia - ganancia_salida;
                if nuevo_umbral != *umbral || ganancia != *ganancia_salida {
                    p.textos.push(format!(
                        "«{}»: umbral {} → {} dB, ganancia de salida {} → {} dB.",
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

    /// Ruido a −60 dB; voz entre −36 y −18 dB.
    fn medidas() -> Medidas {
        let silencio = (0..150).map(|k| vec![lineal(-60.0 - (k % 3) as f32); 2]).collect();
        let voz = (0..300).map(|k| vec![lineal(-36.0 + (k % 19) as f32); 2]).collect();
        Medidas { silencio, voz }
    }

    #[test]
    fn puerta_entre_ruido_y_voz() {
        let p = proponer(&filtros(), &medidas()).unwrap();
        let (_, t) = p.cambios.iter().find(|(i, _)| *i == 0).unwrap();
        let TipoFiltro::Puerta { umbral_cierre, umbral_apertura, .. } = t else { panic!() };
        assert!(*umbral_cierre > -60.0 && *umbral_apertura < -36.0, "{umbral_cierre} {umbral_apertura}");
        assert!(umbral_apertura > umbral_cierre);
    }

    #[test]
    fn compresor_lleva_la_voz_fuerte_al_objetivo() {
        let p = proponer(&filtros(), &medidas()).unwrap();
        let (_, t) = p.cambios.iter().find(|(i, _)| *i == 1).unwrap();
        let TipoFiltro::Compresor { relacion, umbral, ganancia_salida, .. } = t else { panic!() };
        let v90 = -36.0 + 16.0;
        let salida = umbral + (v90 - umbral) / relacion + ganancia_salida;
        assert!((salida - OBJETIVO_DB).abs() < 1.0, "salida {salida}");
    }

    #[test]
    fn sin_voz_no_propone_nada() {
        let mut m = medidas();
        m.voz = m.silencio.iter().cycle().take(300).cloned().collect();
        assert!(proponer(&filtros(), &m).is_err());
    }
}
