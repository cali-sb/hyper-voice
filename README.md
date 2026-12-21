# Hyper Voice

Sustituye a OBS para tener el micro con filtros en programas como Discord, TeamSpeak u otros
sin tener OBS abierto. Captura el micro, le aplica los filtros y manda la voz a **CABLE Input**
(VB-CABLE); los programas usan **CABLE Output** como micro.

```
Focusrite «Analogue 1 + 2» → Hyper Voice (ruido → puerta → compresor → limitador) → CABLE Input
                                                                                    ↓
                                               TeamSpeak / OBS / Discord… ← CABLE Output
```

![Ventana de ajustes de Hyper Voice](docs/ajustes.png)

## Ligero

Medido en el mismo PC (Ryzen 7 9800X3D, 16 hilos) con la misma cadena de filtros (eliminación de
ruido, puerta, compresor y limitador), durante un minuto cada caso:

| | RAM en uso | CPU (% de un núcleo) | GPU |
|---|---|---|---|
| **Hyper Voice, ventana cerrada** (solo la bandeja) | **19,7 MB** | **0,9 %** | 0 % |
| Hyper Voice, ventana de ajustes abierta (motor + ventana) | 104 MB (20 + 84) | 9,3 % (1,2 + 8,1) | 0,8 % |
| OBS Studio (abierto con sus escenas, que es como se usaba para el micro) | ~400 MB (más de 1 GB reservado) | — | — |

- **CPU:** con la ventana cerrada, menos del 1 % de un solo núcleo (0,06 % del procesador
  entero), con la eliminación de ruido incluida.
- La ventana de ajustes es un proceso aparte: se redibuja unas 30 veces por segundo para mover
  los medidores y las gráficas, y por eso gasta más, pero solo mientras está abierta. Al cerrarla
  se libera todo; el motor gasta lo mismo con ella abierta que cerrada. En un minuto de medición
  ninguno de los dos creció en memoria.
- Un único exe de ~9 MB, sin instalador ni dependencias (salvo VB-CABLE).
- Sin navegador incrustado, sin servicios en segundo plano y sin conexiones a Internet.

## Primeros pasos

Hyper Voice es **portable**: un solo `hyper-voice.exe`, sin instalador. Funciona en Windows 10 y
11 de 64 bits. La configuración se guarda en `%APPDATA%\hyper-voice`.

