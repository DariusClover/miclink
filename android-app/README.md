# MicLink por USB

El APK de depuración admite teléfonos arm64 con Android 8.1 o superior. En
GitHub Actions, el workflow **Android APK** publica el artefacto
`miclink-debug-arm64-v8a` con `app-debug.apk`.

1. Inicia `cargo run -p miclink-linux -- serve` en Linux.
2. Conecta el teléfono por USB, autoriza la depuración y consulta el serial con
   `adb devices`. Desde la raíz ejecuta `scripts/adb-tunnel.sh up SERIAL`.
3. Instala el APK, abre MicLink y pulsa **Iniciar** con `127.0.0.1` y el puerto
   `5550`. Concede los permisos solicitados. El contador de paquetes avanza
   mientras Android envía audio y la captura aparece como **MicLink Virtual
   Mic** en Linux.
4. Detén la captura desde la app o la notificación. Si se pierde el USB,
   revisa el túnel con `scripts/adb-tunnel.sh status SERIAL`, restablécelo
   si hace falta y pulsa **Iniciar**. Para retirarlo, usa
   `scripts/adb-tunnel.sh down SERIAL`.
