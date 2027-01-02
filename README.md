# CapsuleOS

**Un proyecto para meter un sistema operativo entero dentro de un solo `.exe` de Windows.**

La idea: descargas `Alpine.exe`, haces doble clic y se abre una ventana con Alpine Linux funcionando. Sin instalar VirtualBox, VMware ni QEMU, y sin configurar una máquina virtual.

> **Estado: experimental. Por ahora el único sistema que arranca es Alpine Linux, con consola de texto.**
> No hay un `Alpine.exe` para descargar: se crea siguiendo [los pasos de más abajo](#cómo-probarlo). Si necesitas Windows, otras distribuciones o escritorio gráfico, usa VirtualBox, VMware o QEMU.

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
| CPU x86-64 emulada | Arranca Alpine Linux en equipos sin WHPX, mucho más despacio (unos 2 minutos en un Ryzen 7 3750H) |
| Aceleración por hardware (WHPX) | Alpine Linux arranca desde un disco virtual, con consola por el puerto serie, y conserva los cambios |
| Discos RAW y VHD, con cambios guardados aparte (copy-on-write) | Funciona en las pruebas |
| Dispositivos virtuales (puerto serie, disco IDE, PCI, teclado, ratón) | Versiones básicas |
| Red (virtio-net con NAT) | DHCP, DNS, UDP y conexiones TCP salientes; `apk` instala paquetes en Alpine. Sin conexiones entrantes. Las consultas DNS se reenvían a 8.8.8.8 |
| Vídeo | Las cápsulas abren la consola de Alpine en una ventana propia de 1024x768 (solo texto, con la distribución de teclado de Windows y pegado de texto) |
| Firmware BIOS / UEFI | Solo un BIOS mínimo propio; SeaBIOS y OVMF no están soportados |
| Crear un `.exe` que arranque Linux | Funciona con Alpine (`pack`); sin la Plataforma del hipervisor de Windows también arranca, mucho más despacio |
| Arrancar Ubuntu, Debian, FreeBSD o Windows | **No soportado** (Alpine sí, siguiendo los pasos de más abajo) |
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
| `boot-linux <kernel> [initrd]` | Inicia un kernel Linux de 64 bits y muestra su consola serie |
| `test-firmware`, `test-cdrom` | Arranque desde disco o CD |
| `test-bundle`, `test-capsule-build` | Empaquetado en `.exe` |

Y las pruebas automáticas del código:

```powershell
cargo test --workspace
```

### Una consola Linux

Necesitas un kernel Linux de 64 bits y un BusyBox estático (no vienen incluidos). Para salir se usa `poweroff -f`.

```powershell
.\scripts\make-initramfs.ps1 -BusyBox .\busybox
```

```powershell
.\target\release\capsule.exe boot-linux <kernel> initramfs.cpio
```

### Alpine con disco

Descarga de [Alpine](https://alpinelinux.org/downloads/) los archivos `vmlinuz-virt`, `initramfs-virt` y `modloop-virt` (carpeta `netboot`) y el `alpine-minirootfs`, además de un BusyBox estático. Crea el initramfs y un disco vacío:

```powershell
.\scripts\make-alpine-initramfs.ps1 -Kernel vmlinuz-virt -Initramfs initramfs-virt -Modloop modloop-virt -RootFs alpine-minirootfs.tar.gz -BusyBox busybox
```

Antes hay que compilar CapsuleOS: el script arranca una máquina virtual un momento para extraer los módulos del kernel.

```powershell
fsutil file createnew alpine.img 268435456
```

```powershell
.\target\release\capsule.exe boot-linux vmlinuz-virt alpine-initramfs --disk alpine.img
```

La primera vez instala Alpine en el disco. Los cambios se guardan en `alpine.img.cow` y se sale con `poweroff`.

Las teclas llegan a Alpine según se pulsan (Tab, flechas y Ctrl+C incluidas) y la sesión toma el tamaño de la ventana al abrirse. Si cambias el tamaño después, ejecuta `resize`.

Una cápsula se abre en su propia ventana; con la variable de entorno `CAPSULE_WINDOW=0` usa la consola. En `boot-linux` la ventana se pide con `--window`. La ventana toma la distribución de teclado que Windows tenga activa al arrancar (si la cambias después, hay que reiniciar la máquina). Se pega texto con Ctrl+Mayús+V o Mayús+Insert; copiar desde la ventana todavía no se puede. El initramfs tiene que haberse creado con la versión actual del script.

### Una cápsula: Alpine en un solo `.exe`

Con los archivos del paso anterior:

```powershell
.\target\release\capsule.exe pack vmlinuz-virt alpine-initramfs Alpine.exe
```

Al abrir `Alpine.exe` arranca Alpine en su ventana. Lo que guardes queda en `Alpine.exe.data`, junto al ejecutable. Con la **Plataforma del hipervisor de Windows** activada arranca en segundos. Sin ella, la cápsula usa sola la CPU emulada de CapsuleOS: funciona igual, pero tarda unos 2 minutos en arrancar y los decimales de doble precisión extendida (`long double`) pierden precisión. Para probar ese modo en un equipo que sí tiene WHPX, define la variable de entorno `CAPSULE_BACKEND=software`. Si repartes la cápsula, ten en cuenta las licencias de lo que lleva dentro (el kernel de Linux es GPL).

Para generar el `capsule.exe` que se publica, con el tamaño mínimo:

```powershell
.\scripts\build-release.ps1
```

Si se le da un kernel y un initramfs de Alpine, antes hace un arranque de entrenamiento y optimiza con ese perfil (PGO). Sin WHPX, el binario resultante gastó alrededor de un tercio menos de procesador en arrancar. Necesita `rustup component add llvm-tools-preview` y tarda unos minutos más.

```powershell
.\scripts\build-release.ps1 -TrainKernel vmlinuz-virt -TrainInitramfs alpine-initramfs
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
