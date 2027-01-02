//! Arranque de Linux (con WHPX o con la CPU emulada) desde la línea de comandos y desde cápsulas `.exe`.

use capsule_bundle::{CapsuleBundle, CapsuleManifest, PayloadCompression};
use capsule_core::types::ByteSize;
use capsule_storage::{BlockDevice, CowOverlayDisk, RawDiskImage, StorageError};
use capsule_vmm::{VirtualMachine, VmBackendKind, VmConfig};
use std::error::Error;
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Console::{
    FreeConsole, GetConsoleMode, GetConsoleProcessList, GetStdHandle, SetConsoleMode, SetConsoleOutputCP, ENABLE_ECHO_INPUT,
    ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT,
    ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
use windows_sys::Win32::System::IO::DeviceIoControl;

pub const KIND: &str = "linux-capsule";
const CMDLINE: &str =
    "console=ttyS0 earlyprintk=serial,ttyS0,115200 nokaslr nolapic noapic tsc=reliable";
const MEMORY_MIB: u32 = 512;
// Con ventana, la consola principal del guest es la pantalla; la serie sigue dando el log.
const WINDOW_CMDLINE: &str = " console=tty0";
const SCREEN: (u16, u16) = (1024, 768);

/// Disco vacío de solo lectura: la base de una cápsula, sin ocupar espacio en el `.exe`.
struct ZeroDisk(u64);

impl BlockDevice for ZeroDisk {
    fn sector_size(&self) -> u32 {
        512
    }
    fn sector_count(&self) -> u64 {
        self.0
    }
    fn is_read_only(&self) -> bool {
        true
    }
    fn read_sectors(&mut self, _lba: u64, _count: u32, buf: &mut [u8]) -> Result<(), StorageError> {
        buf.fill(0);
        Ok(())
    }
    fn write_sectors(&mut self, _lba: u64, _count: u32, _buf: &[u8]) -> Result<(), StorageError> {
        Err(StorageError::ReadOnly)
    }
}

/// Abre o crea el overlay de escritura. Al crearlo se marca como disperso para que NTFS
/// no reserve espacio para las zonas que el guest nunca escribe.
fn open_overlay<B: BlockDevice + 'static>(
    base: B,
    path: &str,
) -> Result<Box<dyn BlockDevice>, Box<dyn Error>> {
    if Path::new(path).exists() {
        return Ok(Box::new(CowOverlayDisk::open(base, path)?));
    }
    let disk = CowOverlayDisk::create(base, path)?;
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    let mut returned = 0u32;
    // Si el sistema de archivos no lo admite, el overlay funciona igual, solo ocupa más.
    unsafe {
        DeviceIoControl(
            file.as_raw_handle() as _,
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        );
    }
    Ok(Box::new(disk))
}

/// Pone la consola en modo directo para que Tab, las flechas y Ctrl+C lleguen al guest.
/// Devuelve `false` si la entrada no es una consola (por ejemplo, una tubería).
fn raw_console() -> Option<(u32, u32)> {
    unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let output = GetStdHandle(STD_OUTPUT_HANDLE);
        let (mut in_mode, mut out_mode) = (0, 0);
        if GetConsoleMode(input, &mut in_mode) == 0 || GetConsoleMode(output, &mut out_mode) == 0 {
            return None;
        }
        let raw = (in_mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
            | ENABLE_VIRTUAL_TERMINAL_INPUT;
        SetConsoleMode(input, raw);
        SetConsoleMode(output, out_mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        SetConsoleOutputCP(65001);
        Some((in_mode, out_mode))
    }
}

fn restore_console((input, output): (u32, u32)) {
    unsafe {
        SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), input);
        SetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), output);
    }
}

/// Con doble clic, Windows crea una consola solo para este proceso: se suelta para que quede la
/// ventana. Si se lanzó desde una terminal, la consola es compartida y se conserva.
fn release_own_console() {
    let mut ids = [0u32; 2];
    // SAFETY: `ids` tiene el tamaño que se indica.
    unsafe {
        if GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 {
            FreeConsole();
        }
    }
}