1. **Instala VB-CABLE** (gratuito) desde [vb-audio.com/Cable](https://vb-audio.com/Cable/):
   descomprime el zip, ejecuta `VBCABLE_Setup_x64.exe` como administrador, pulsa
   *Install Driver* y **reinicia el PC**. Es lo único que se instala de verdad (más abajo,
   por qué hace falta).
2. **Descarga `hyper-voice.exe`** de la última versión en
   [Releases](https://github.com/cali-sb/hyper-voice/releases/latest) y déjalo en una carpeta
   fija, por ejemplo `%LOCALAPPDATA%\Programs\HyperVoice`. Ábrelo. Como no está firmado,
   Windows puede avisar la primera vez: *Más información → Ejecutar de todas formas*.
3. Aparece un **icono de micro en la bandeja** (junto al reloj): verde = funcionando, rojo =
   silenciado, gris = falta algo. Un clic abre los ajustes; si falta VB-CABLE, se abren solos
   y lo explican.
4. En los ajustes, abajo a la izquierda (**Entrada del perfil → Micro**), elige tu micro. Si va a la entrada 1 de una interfaz de
   dos entradas (Focusrite, Behringer…), pon **Canales → Entrada 1**: el modo «Mono» hace la
   media de las dos, como OBS, y baja la voz 6 dB.
5. **Ajusta los filtros.** Los que trae son para un Shure SM7B en una Focusrite (el compresor
   sube 9 dB); con otro micro pueden quedar fuertes. Si ya tenías filtros en OBS, pulsa
   **Importar de OBS**. Si no, pulsa **Calibrar**: silencio, los ruidos de siempre sin hablar
   y tu voz (unos 35 segundos en total), y propone los umbrales de la puerta y el umbral y la
   ganancia del compresor (no cambia nada hasta que pulsas «Aplicar»). Después afínalo de oído
   con **Escucharme**.
6. En **TeamSpeak, Discord, OBS…** elige **CABLE Output** como micrófono y apaga su supresión de
   ruido propia (Krisp en Discord, por ejemplo) para no filtrar la voz dos veces.
7. Opcional: **Arrancar con Windows** (abajo a la derecha de los ajustes; si luego mueves el
   exe, vuelve a marcarlo), atajos de teclado (`Ctrl+Alt+M` silencia) y el plugin del Stream Deck
   (`com.cali.hypervoice.streamDeckPlugin`, doble clic para instalarlo).

Para oírte a ti mismo con los filtros puestos, enciende **Escucharme** (abajo a la derecha) y
elige tus cascos.

### Por qué hace falta VB-CABLE

Para que TeamSpeak o Discord vean un micro nuevo, ese micro tiene que existir en Windows como
dispositivo de audio, y eso solo lo puede crear un **driver**. Windows solo carga drivers
firmados por Microsoft: hace falta una cuenta de empresa con un certificado EV, que cuesta
unos cientos de euros al año. La única forma de evitarlo es poner Windows en *modo de prueba*,
que baja la seguridad del sistema y que los antitrampas de los juegos (EasyAntiCheat, Vanguard…)
no aceptan. VB-CABLE es un driver ya firmado que hace justo eso: un altavoz falso («CABLE Input»)
conectado a un micro falso («CABLE Output»). Hyper Voice manda la voz al primero y los
programas la recogen del segundo.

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
  orden de la lista es la prioridad (botones Subir y Bajar, junto al nombre del perfil).

Elegir un perfil a mano (ventana, menú de la bandeja, atajo «siguiente perfil», Stream Deck)
se respeta hasta el siguiente cambio de micros. Los micros se revisan cada 2 s.

Las configuraciones de antes de los perfiles se convierten solas en el perfil «Micro principal».

## Uso

- **Bandeja:** clic izquierdo abre los ajustes; clic derecho, menú con silenciar, escucharme,
  cada filtro, arrancar con Windows y salir. Icono verde = activo, rojo = silenciado, gris = sin
  micro o sin CABLE (el motivo en el tooltip).
- **Ajustes** (`hyper-voice.exe --ajustes`, proceso aparte), una ventana apaisada:
  - arriba, el botón de silencio, los medidores de entrada y salida y el perfil activo;
  - en el centro, la cadena de filtros en columnas, en el orden en que pasa la voz (de
    izquierda a derecha; con más de cuatro, la fila se desplaza). Cada filtro tiene su
    interruptor, su nombre editable, el menú «•••» para moverlo o quitarlo, una gráfica y sus
    ajustes con los nombres de OBS;
  - abajo, la entrada del perfil (nombre, prioridad, micro y canales), la salida y Escucharme;
    en la barra de estado, los atajos y «Arrancar con Windows».

  «Importar de OBS» copia el micro y los filtros de «Mic/Aux» de la colección activa.
- **Gráficas:** la de la eliminación de ruido es la probabilidad de voz de RNNoise en los
  últimos segundos. Las de la puerta, el compresor y el limitador son su curva de entrada y
  salida (de −60 a 0 dB) con los umbrales en sus colores (en la puerta, roja = clausura y verde =
  apertura; en el compresor y el limitador, azul = umbral) y un punto blanco en el nivel que
  entra ahora; abajo a la derecha, lo que está haciendo (abierta o cerrada, dB que quita).
- **Calibrar:** mide, a la entrada de cada filtro, el silencio (5 s), los ruidos de siempre sin
  hablar (8 s: teclado, clics, mechero, el vaso…) y la voz (10 s), y propone:
  - puerta: apertura por encima de esos ruidos y unos 16 dB por debajo de tu voz normal (sin
    llegar a tu voz más baja), y clausura 8 dB por debajo. No se fija en el silencio: tras la
    eliminación de ruido queda casi a cero, y lo que la puerta tiene que cortar son los ruidos
    secos que RNNoise deja pasar;
  - compresor: umbral 3 dB por debajo de tu voz normal y ganancia para que esta salga a unos
    −15 dB; la voz fuerte se comprime más y queda pareja.
  Enseña lo que cambiaría y solo lo aplica si se acepta.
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
| GET | `/api/medidores/flujo` | lo mismo cada 33 ms por una sola conexión (`Connection: Upgrade`, `Upgrade: hv-medidores`); lo usa la ventana de ajustes |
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
- La ventana de ajustes es otro proceso (egui con OpenGL): mientras está abierta usa unos
  84 MB y el 8 % de un núcleo; cerrada no ocupa nada. Los medidores se reciben por una
  conexión abierta, no con 30 peticiones por segundo. El programa de la bandeja ronda los
  20 MB de RAM y menos del 1 % de un núcleo (cifras en «Ligero»).

## Licencia

GPL-2.0-or-later, por llevar código traducido de OBS Studio.
