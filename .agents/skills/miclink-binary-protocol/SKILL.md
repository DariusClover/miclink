---
name: miclink-binary-protocol
description: >-
  Usa esta skill para cambiar o validar la cabecera binaria little-endian,
  el parser incremental, el wrap de secuencia o el jitter buffer de tramas
  miclink. Use for wire framing, decoder fuzzing, sequence rollover, or
  frame-level jitter buffering. Excluye tareas limitadas a conectar sockets,
  verificar UniFFI o drenar muestras en el callback de PipeWire.
---

# Protocolo binario miclink

1. Consulta [la especificación v1](references/wire-spec.md) para offsets, tamaños y límites. Usa el mismo contrato en USB y Bluetooth.
2. Separa la lectura incremental de la validación de tramas. Comprueba la cabecera y la longitud antes de reservar memoria. Procesa la secuencia con aritmética modular.
3. Acota el jitter buffer por tramas. En underrun emite silencio y aumenta un contador atómico. En overrun descarta las tramas más viejas para acotar la latencia.
4. Ejecuta `CARGO_BUILD_JOBS=2 cargo test -p miclink-proto` y aplica el checklist de pruebas unitarias, propiedades y fuzzing de la referencia.

Si el parser recibe datos truncados, espera el resto dentro del límite de trama o marca EOF truncado. Ante cabeceras inválidas, termina la sesión y reinicia el estado al reconectar. Si falla cerca de `u32::MAX`, reproduce el orden cruzando cero y verifica el caso ambiguo de media vuelta.