fn run_linux(
    kernel: &[u8],
    initrd: Option<&[u8]>,
    cmdline: &str,
    memory_mib: u32,
    disk: Option<Box<dyn BlockDevice>>,
    window: bool,
) -> Result<(), Box<dyn Error>> {
    // Se usa WHPX si esta disponible; si no, la CPU emulada. CAPSULE_BACKEND=software la fuerza.
    let backend = if std::env::var_os("CAPSULE_BACKEND").is_some_and(|v| v == "software") {
        VmBackendKind::Software
    } else {
        VmBackendKind::Whpx
    };
    let mut vm = VirtualMachine::new(VmConfig {
        name: "linux".to_string(),
        vcpu_count: 1,
        memory_size: ByteSize::from_mib(u64::from(memory_mib)),
        backend,
        firmware_bios_path: None,
        firmware_uefi_path: None,
        linux_kernel_path: None,
        linux_initrd_path: None,
        linux_cmdline: None,
    })?;
    if vm.backend_kind() == VmBackendKind::Software {
        eprintln!("[capsule] sin WHPX: se usa la CPU emulada, mucho mas lenta");
    }
    if let Some(disk) = disk {
        vm.attach_virtio_disk(disk);
    }
    let mut cmdline = cmdline.to_string();
    let framebuffer = window.then(|| {
        cmdline.push_str(WINDOW_CMDLINE);
        vm.enable_framebuffer(SCREEN.0, SCREEN.1)
    });
    // Con ventana, Linux interpreta las teclas: se le pasa la distribución de Windows.
    let initrd = initrd.map(|initrd| {
        let mut initrd = initrd.to_vec();
        if window {
            crate::keymap::append_file(&mut initrd, "keymap", crate::keymap::host_patch().as_bytes());
        }
        initrd
    });
    let info = vm.load_linux(kernel, &cmdline, initrd.as_deref())?;
    if info.entry64.is_none() {
        return Err("el kernel no ofrece punto de entrada de 64 bits".into());
    }
    // Con initrd la sesión es interactiva; sin él, basta con ver el arranque.
    let seconds = if initrd.is_some() { u64::from(u32::MAX) } else { 20 };
    run_session(vm, framebuffer, seconds)
}

/// Ejecuta una máquina ya cargada, con la consola serie y, si hay pantalla, la ventana.
fn run_session(
    mut vm: VirtualMachine,
    framebuffer: Option<capsule_boot::Framebuffer>,
    seconds: u64,
) -> Result<(), Box<dyn Error>> {
    let window = framebuffer.is_some();
    if window {
        release_own_console();
    }
    let console = raw_console();
    let raw = console.is_some();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        loop {
            match std::io::stdin().read(&mut buf) {
                Ok(n) if n > 0 => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                // En modo directo, Ctrl+Z se lee como 0 bytes: no es el final.
                Ok(_) if raw => std::thread::sleep(Duration::from_millis(10)),
                _ => break,
            }
        }
    });

    let mut held = Vec::new();
    let screen = window.then(|| crate::window::open("CapsuleOS", SCREEN.0, SCREEN.1));
    let mut frame = vec![0u8; framebuffer.map_or(0, |fb| fb.len())];
    let mut painted = Instant::now();
    let mut pending = std::collections::VecDeque::new();
    let hook = |vm: &mut VirtualMachine| {
        let Some(screen) = &screen else { return true };
        // De una en una: al pegar, el teclado emulado perdería las que no caben.
        pending.extend(screen.keys.try_iter());
        if !pending.is_empty() && vm.ps2_output_empty() {
            if let Some(codes) = pending.pop_front() {
                vm.inject_ps2_scancodes(&codes);
            }
        }
        if painted.elapsed() >= Duration::from_millis(33) {
            painted = Instant::now();
            vm.read_framebuffer(&mut frame);
            if let Ok(mut pixels) = screen.pixels.lock() {
                pixels.copy_from_slice(&frame);
            }
        }
        !screen.closed.load(Ordering::Relaxed)
    };
    let sink = |bytes: &[u8]| {
        let mut out = std::io::stdout();
        if raw {
            let _ = out.write_all(bytes);
        } else {
            // Sin terminal que la conteste, se descarta la consulta del cursor ESC[6n.
            const QUERY: &[u8] = b"\x1b[6n";
            for &b in bytes {
                held.push(b);
                if held == QUERY {
                    held.clear();
                } else if !QUERY.starts_with(&held) {
                    let _ = out.write_all(&held);
                    held.clear();
                }
            }
        }
        let _ = out.flush();
    };
    let result = vm.run_linux_with(Duration::from_secs(seconds), Some(&rx), sink, hook);
    if let Some(modes) = console {
        restore_console(modes);
    }
    let halted = result?;
    println!("\n[capsule] {}", if halted { "sistema detenido" } else { "tiempo agotado" });
    Ok(())
}

/// `boot-linux <kernel> [initrd|-] [cmdline] [--disk <imagen>] [--window]`
pub fn run_boot_linux(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut args = args.to_vec();
    let window = args.iter().any(|a| a == "--window");
    args.retain(|a| a != "--window");
    let mut disk = None;
    if let Some(i) = args.iter().position(|a| a == "--disk") {
        let image = args.get(i + 1).ok_or("falta la imagen tras --disk")?.clone();
        args.drain(i..i + 2);
        // La imagen se abre en solo lectura; los cambios van a <imagen>.cow.
        let base = RawDiskImage::open_read_only(&image, 512)?;
        disk = Some(open_overlay(base, &format!("{image}.cow"))?);
    }
    let path = args.first().ok_or("uso: capsule boot-linux <kernel> [initrd|-] [cmdline]")?;
    let kernel = std::fs::read(path)?;
    let initrd = match args.get(1).filter(|a| a.as_str() != "-") {
        Some(p) => Some(std::fs::read(p)?),
        None => None,
    };
    let cmdline = args.get(2).map_or(CMDLINE, String::as_str);
    run_linux(&kernel, initrd.as_deref(), cmdline, MEMORY_MIB, disk, window)
}

