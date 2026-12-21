# Hyper Voice

*Vozarrón*, en inglés: los filtros de OBS para el micro, sin OBS. Antes se llamaba «mic-filtros».

Sustituye a OBS para tener el micro con filtros en TeamSpeak (o en cualquier programa) sin
tener OBS abierto. Captura el micro, le aplica los filtros y manda la voz a **CABLE Input**
(VB-CABLE); los programas usan **CABLE Output** como micro.

```
Focusrite «Analogue 1 + 2» → Hyper Voice (ruido → puerta → compresor → limitador) → CABLE Input
                                                                                    ↓
                                               TeamSpeak / OBS / Discord… ← CABLE Output
```

![Ventana de ajustes de Hyper Voice](docs/ajustes.png)

## Descarga

Es **portable**: un solo `hyper-voice.exe`, sin instalador. Se pone en cualquier carpeta y se
arranca; la configuración se guarda en `%APPDATA%\hyper-voice`. Solo hace falta tener instalado
[VB-CABLE](https://vb-audio.com/Cable/) (gratuito).

En [Releases](../../releases) están `hyper-voice.exe` y el plugin del Stream Deck
(`com.cali.hypervoice.streamDeckPlugin`: doble clic para instalarlo). Windows 10 u 11 de 64 bits.

«Arrancar con Windows» apunta a la ruta desde la que se marcó: si se mueve el exe, hay que
volver a marcarlo.

## Filtros iguales que en OBS

Los cuatro filtros están traducidos línea a línea del código de OBS 33
(`plugins/obs-filters`: `noise-suppress-filter.c`, `noise-gate-filter.c`,
`compressor-filter.c`, `limiter-filter.c`), con los mismos parámetros, rangos, pasos, valores
por defecto y nombres en español. Los mismos números dan el mismo resultado:

| Filtro | Parámetros (como en OBS) |
|---|---|
| Eliminación de ruido | RNNoise (el método por defecto de OBS; misma red de 2018 vía `nnnoiseless`) |
| Puerta anti-ruidos | umbral de clausura y de apertura (−96…0 dB), ataque, espera y liberación (0…10 000 ms) |
| Compresor | relación (1…32, paso 0,5), umbral (−60…0 dB), ataque (1…500 ms), liberar (1…1000 ms), ganancia de salida (−32…32 dB) |
| Limitador | umbral (−60…0 dB), liberar (1…1000 ms); ataque fijo de OBS (prácticamente instantáneo) |

También se reproduce el «Mono» de OBS: la **media** de los canales. Con el SM7B solo en la
entrada 1 de la Focusrite eso deja la voz 6 dB por debajo de la señal de la entrada; es lo que
hace OBS, y por eso es el valor por defecto. «Solo la entrada 1» evita esa bajada (hay que
reajustar umbrales y ganancia si se usa).

Diferencias conscientes con OBS:

- Cambiar un ajuste no reinicia el filtro (OBS cierra la puerta en cada cambio).
- Sin «fuente de atenuación» (sidechain) en el compresor ni Speex/NVIDIA en el ruido.
- Siempre a 48 kHz (la frecuencia de OBS); Windows convierte si el micro va a otra.

## Perfiles

Cada perfil es un micro con sus canales y sus filtros; la salida (CABLE), el silencio, la
escucha y los atajos son comunes. «Nuevo» copia el perfil actual (con el micro predeterminado)
para ajustarlo al otro micro.

Con «Cambiar solo según el micro conectado» (activado por defecto):

- al conectar un micro que tiene perfil, se pasa a ese perfil;
- si se desconecta el micro del perfil activo, se pasa al primero de la lista cuyo micro esté
  conectado (un perfil con «Predeterminado de Windows» siempre cuenta como conectado). El
  orden de la lista es la prioridad (botones Subir y Bajar).

Elegir un perfil a mano (ventana, menú de la bandeja, atajo «siguiente perfil», Stream Deck)
se respeta hasta el siguiente cambio de micros. Los micros se revisan cada 2 s.

Las configuraciones de antes de los perfiles se convierten solas en el perfil «Micro principal».

## Uso

- **Bandeja:** clic izquierdo abre los ajustes; clic derecho, menú con silenciar, escucharme,
  cada filtro, arrancar con Windows y salir. Icono verde = activo, rojo = silenciado, gris = sin
  micro o sin CABLE (el motivo en el tooltip).
- **Ajustes** (`hyper-voice.exe --ajustes`, proceso aparte): medidores de entrada y salida, lo
  que hace cada filtro en directo (probabilidad de voz, puerta abierta o cerrada, dB que quitan
  el compresor y el limitador), orden de los filtros, añadir o quitar, dispositivos, escucha y
  atajos. «Importar de OBS» copia el micro y los filtros de «Mic/Aux» de la colección activa.
- **Escucharme:** manda la voz filtrada a unos cascos o altavoces, con su volumen.
- **Atajos globales:** silenciar (por defecto `Ctrl+Alt+M`), escucharme y siguiente perfil.
- **Stream Deck:** plugin `streamdeck/com.cali.hypervoice.sdPlugin` con cuatro acciones (Silenciar micro, Escucharme, Perfil —uno concreto o «Siguiente»— y
  Filtro, por su posición en el perfil en uso). Las teclas muestran el
  estado real. Instalación: enlace de la carpeta en
  `%APPDATA%\Elgato\StreamDeck\Plugins` y reiniciar el Stream Deck:
  `New-Item -ItemType Junction -Path "$env:APPDATA\Elgato\StreamDeck\Plugins\com.cali.hypervoice.sdPlugin" -Target "D:\IT\hyper-voice\streamdeck\com.cali.hypervoice.sdPlugin"`.
  Las imágenes salen de `streamdeck/iconos.ps1`.

Configuración en `%APPDATA%\hyper-voice\config.json` y registro en `hyper-voice.log` (misma
carpeta). Arrancar con Windows = valor `HyperVoice` en `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

## API local (`http://127.0.0.1:47632`)

| Método | Ruta | |
|---|---|---|
| GET | `/api/estado[?desde=N]` | configuración, dispositivos y versión; con `desde` espera hasta 25 s a que cambie |
| GET | `/api/medidores` | picos desde la lectura anterior (entrada, salida, cada filtro) |
| GET | `/api/dispositivos` | entradas y salidas de audio |
| POST | `/api/config` | configuración completa (JSON) |
| POST | `/api/silencio/{alternar,activar,desactivar}` | |
| POST | `/api/escucha/alternar` | |
| POST | `/api/filtro/{n}/alternar` | filtro `n` del perfil en uso (desde 0) |
| POST | `/api/perfil/{n}/activar` | desde 0 |
| POST | `/api/perfil/siguiente` | |
| POST | `/api/importar-obs` | al perfil en uso; `{"ruta": …, "fuente": …}` opcionales |

Los POST exigen la cabecera `X-Hyper-Voice: 1` (una web no puede mandarla sin consulta previa,
que se rechaza) y solo se acepta `Host: 127.0.0.1:47632` o `localhost:47632`.

## Compilar e instalar

Rust (toolchain MSVC) y las Build Tools de Visual Studio con C++.

```powershell
cargo test                                   # pruebas de los filtros
powershell -ExecutionPolicy Bypass -File instalar.ps1   # compila y copia a %LOCALAPPDATA%\Programs\hyper-voice
```

## Diseño

- Un hilo captura (WASAPI compartido por eventos, conversión automática a 48 kHz en coma
  flotante, prioridad MMCSS «Pro Audio»), pasa la cadena en bloques de 10 ms y deja la voz en
  dos colas sin bloqueos (`rtrb`): una para CABLE Input y otra para la escucha.
- Cada salida tiene su hilo; mantiene unos 20 ms en cola y tira o rellena si los relojes de
  los dos dispositivos se separan.
- Si se desenchufa algo, cada hilo reintenta cada 2 s.
- La ventana de ajustes es otro proceso (egui con OpenGL): mientras está abierta ocupa
  ~150 MB por el driver gráfico; cerrada no ocupa nada. El programa de la bandeja ronda los
  20 MB de RAM y menos del 1 % de un núcleo.

## Licencia

GPL-2.0-or-later, por llevar código traducido de OBS Studio.
