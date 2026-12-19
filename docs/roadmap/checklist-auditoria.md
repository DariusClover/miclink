# Checklist de auditoría de planes de Codex (MicLink)

Revisa primero los cuatro invariantes globales y luego los tres filtros del hito que vayas a ejecutar. Si el plan viola una sola regla global, recházalo antes de que Codex edite archivos.

## Invariantes globales (siempre)

- [x] **Hilo de tiempo real intocable:** Cero heap, mutexes, E/S o DSP dentro del callback `process` de PipeWire y la captura de `oboe`.
- [x] **Compilación local segura para 8 GB de RAM:** Usa `CARGO_BUILD_JOBS=2` en Linux y nunca invoca Gradle ni el NDK de Android en tu máquina.
- [x] **Dependencias limpias sin bloat ni versiones flotantes:** Rechaza GTK, `libappindicator`, Compose, `libopus` o rangos dinámicos en Cargo y Gradle. Hito 4 verificado: `nnnoiseless = "=0.5.2"` sin features por defecto; las restricciones semver previas se conservaron con ambos lockfiles reproducibles. Auditoría sin avisos nuevos; permanece el aviso previo de `basic-toml` en Android.
- [x] **Contratos y lockfiles sincronizados:** Incluye actualizar `crates/miclink-android-core/Cargo.lock` con `cargo metadata` y editar `wire-spec` o `AGENTS.md` si cambia el protocolo. Contrato v2 en `AGENTS.md` y ambos lockfiles verificados con `--locked`.

## Hito 3.2 (Blindaje)

- [x] **Toolchain y runners congelados:** Crea `rust-toolchain.toml` exacto, cambia `ubuntu-latest` por `ubuntu-24.04` y fija versión en `cargo-ndk`.
- [x] **Resiliencia ante reinicios de PipeWire:** Detecta caída del contexto saliendo con error limpio y declara `PartOf=pipewire.service` con `Restart=always`.
- [x] **Sin raspado frágil al fijar micrófono por defecto:** Prioriza `pactl set-default-source miclink.source` por nombre exacto en vez de parsear texto de `wpctl`.

## Hito 4 (DSP)

- [x] **Escala de muestras correcta para nnnoiseless:** Mantiene `f32` en rango de 16 bits (`-32768.0` a `32767.0`), nunca normalizado entre `-1.0` y `1.0`.
- [x] **DenoiseState aislado en el hilo trabajador:** Instanciado en heap por sesión y reconstruido solo al reanudar efectivamente la voz, con bloques fijos de 480 muestras y evaluado en `--release`.
- [x] **Protocolo v2 con rampa anti-clics:** Separa tramas `Control` y `Audio` con aviso ante versión incompatible y aplica rampa de 5 ms al silenciar.

Verificación de la implementación: 46 pruebas superadas (P01–P10, D01–D10,
L01–L10, A01–A07 y nueve pruebas de regresión). En el Celeron 1037U,
el binario `--release` confirmó el tono de 440 Hz, el silencio y la reconexión.
La prueba sintética TCP con RNNoise midió CPU media del 3 % de un núcleo.

Aceptación pendiente: APK v0.2.0 en GitHub Actions, pruebas USB y Bluetooth
con Android y Discord, y medición de p99 en `--release`. PipeWire registró
144 underruns con latencia de cliente de 100 ms y 12 con 10 ms en las pruebas
de silencio, sin huecos de secuencia ni desbordamientos. Se conserva el
umbral de reposición aprobado de 960 muestras.

## Hito 5 (Bandeja)

- [ ] **Bandeja nativa con ksni puro:** Usa StatusNotifierItem por D-Bus con iconos ARGB32 embebidos y cero dependencias GTK.
- [ ] **Instancia única y cambio de modo sin tirar PipeWire:** Aplica lockfile exclusivo y cancela solo la tarea Tokio del transporte al alternar USB y Bluetooth.
- [ ] **Integración de escritorio y paquete Arch:** Instala binario, `miclink.desktop`, `miclink.svg` y unidad systemd en `PKGBUILD` e `install.sh`.

La verificación automatizada de Linux 0.3.0 superó 66 pruebas (54 unitarias
de Linux, 2 de integración y 10 del protocolo). La compilación, Clippy,
el formato y el build release con Rust 1.100.1 y dos jobs finalizaron
correctamente. El árbol resuelve ksni en el SHA aprobado con zbus 6.7.0,
sin GTK, libappindicator, basic-toml ni zbus 5. `cargo audit -D warnings`
terminó con código 0 sobre 175 dependencias. `ldd` resolvió todas las
bibliotecas dinámicas. Se verificaron el tarball release instalado en un
HOME temporal con espacios y el paquete Arch generado con
`makepkg --repackage --nodeps`, incluidos sus recursos y permisos,
`ExecStart`, `RestartPreventExitStatus=75` y los lanzadores validados con
`desktop-file-validate`. `audio.rs` y los proyectos Android y protocolo
permanecen idénticos a la base del hito.

## Reglas de veto inmediato

- Rechaza el plan si toca una lista larga de archivos fuera del hito solicitado o intenta refactorizar transporte ya probado en Discord.
- Rechaza el plan si no incluye un criterio concreto de verificación al final.
- Ante cualquier fallo, responde en modo Plan señalando el punto exacto y exige un borrador revisado antes de autorizar escritura.
