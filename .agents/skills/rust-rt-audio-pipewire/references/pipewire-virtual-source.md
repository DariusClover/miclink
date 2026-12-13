# Fuente virtual PipeWire

## Hilos y propiedad

- Un `std::thread` crea `MainLoopBox`, `ContextBox`, core, stream y listeners y ejecuta el loop. Conserva sus propietarios y el receptor adjunto hasta terminar el loop. Libera listeners y stream antes del core y contexto, y el loop al final.
- Tokio recibe y decodifica audio fuera del hilo de PipeWire. Envía comandos de configuración, arranque y cierre a través de `pipewire::channel`. Adjunta su receptor al loop antes de publicar el inicio de la sesión. El receptor de control puede ejecutar operaciones ajenas a tiempo real.
- Antes de activar el stream, reserva un `ringbuf` SPSC lock-free y separa productor y consumidor. Un único productor Tokio escribe muestras o frames completos ya convertidos al formato negociado. `process` posee el consumidor. Con `RT_PROCESS`, PipeWire puede invocar `process` desde su hilo de datos RT, independiente del hilo que posee los objetos de control.
- Acota ambos buffers. El jitter buffer puede descartar tramas viejas antes de entregar PCM. Si el ring SPSC está lleno, el productor cuenta y omite el bloque entrante para preservar la propiedad exclusiva del cursor de lectura. Cambia el ring o su formato mediante una parada y reactivación coordinadas fuera del callback.

## Nodo y formato

- Define `media.type=Audio`, `media.category=Capture`, `media.class=Audio/Source` y `node.name=miclink.source` o un nombre explícito y estable. Usa `node.virtual=true` para identificar la fuente virtual.
- La fuente produce muestras hacia el grafo. Conecta el stream con dirección `Output`, sin fijar como objetivo un micrófono físico, y usa `StreamFlags::RT_PROCESS | StreamFlags::MAP_BUFFERS`.
- Negocia formato SPA de PCM, tasa, canales y layout. Deja la conversión antes del ring. Si cambia el formato, detén el intercambio y rearma los buffers fuera de RT; no publiques datos con el layout anterior.

## Callback y verificación

- Obtén un buffer mapeado, limita el trabajo al mínimo entre la capacidad y las muestras solicitadas y opera por frames completos. Si no hay buffer o memoria mapeada, registra la incidencia en un contador atómico y vuelve. Completa el bloque con silencio ante underrun y aumenta un contador atómico con orden relajado. Ambos contadores son locales a la salida.
- Actualiza offset, stride y tamaño del chunk según los bytes realmente escritos y devuelve el buffer con la API del stream. Revisa también las llamadas indirectas. Ninguna puede asignar o liberar heap, adquirir mutexes, hacer E/S, llamar a `println!` ni esperar por otro hilo.
- Inspecciona la fuente desde una sesión de usuario con `scripts/check-pipewire-node.sh miclink.source` (ruta relativa a la skill). Graba con `pw-record --target miclink.source /tmp/miclink-test.wav` y comprueba señal, frecuencia, canales y silencio al cortar los datos. Vuelve a conectar y detén la fuente para comprobar que se retira del grafo sin bloquear el proceso.
- Si el nodo queda en pausa, conecta un cliente de captura y observa el estado del stream desde control. Si los buffers carecen de datos mapeados, inspecciona los parámetros de negociación y la memoria que ofrece el grafo.

[Canal de pipewire-rs](https://pipewire.pages.freedesktop.org/pipewire-rs/pipewire/channel/index.html) · [Flags del stream](https://pipewire.pages.freedesktop.org/pipewire-rs/pipewire_sys/)
