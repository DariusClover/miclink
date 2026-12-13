---
name: low-ram-rust-ci
description: >-
  Usa esta skill para preparar builds Rust en Linux con 8 GB, ajustar jobs
  o mold, aislar el NDK del workspace o diseñar los jobs de release Android
  con cargo-ndk y Gradle. Use for low-memory Rust builds, linker setup,
  workspace exclusions, or GitHub Actions release builds. Excluye tareas
  limitadas a APIs UniFFI, permisos Android, audio, protocolo o transporte.
---

# Builds locales de bajo consumo y CI

1. Confirma los miembros y exclusiones de Cargo. Ejecuta las verificaciones del archivo de gobierno con `CARGO_BUILD_JOBS=2`. Ejecuta `cargo check` antes de cualquier `cargo build`.
2. En Linux x86_64 usa Clang con `mold` según la configuración del repositorio. Mantén `miclink-android-core` fuera de la compilación local por defecto.
3. Diseña el release de GitHub Actions con [la matriz de CI](references/ci-matrix.md). Separa las verificaciones del host del build Android con `cargo-ndk`, el generador UniFFI y Gradle.
4. Verifica membresía, logs y artefactos de cada job. Comprueba la alineación ELF y APK antes de publicar.

En GitHub Actions está prohibido usar `android-actions/setup-android@v3` porque intenta instalar el paquete obsoleto `tools`. Configura el SDK con el `sdkmanager` de `$ANDROID_HOME/cmdline-tools`. Prioriza `ANDROID_NDK_ROOT`, seguido de `ANDROID_NDK_LATEST_HOME` y del NDK instalado más reciente en `$ANDROID_HOME/ndk`. Exporta la ruta seleccionada en `ANDROID_NDK`, `ANDROID_NDK_HOME`, `ANDROID_NDK_ROOT` y `NDK_HOME`.

Con cargo-ndk 4.x usa `--platform 27` para seleccionar la API mínima de Android. La opción `-p` selecciona un paquete Cargo.

Para reducir los errores HTTP 429 de Maven Central en runners de GitHub Actions, declara `maven(url = "https://maven-central.storage-download.googleapis.com/maven2")` inmediatamente antes de `mavenCentral()` en `pluginManagement` y `dependencyResolutionManagement`. Conserva `google()`, `mavenCentral()` y `gradlePluginPortal()` en sus bloques originales y mantén habilitada la caché de `gradle/actions/setup-gradle`.

Si el enlazador falta, verifica `clang` y `mold` en PATH. Si el proceso termina por OOM, elimina builds concurrentes y reintenta el paso afectado con un job, registrando el ajuste. Si Cargo intenta resolver el NDK durante el chequeo del host, corrige membresía y dependencias antes de reintentar.
