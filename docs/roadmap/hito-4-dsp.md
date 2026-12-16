# Hito 4: Cadena DSP de voz y silencio remoto

> Nota para Codex: revisa primero el estado actual del repositorio en modo Plan antes de editar código y adapta rutas o versiones que hayan cambiado.

Usa $miclink-binary-protocol, $rust-rt-audio-pipewire, $android-rust-uniffi y $low-ram-rust-ci para implementar el Hito 4: cadena DSP en Linux (silencio, ganancia por software y supresión de ruido con nnnoiseless) y botón de silencio remoto desde Android. No implementes todavía el icono de bandeja del sistema.

1. Evolución de protocolo a v2 (`crates/miclink-proto`):
   - Incrementa la versión del protocolo a `2` y actualiza `references/wire-spec.md` (o `AGENTS.md` si `.agents` está en solo lectura).
   - Agrega soporte explícito para diferenciar tramas de audio PCM (`Audio`) y tramas ligeras de control (`Control`, empezando por `MuteState(bool)`), validando tamaño máximo antes de reservar memoria.
   - Mantén el aviso claro cuando llegue una trama con versión distinta a `2`.
   - Añade pruebas unitarias para round-trip de tramas de control intercaladas con tramas de audio partidas en lecturas parciales.

2. Estado de control y cadena DSP en Linux (`crates/miclink-linux`):
   - Crea una estructura compartida `AudioControl` basada en atómicos (`local_muted: AtomicBool`, `remote_muted: AtomicBool`, `rnnoise_enabled: AtomicBool`, `gain_mdb: AtomicI32` en milidecibelios, con rango seguro de -24000 a +18000). Este diseño desacoplará el motor de audio para que una bandeja del sistema futura solo manipule estos atómicos.
   - Añade la dependencia `nnnoiseless` (Rust puro) en `crates/miclink-linux`.
   - Procesa el audio exclusivamente en el hilo trabajador que alimenta el `ringbuf` SPSC, nunca dentro del callback `process` de PipeWire.
   - Instancia `DenoiseState::new()` una única vez en el hilo trabajador. Acumula bloques exactos de `DenoiseState::FRAME_SIZE` (480 muestras = 10 ms a 48 kHz mono).
   - CRÍTICO: convierte `i16` a `f32` manteniendo la escala de 16 bits (`-32768.0..=32767.0`) que exige `nnnoiseless`, nunca `-1.0..=1.0`.
   - Aplica la cadena en orden: RNNoise (si está activo) -> ganancia lineal desde `gain_mdb` con recorte seguro a `[-32768.0, 32767.0]` (o limitador suave `tanh` opcional para evitar distorsión dura) -> rampa lineal de 5 ms (240 muestras) en transiciones de silencio (`local_muted || remote_muted`) para evitar chasquidos audibles.
   - Agrega flags CLI iniciales en `serve`, `usb` y `bt`: `--rnnoise`, `--gain-db <valor>` (por defecto `0.0`) y `--muted`. Imprime en consola cuando cambie el estado de silencio remoto recibido desde Android.
   - Agrega pruebas unitarias del procesador DSP verificando: ganancia unitaria sin alteración, límite sin desbordamiento de `i16`, rampa de silencio sin saltos bruscos y procesamiento de un frame válido con `nnnoiseless` sin salida en silencio absoluto.

3. Silencio remoto en Android (`crates/miclink-android-core` y `android-app`):
   - Expón `set_muted(muted: bool)` en UniFFI y refleja el estado actual en `get_stats()`.
   - Cuando el usuario pulse Silenciar en Android, envía una trama de control `MuteState(true)` hacia Linux tanto por TCP (USB) como por la cola externa (Bluetooth), y mientras esté silenciado envía silencios o keepalives espaciados para mantener viva la conexión reduciendo tráfico inalámbrico. Al desactivar silencio, envía `MuteState(false)` y reanuda las tramas PCM.
   - Mantén intacta la regla de cero asignaciones y cero mutexes dentro del callback de `oboe`.
   - En `MainActivity` añade un botón claro de Silenciar / Activar micrófono que funcione durante la transmisión y refleje visualmente el estado en la pantalla y en el texto de la notificación persistente del `ForegroundService`.

4. Validación local segura:
   - No compiles NDK ni Gradle en local.
   - Sincroniza `crates/miclink-android-core/Cargo.lock` con `cargo metadata --manifest-path crates/miclink-android-core/Cargo.toml --format-version 1 > /dev/null`.
   - Ejecuta `CARGO_BUILD_JOBS=2 cargo clippy --workspace -- -D warnings` y `CARGO_BUILD_JOBS=2 cargo test --workspace`.
   - Advierte explícitamente en tu resumen final que las pruebas reales de `nnnoiseless` en Linux deben hacerse compilando con `--release` para evaluar el uso real de CPU.
