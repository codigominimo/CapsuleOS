# CapsuleOS

**Un proyecto para meter un sistema operativo entero dentro de un solo `.exe` de Windows.**

La idea: descargas `Alpine.exe`, haces doble clic y se abre una ventana con Alpine Linux funcionando. Sin instalar VirtualBox, VMware ni QEMU, y sin configurar una máquina virtual.

> **Estado: experimental. Todavía no arranca un sistema operativo real.**
> Lo que hay hoy son las piezas de una máquina virtual escrita en Rust, probadas con programas de ejemplo. Si buscas ejecutar Linux o Windows ahora mismo, usa VirtualBox, VMware o QEMU.

## ¿Para qué sirve?

**Lo que se quiere conseguir**

- Llevar un sistema operativo listo para usar en un único archivo.
- Compartir un entorno ya preparado (para clase, pruebas o demostraciones) sin que nadie tenga que montarlo.
- Probar cosas en un entorno aislado y conservar el disco original intacto.

**Para qué sirve hoy**

- Aprender cómo funciona por dentro una máquina virtual: CPU, memoria, discos, red, vídeo y teclado.
- Experimentar con emulación de x86-64 y con la API de virtualización de Windows (WHPX).
- Contribuir a construirla.

## Qué funciona y qué no

| Área | Estado |
|---|---|
| Ventana de diagnóstico del equipo (Windows, CPU, memoria, WHPX) | Funciona |
| CPU x86-64 emulada | Parcial: un subconjunto de instrucciones |
| Aceleración por hardware (WHPX) | Un kernel Linux de 64 bits llega a una consola BusyBox por el puerto serie. Sin disco ni red todavía |
| Discos RAW y VHD, con cambios guardados aparte (copy-on-write) | Funciona en las pruebas |
| Dispositivos virtuales (puerto serie, disco IDE, PCI, teclado, ratón) | Versiones básicas |
| Red (virtio-net con NAT) | Básica: ARP, DHCP, ping a la puerta de enlace y UDP. Sin TCP |
| Vídeo | Framebuffer básico |
| Firmware BIOS / UEFI | Solo un BIOS mínimo propio; SeaBIOS y OVMF no están soportados |
| Crear un `.exe` con datos dentro | Empaqueta el archivo, pero no arranca un sistema desde él |
| Arrancar Ubuntu, Debian, Alpine, FreeBSD o Windows | **No soportado** |
| ARM64 y RISC-V | No implementado |

El detalle de cada hito está en la [hoja de ruta](docs/ROADMAP.md).

## Cómo probarlo

Necesitas Windows 10 u 11 (x64) y [Rust](https://rustup.rs/) 1.80 o posterior.

```powershell
cargo build --release
```

Abre la ventana de diagnóstico:

```powershell
.\target\release\capsule.exe
```

Ejecuta un programa de ejemplo dentro de la máquina virtual:

```powershell
.\target\release\capsule.exe test-guest
```

Otras pruebas, cada una sobre una parte del sistema:

| Comando | Qué comprueba |
|---|---|
| `test-serial` | Consola por puerto serie |
| `test-storage`, `test-disk`, `test-cow` | Discos y copy-on-write |
| `test-platform` | Dispositivos de la placa virtual |
| `test-network` | Red |
| `test-framebuffer` | Vídeo |
| `test-input` | Teclado y ratón |
| `test-whpx` | Aceleración por hardware |
| `boot-linux <kernel> [initrd]` | Inicia un kernel Linux de 64 bits con WHPX y muestra su consola serie |
| `test-firmware`, `test-cdrom` | Arranque desde disco o CD |
| `test-bundle`, `test-capsule-build` | Empaquetado en `.exe` |

Y las pruebas automáticas del código:

```powershell
cargo test --workspace
```

### Una consola Linux

Necesitas un kernel Linux de 64 bits y un BusyBox estático (no vienen incluidos). El teclado se envía línea a línea, y para salir se usa `poweroff -f`.

```powershell
.\scripts\make-initramfs.ps1 -BusyBox .\busybox
```

```powershell
.\target\release\capsule.exe boot-linux <kernel> initramfs.cpio
```

## Cómo está organizado

| Carpeta en `crates/` | Contenido |
|---|---|
| `capsule-cpu` | CPU emulada |
| `capsule-whpx` | Aceleración por hardware |
| `capsule-memory` | Memoria de la máquina virtual |
| `capsule-devices` | Dispositivos virtuales |
| `capsule-storage` | Discos |
| `capsule-network` | Red |
| `capsule-boot` | Arranque directo del kernel Linux |
| `capsule-vmm` | Coordina la máquina virtual |
| `capsule-bundle` | Formato de empaquetado |
| `capsule-gui` | El programa `capsule.exe` |
| `capsule-core` | Tipos comunes y detección del equipo |

## Más documentación

- [Arquitectura](docs/ARCHITECTURE.md)
- [Hoja de ruta](docs/ROADMAP.md)
- [Compatibilidad](docs/COMPATIBILITY.md)
- [Limitaciones técnicas](docs/TECHNICAL_LIMITATIONS.md)

## Licencia

MIT o Apache-2.0. El texto de la licencia MIT está en [LICENSE](LICENSE).