/// `boot-uefi <rom> [--iso <imagen>] [--disk <archivo>] [--size <GiB>] [--ram <MiB>]`
pub fn run_boot_uefi(args: &[String]) -> Result<(), Box<dyn Error>> {
    const USAGE: &str = "uso: capsule boot-uefi <rom> [--iso <imagen>] [--disk <archivo>] [--size <GiB>] [--ram <MiB>]";
    let (rom, mut rest) = args.split_first().ok_or(USAGE)?;
    let (mut iso, mut disk, mut size_gib, mut ram_mib) = (None, None, 32u64, 2048u64);
    while let [name, value, tail @ ..] = rest {
        match name.as_str() {
            "--iso" => iso = Some(value),
            "--disk" => disk = Some(value),
            "--size" => size_gib = value.parse()?,
            "--ram" => ram_mib = value.parse()?,
            _ => return Err(USAGE.into()),
        }
        rest = tail;
    }
    if !rest.is_empty() {
        return Err(USAGE.into());
    }
    let mut vm = VirtualMachine::new_whpx(VmConfig {
        name: "uefi".to_string(),
        vcpu_count: 1,
        memory_size: ByteSize::from_mib(ram_mib),
        backend: VmBackendKind::Whpx,
        firmware_bios_path: None,
        firmware_uefi_path: None,
        linux_kernel_path: None,
        linux_initrd_path: None,
        linux_cmdline: None,
    })?;
    // El orden importa: el firmware prueba primero el disco instalado y luego la ISO.
    if let Some(path) = disk {
        // Disperso: ocupa lo que el guest escribe, no el tamaño máximo.
        vm.attach_virtio_disk(open_overlay(ZeroDisk(size_gib << 21), path)?);
    }
    if let Some(path) = iso {
        vm.attach_virtio_disk(Box::new(RawDiskImage::open_read_only(path, 512)?));
    }
    vm.load_firmware(&std::fs::read(rom)?)?;
    run_session(vm, None, u64::from(u32::MAX))
}

/// `pack <kernel> <initrd> <salida.exe> [MiB de disco]`
pub fn run_pack(args: &[String]) -> Result<(), Box<dyn Error>> {
    let [kernel, initrd, out, rest @ ..] = args else {
        return Err("uso: capsule pack <kernel> <initrd> <salida.exe> [MiB de disco]".into());
    };
    let disk_mib: u64 = rest.first().map_or(Ok(256), |v| v.parse())?;
    let mut payload = std::fs::read(kernel)?;
    let initrd = std::fs::read(initrd)?;
    payload.extend_from_slice(&initrd);
    let name = Path::new(out).file_stem().and_then(|s| s.to_str()).unwrap_or("capsule");
    let bundle = CapsuleBundle {
        manifest: CapsuleManifest {
            name: name.to_string(),
            guest_os: "linux".to_string(),
            backend: "whpx".to_string(),
            memory_mib: MEMORY_MIB,
            vcpus: 1,
            payload_kind: KIND.to_string(),
            kernel_cmdline: Some(CMDLINE.to_string()),
            initrd_bytes: Some(initrd.len() as u64),
            disk_sector_size: Some(512),
            disk_bytes: Some(disk_mib * 1024 * 1024),
        },
        payload,
        // El kernel y el initramfs ya vienen comprimidos.
        compression: PayloadCompression::None,
        hmac_key: None,
    };
    CapsuleBundle::append_to_exe(std::env::current_exe()?, out, &bundle)?;
    println!("{out}: {} bytes", std::fs::metadata(out)?.len());
    Ok(())
}

/// Arranca la cápsula contenida en `exe`. Los datos se guardan en `<exe>.data`.
pub fn run_capsule(exe: &Path, bundle: &CapsuleBundle) -> Result<(), Box<dyn Error>> {
    let manifest = &bundle.manifest;
    let split = manifest
        .initrd_bytes
        .and_then(|n| bundle.payload.len().checked_sub(n as usize))
        .ok_or("cápsula dañada: tamaño de initramfs no válido")?;
    let (kernel, initrd) = bundle.payload.split_at(split);
    let exe = exe.to_str().ok_or("ruta del ejecutable no válida")?;

    // Dos instancias escribiendo en el mismo disco lo corromperían.
    let _lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(format!("{exe}.lock"))
        .map_err(|e| format!("la cápsula ya está abierta o su carpeta no admite escritura: {e}"))?;

    let disk = match manifest.disk_bytes {
        Some(bytes) => Some(open_overlay(ZeroDisk(bytes / 512), &format!("{exe}.data"))?),
        None => None,
    };
    let cmdline = manifest.kernel_cmdline.as_deref().unwrap_or(CMDLINE);
    // Las cápsulas se abren en ventana; CAPSULE_WINDOW=0 usa la consola.
    let window = std::env::var_os("CAPSULE_WINDOW").is_none_or(|v| v != "0");
    let result = run_linux(kernel, Some(initrd), cmdline, manifest.memory_mib, disk, window);
    if let (true, Err(e)) = (window, &result) {
        // La consola puede haberse soltado ya: el error se muestra también así.
        crate::window::show_error(&e.to_string());
    }
    result
}
