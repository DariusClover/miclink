---
name: rust-rt-audio-pipewire
description: >-
  Usa esta skill para publicar o diagnosticar un micrófono virtual PipeWire
  en Linux, revisar el callback process, aislar el hilo PipeWire o conectar
  Tokio con un ringbuf SPSC. Use for a PipeWire virtual source, real-time
  callback safety, or the Tokio-to-PipeWire data path. Excluye tareas limitadas
  al formato binario y su jitter buffer, a la captura Android o a sockets
  ADB/RFCOMM.
---

# Fuente virtual PipeWire

1. Lee [el diseño de la fuente virtual](references/pipewire-virtual-source.md) antes de modificar la propiedad de los objetos, el buffer o el formato SPA.
2. Crea, usa y destruye `MainLoopBox` y `ContextBox` en un hilo dedicado del SO. Entrega los comandos de Tokio al loop con `pipewire::channel` y el PCM mediante un `ringbuf` SPSC preasignado.
3. Publica un nodo `Audio/Source` con `StreamFlags::RT_PROCESS | StreamFlags::MAP_BUFFERS`. En `process` están prohibidos las asignaciones y liberaciones de heap, los mutexes, la E/S y `println!`. Limita el trabajo al tamaño del buffer negociado.
4. Reproduce arranque, captura y cierre con un cliente PipeWire. Usa [check-pipewire-node.sh](scripts/check-pipewire-node.sh) con el `node.name` para confirmar clase y visibilidad. Provoca falta de muestras y comprueba silencio y avance del contador.

Si el nodo falta, revisa el servidor de la sesión y el estado del stream en el hilo de control. Si aparece pero entrega silencio constante, contrasta el formato SPA y los datos escritos en el ring. Si hay cortes, compara los contadores de underrun y de saturación fuera de `process`.
