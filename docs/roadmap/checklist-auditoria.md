# Checklist de auditoría de planes de Codex (MicLink)

Revisa primero los cuatro invariantes globales y luego los tres filtros del hito que vayas a ejecutar. Si el plan viola una sola regla global, recházalo antes de que Codex edite archivos.

## Invariantes globales (siempre)

- [ ] **Hilo de tiempo real intocable:** Cero heap, mutexes, E/S o DSP dentro del callback `process` de PipeWire y la captura de `oboe`.
- [ ] **Compilación local segura para 8 GB de RAM:** Usa `CARGO_BUILD_JOBS=2` en Linux y nunca invoca Gradle ni el NDK de Android en tu máquina.
- [ ] **Dependencias limpias sin bloat ni versiones flotantes:** Rechaza GTK, `libappindicator`, Compose, `libopus` o rangos dinámicos en Cargo y Gradle.
- [ ] **Contratos y lockfiles sincronizados:** Incluye actualizar `crates/miclink-android-core/Cargo.lock` con `cargo metadata` y editar `wire-spec` o `AGENTS.md` si cambia el protocolo.

## Hito 3.2 (Blindaje)

- [ ] **Toolchain y runners congelados:** Crea `rust-toolchain.toml` exacto, cambia `ubuntu-latest` por `ubuntu-24.04` y fija versión en `cargo-ndk`.
- [ ] **Resiliencia ante reinicios de PipeWire:** Detecta caída del contexto saliendo con error limpio y declara `PartOf=pipewire.service` con `Restart=always`.
- [ ] **Sin raspado frágil al fijar micrófono por defecto:** Prioriza `pactl set-default-source miclink.source` por nombre exacto en vez de parsear texto de `wpctl`.

## Hito 4 (DSP)

- [ ] **Escala de muestras correcta para nnnoiseless:** Mantiene `f32` en rango de 16 bits (`-32768.0` a `32767.0`), nunca normalizado entre `-1.0` y `1.0`.
- [ ] **DenoiseState aislado en el hilo trabajador:** Instanciado una sola vez en heap con bloques fijos de 480 muestras y evaluado en `--release`.
- [ ] **Protocolo v2 con rampa anti-clics:** Separa tramas `Control` y `Audio` con aviso ante versión incompatible y aplica rampa de 5 ms al silenciar.

## Hito 5 (Bandeja)

- [ ] **Bandeja nativa con ksni puro:** Usa StatusNotifierItem por D-Bus con iconos ARGB32 embebidos y cero dependencias GTK.
- [ ] **Instancia única y cambio de modo sin tirar PipeWire:** Aplica lockfile exclusivo y cancela solo la tarea Tokio del transporte al alternar USB y Bluetooth.
- [ ] **Integración de escritorio y paquete Arch:** Instala binario, `miclink.desktop`, `miclink.svg` y unidad systemd en `PKGBUILD` e `install.sh`.

## Reglas de veto inmediato

- Rechaza el plan si toca una lista larga de archivos fuera del hito solicitado o intenta refactorizar transporte ya probado en Discord.
- Rechaza el plan si no incluye un criterio concreto de verificación al final.
- Ante cualquier fallo, responde en modo Plan señalando el punto exacto y exige un borrador revisado antes de autorizar escritura.
