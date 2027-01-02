use capsule_memory::GuestMemory;
use std::ffi::c_void;
use std::fmt;

#[derive(Debug)]
pub enum WhpxError {
    Unavailable(String),
    ApiLoad(String),
    CallFailed(&'static str, i32),
    InvalidState(String),
}

impl fmt::Display for WhpxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WhpxError::Unavailable(s) => write!(f, "WHPX no disponible: {s}"),
            WhpxError::ApiLoad(s) => write!(f, "Error cargando API WHPX: {s}"),
            WhpxError::CallFailed(name, hr) => write!(f, "Fallo en {name}: HRESULT 0x{hr:08X}"),
            WhpxError::InvalidState(s) => write!(f, "Estado WHPX invalido: {s}"),
        }
    }
}

impl std::error::Error for WhpxError {}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WhpxRegs {
    pub rax: u64, pub rbx: u64, pub rcx: u64, pub rdx: u64,
    pub rsi: u64, pub rdi: u64, pub rbp: u64, pub rsp: u64,
    pub r8: u64, pub r9: u64, pub r10: u64, pub r11: u64,
    pub r12: u64, pub r13: u64, pub r14: u64, pub r15: u64,
    pub rip: u64, pub rflags: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhpxRunExit {
    Halted,
    IoPort {
        port: u16,
        access_size: u8,
        is_write: bool,
        rax: u64,
        instruction_len: u8,
    },
    /// Acceso a memoria sin mapear, con los bytes de la instruccion que lo provoco.
    MemoryAccess { gpa: u64, instruction: [u8; 16], count: u8 },
    Interrupted,
    Canceled,
    Unsupported(String),
    Failed(String),
}

// --- Minimal WHPX FFI (WinHvPlatform.dll), loaded dynamically ---
type Hresult = i32;
type Handle = isize;
const S_OK: Hresult = 0;

// Valores tomados de WinHvPlatformDefs.h (Windows SDK).
const WHV_PARTITION_PROPERTY_CODE_PROCESSOR_COUNT: u32 = 0x0000_1FFF;
const WHV_MAP_GPA_RANGE_FLAG_READ: u32 = 0x1;
const WHV_MAP_GPA_RANGE_FLAG_WRITE: u32 = 0x2;
const WHV_MAP_GPA_RANGE_FLAG_EXECUTE: u32 = 0x4;

const EXIT_NONE: u32 = 0x0000_0000;
const EXIT_MEMORY_ACCESS: u32 = 0x0000_0001;
const EXIT_IO_PORT_ACCESS: u32 = 0x0000_0002;
const EXIT_UNRECOVERABLE_EXCEPTION: u32 = 0x0000_0004;
const EXIT_INVALID_VP_REGISTER_VALUE: u32 = 0x0000_0005;
const EXIT_UNSUPPORTED_FEATURE: u32 = 0x0000_0006;
const EXIT_INTERRUPT_WINDOW: u32 = 0x0000_0007;
const EXIT_HALT: u32 = 0x0000_0008;
const EXIT_EXCEPTION: u32 = 0x0000_1002;
const EXIT_CANCELED: u32 = 0x0000_2001;

// Desplazamientos dentro de WHV_RUN_VP_EXIT_CONTEXT: motivo (8 bytes),
// WHV_VP_EXIT_CONTEXT (40 bytes) y a partir de 48 el contexto específico.
const REG_PENDING_INTERRUPTION: u32 = 0x8000_0000;
const REG_INTERRUPT_STATE: u32 = 0x8000_0001;
const REG_DELIVERABILITY_NOTIFICATIONS: u32 = 0x8000_0004;

const OFF_INSTRUCTION_LENGTH: usize = 10;
const OFF_RIP: usize = 32;
const OFF_IO_ACCESS_INFO: usize = 68;
const OFF_IO_PORT: usize = 72;
const OFF_IO_RAX: usize = 80;
const OFF_MEM_GPA: usize = 72;

#[repr(u32)]
#[derive(Clone, Copy)]
enum RegName {
    Rax = 0x00, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi, R8, R9, R10, R11, R12, R13, R14, R15,
    Rip = 0x10, Rflags,
    Es = 0x12, Cs, Ss, Ds, Fs, Gs,
    Gdtr = 0x1B,
    Cr0 = 0x1C, Cr2, Cr3, Cr4,
    Efer = 0x2001,
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
union RegVal {
    reg64: u64,
    reg128: [u8; 16],
    segment: SegmentReg,
    table: TableReg,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SegmentReg {
    base: u64,
    limit: u32,
    selector: u16,
    attributes: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TableReg {
    _pad: [u16; 3],
    limit: u16,
    base: u64,
}

/// WHV_INTERRUPT_CONTROL: tipo/modo (0 = fija, física, por flanco), destino y vector.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InterruptControl {
    flags: u64,
    destination: u32,
    vector: u32,
}
type CancelRunFn = unsafe extern "system" fn(Handle, u32, u32) -> Hresult;

/// Interrumpe desde otro hilo una ejecucion en curso. No debe sobrevivir a su particion.
pub struct WhpxCanceller {
    cancel: CancelRunFn,
    partition: Handle,
}

impl WhpxCanceller {
    pub fn cancel(&self) {
        unsafe { (self.cancel)(self.partition, 0, 0) };
    }
}

struct Api {
    cancel_run: CancelRunFn,
    _lib: windows_sys::Win32::Foundation::HMODULE,
    create_partition: unsafe extern "system" fn(*mut Handle) -> Hresult,
    setup_partition: unsafe extern "system" fn(Handle) -> Hresult,
    delete_partition: unsafe extern "system" fn(Handle) -> Hresult,
    set_partition_property: unsafe extern "system" fn(Handle, u32, *const c_void, u32) -> Hresult,
    map_gpa_range: unsafe extern "system" fn(Handle, *const c_void, u64, u64, u32) -> Hresult,
    unmap_gpa_range: unsafe extern "system" fn(Handle, u64, u64) -> Hresult,
    create_vp: unsafe extern "system" fn(Handle, u32, u32) -> Hresult,
    delete_vp: unsafe extern "system" fn(Handle, u32) -> Hresult,
    run_vp: unsafe extern "system" fn(Handle, u32, *mut c_void, u32) -> Hresult,
    get_regs: unsafe extern "system" fn(Handle, u32, *const u32, u32, *mut RegVal) -> Hresult,
    set_regs: unsafe extern "system" fn(Handle, u32, *const u32, u32, *const RegVal) -> Hresult,
    request_interrupt: Option<unsafe extern "system" fn(Handle, *const InterruptControl, u32) -> Hresult>,
}

impl Api {
    unsafe fn load() -> Result<Self, WhpxError> {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let dll: Vec<u16> = "WinHvPlatform.dll\0".encode_utf16().collect();
        let lib = LoadLibraryW(dll.as_ptr());
        if lib.is_null() {
            return Err(WhpxError::Unavailable("WinHvPlatform.dll no encontrada".into()));
        }
        unsafe fn gp<T: Copy>(lib: windows_sys::Win32::Foundation::HMODULE, name: &[u8]) -> Result<T, WhpxError> {
            let p = GetProcAddress(lib, name.as_ptr());
            let p = p.ok_or_else(|| WhpxError::ApiLoad(String::from_utf8_lossy(&name[..name.len().saturating_sub(1)]).into_owned()))?;
            Ok(std::mem::transmute_copy::<_, T>(&p))
        }
        Ok(Self {
            _lib: lib,
            cancel_run: gp(lib, b"WHvCancelRunVirtualProcessor\0")?,
            create_partition: gp(lib, b"WHvCreatePartition\0")?,
            setup_partition: gp(lib, b"WHvSetupPartition\0")?,
            delete_partition: gp(lib, b"WHvDeletePartition\0")?,
            set_partition_property: gp(lib, b"WHvSetPartitionProperty\0")?,
            map_gpa_range: gp(lib, b"WHvMapGpaRange\0")?,
            unmap_gpa_range: gp(lib, b"WHvUnmapGpaRange\0")?,
            create_vp: gp(lib, b"WHvCreateVirtualProcessor\0")?,
            delete_vp: gp(lib, b"WHvDeleteVirtualProcessor\0")?,
            run_vp: gp(lib, b"WHvRunVirtualProcessor\0")?,
            get_regs: gp(lib, b"WHvGetVirtualProcessorRegisters\0")?,
            set_regs: gp(lib, b"WHvSetVirtualProcessorRegisters\0")?,
            request_interrupt: {
                let p = GetProcAddress(lib, b"WHvRequestInterrupt\0".as_ptr());
                p.map(|f| std::mem::transmute_copy::<_, unsafe extern "system" fn(Handle, *const InterruptControl, u32) -> Hresult>(&f))
            },
        })
    }
}

pub struct WhpxPartition {
    api: Api,
    partition: Handle,
    vcpu_id: u32,
    mem_size: u64,
    interrupt_window_requested: bool,
    /// Copia de la ROM de firmware; la particion la usa mientras viva.
    rom: Option<GuestMemory>,
}

impl fmt::Debug for WhpxPartition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WhpxPartition").field("partition", &self.partition).finish()
    }
}

impl WhpxPartition {
    pub fn create_and_map(memory: &GuestMemory) -> Result<Self, WhpxError> {
        if !capsule_core::detect_whpx().is_available() {
            return Err(WhpxError::Unavailable("WHPX no esta disponible o no habilitado en el host".into()));
        }
        unsafe {
            let api = Api::load()?;
            let mut partition: Handle = 0;
            let hr = (api.create_partition)(&mut partition);
            if hr != S_OK { return Err(WhpxError::CallFailed("WHvCreatePartition", hr)); }

            let count: u32 = 1;
            let hr = (api.set_partition_property)(
                partition,
                WHV_PARTITION_PROPERTY_CODE_PROCESSOR_COUNT,
                &count as *const _ as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            if hr != S_OK { let _=(api.delete_partition)(partition); return Err(WhpxError::CallFailed("WHvSetPartitionProperty", hr)); }
            let hr = (api.setup_partition)(partition);
            if hr != S_OK { let _=(api.delete_partition)(partition); return Err(WhpxError::CallFailed("WHvSetupPartition", hr)); }

            let flags = WHV_MAP_GPA_RANGE_FLAG_READ | WHV_MAP_GPA_RANGE_FLAG_WRITE | WHV_MAP_GPA_RANGE_FLAG_EXECUTE;
            let hr = (api.map_gpa_range)(partition, memory.as_ptr() as *const c_void, 0, memory.size() as u64, flags);
            if hr != S_OK { let _=(api.delete_partition)(partition); return Err(WhpxError::CallFailed("WHvMapGpaRange", hr)); }

            let hr = (api.create_vp)(partition, 0, 0);
            if hr != S_OK { let _=(api.unmap_gpa_range)(partition,0,memory.size() as u64); let _=(api.delete_partition)(partition); return Err(WhpxError::CallFailed("WHvCreateVirtualProcessor", hr)); }

            let mut this = Self { api, partition, vcpu_id: 0, mem_size: memory.size() as u64, interrupt_window_requested: false, rom: None };
            if let Err(e) = this.init_basic_state() {
                let _ = (this.api.delete_vp)(this.partition, 0);
                let _ = (this.api.unmap_gpa_range)(this.partition, 0, this.mem_size);
                let _ = (this.api.delete_partition)(this.partition);
                return Err(e);
            }
            Ok(this)
        }
    }

    unsafe fn set_reg_vals(&mut self, pairs: &[(u32, RegVal)]) -> Result<(), WhpxError> {
        let names: Vec<u32> = pairs.iter().map(|p| p.0).collect();
        let vals: Vec<RegVal> = pairs.iter().map(|p| p.1).collect();
        let hr = (self.api.set_regs)(self.partition, self.vcpu_id, names.as_ptr(), names.len() as u32, vals.as_ptr());
        if hr != S_OK { return Err(WhpxError::CallFailed("WHvSetVirtualProcessorRegisters", hr)); }
        Ok(())
    }

    unsafe fn init_basic_state(&mut self) -> Result<(), WhpxError> {
        // Minimal real-mode/flat baseline. Good enough for simple flat 16/32-bit guest code tests with IO/HLT.
        let code_seg = SegmentReg { base: 0, limit: 0xFFFF, selector: 0, attributes: 0x9B };
        let data_seg = SegmentReg { base: 0, limit: 0xFFFF, selector: 0, attributes: 0x93 };
        let mut pairs: Vec<(u32, RegVal)> = Vec::new();
        let g = |r: RegName, v: u64| (r as u32, RegVal { reg64: v });
        let s = |r: RegName, v: SegmentReg| (r as u32, RegVal { segment: v });
        pairs.extend_from_slice(&[
            g(RegName::Rip, 0), g(RegName::Rflags, 0x2),
            g(RegName::Rax,0),g(RegName::Rbx,0),g(RegName::Rcx,0),g(RegName::Rdx,0),
            g(RegName::Rsi,0),g(RegName::Rdi,0),g(RegName::Rbp,0),g(RegName::Rsp,0),
            g(RegName::R8,0),g(RegName::R9,0),g(RegName::R10,0),g(RegName::R11,0),
            g(RegName::R12,0),g(RegName::R13,0),g(RegName::R14,0),g(RegName::R15,0),
            g(RegName::Cr0,0x10),g(RegName::Cr2,0),g(RegName::Cr3,0),g(RegName::Cr4,0),g(RegName::Efer,0),
            s(RegName::Cs, code_seg), s(RegName::Ds, data_seg), s(RegName::Es, data_seg),
            s(RegName::Ss, data_seg), s(RegName::Fs, data_seg), s(RegName::Gs, data_seg),
        ]);
        self.set_reg_vals(&pairs)
    }

    /// Mapea una ROM de solo lectura y ejecucion en `gpa`, fuera de la RAM.
    pub fn map_rom(&mut self, gpa: u64, data: &[u8]) -> Result<(), WhpxError> {
        if gpa < self.mem_size || self.rom.is_some() {
            return Err(WhpxError::InvalidState("la ROM solapa la RAM o ya hay una".into()));
        }
        let mut rom = GuestMemory::new(data.len()).map_err(|e| WhpxError::InvalidState(e.to_string()))?;
        rom.write_bytes(capsule_core::types::GuestAddress::new(0), data)
            .map_err(|e| WhpxError::InvalidState(e.to_string()))?;
        let flags = WHV_MAP_GPA_RANGE_FLAG_READ | WHV_MAP_GPA_RANGE_FLAG_EXECUTE;
        let hr = unsafe {
            (self.api.map_gpa_range)(self.partition, rom.as_ptr() as *const c_void, gpa, rom.size() as u64, flags)
        };
        if hr != S_OK { return Err(WhpxError::CallFailed("WHvMapGpaRange (ROM)", hr)); }
        self.rom = Some(rom);
        Ok(())
    }

    /// Estado de un x86 recien encendido: modo real, en el vector de reset 0xFFFFFFF0.
    pub fn reset_to_vector(&mut self) -> Result<(), WhpxError> {
        let code = SegmentReg { base: 0xFFFF_0000, limit: 0xFFFF, selector: 0xF000, attributes: 0x9B };
        let pairs = [
            (RegName::Cs as u32, RegVal { segment: code }),
            (RegName::Rip as u32, RegVal { reg64: 0xFFF0 }),
            (RegName::Cr0 as u32, RegVal { reg64: 0x6000_0010 }),
        ];
        unsafe { self.set_reg_vals(&pairs) }
    }

    pub fn get_regs(&mut self) -> Result<WhpxRegs, WhpxError> {
        unsafe {
            let names = [RegName::Rax as u32,RegName::Rbx as u32,RegName::Rcx as u32,RegName::Rdx as u32,RegName::Rsi as u32,RegName::Rdi as u32,RegName::Rbp as u32,RegName::Rsp as u32,RegName::R8 as u32,RegName::R9 as u32,RegName::R10 as u32,RegName::R11 as u32,RegName::R12 as u32,RegName::R13 as u32,RegName::R14 as u32,RegName::R15 as u32,RegName::Rip as u32,RegName::Rflags as u32];
            let mut vals = [RegVal{reg64:0};18];
            let hr = (self.api.get_regs)(self.partition, self.vcpu_id, names.as_ptr(), 18, vals.as_mut_ptr());
            if hr != S_OK { return Err(WhpxError::CallFailed("WHvGetVirtualProcessorRegisters", hr)); }
            Ok(WhpxRegs {
                rax: vals[0].reg64, rbx: vals[1].reg64, rcx: vals[2].reg64, rdx: vals[3].reg64,
                rsi: vals[4].reg64, rdi: vals[5].reg64, rbp: vals[6].reg64, rsp: vals[7].reg64,
                r8: vals[8].reg64, r9: vals[9].reg64, r10: vals[10].reg64, r11: vals[11].reg64,
                r12: vals[12].reg64, r13: vals[13].reg64, r14: vals[14].reg64, r15: vals[15].reg64,
                rip: vals[16].reg64, rflags: vals[17].reg64,
            })
        }
    }

    /// Pone el vCPU en modo largo de 64 bits con paginación activa, segmentos planos
    /// (CS=0x10, DS=0x18) y la GDT indicada. Las tablas y la GDT ya deben estar en memoria guest.
    pub fn enter_long_mode(&mut self, pml4: u64, gdt_base: u64, gdt_limit: u16) -> Result<(), WhpxError> {
        const CR0_PE_MP_ET_NE_WP_AM_PG: u64 = 0x8005_0033;
        const CR4_PAE: u64 = 0x20;
        const EFER_LME_LMA: u64 = 0x500;
        let code = SegmentReg { base: 0, limit: 0xFFFF_FFFF, selector: 0x10, attributes: 0xA09B };
        let data = SegmentReg { base: 0, limit: 0xFFFF_FFFF, selector: 0x18, attributes: 0xC093 };
        let g = |r: RegName, v: u64| (r as u32, RegVal { reg64: v });
        let s = |r: RegName, v: SegmentReg| (r as u32, RegVal { segment: v });
        let gdtr = TableReg { _pad: [0; 3], limit: gdt_limit, base: gdt_base };
        let pairs = [
            g(RegName::Cr3, pml4), g(RegName::Cr4, CR4_PAE), g(RegName::Efer, EFER_LME_LMA),
            g(RegName::Cr0, CR0_PE_MP_ET_NE_WP_AM_PG),
            (RegName::Gdtr as u32, RegVal { table: gdtr }),
            s(RegName::Cs, code), s(RegName::Ds, data), s(RegName::Es, data),
            s(RegName::Ss, data), s(RegName::Fs, data), s(RegName::Gs, data),
        ];
        unsafe { self.set_reg_vals(&pairs) }
    }

    pub fn set_regs(&mut self, r: &WhpxRegs) -> Result<(), WhpxError> {
        unsafe {
            let pairs = [
                (RegName::Rax as u32, RegVal{reg64:r.rax}), (RegName::Rbx as u32, RegVal{reg64:r.rbx}), (RegName::Rcx as u32, RegVal{reg64:r.rcx}), (RegName::Rdx as u32, RegVal{reg64:r.rdx}),
                (RegName::Rsi as u32, RegVal{reg64:r.rsi}), (RegName::Rdi as u32, RegVal{reg64:r.rdi}), (RegName::Rbp as u32, RegVal{reg64:r.rbp}), (RegName::Rsp as u32, RegVal{reg64:r.rsp}),
                (RegName::R8 as u32, RegVal{reg64:r.r8}), (RegName::R9 as u32, RegVal{reg64:r.r9}), (RegName::R10 as u32, RegVal{reg64:r.r10}), (RegName::R11 as u32, RegVal{reg64:r.r11}),
                (RegName::R12 as u32, RegVal{reg64:r.r12}), (RegName::R13 as u32, RegVal{reg64:r.r13}), (RegName::R14 as u32, RegVal{reg64:r.r14}), (RegName::R15 as u32, RegVal{reg64:r.r15}),
                (RegName::Rip as u32, RegVal{reg64:r.rip}), (RegName::Rflags as u32, RegVal{reg64:r.rflags}),
            ];
            self.set_reg_vals(&pairs)
        }
    }

    pub fn set_rax(&mut self, rax: u64) -> Result<(), WhpxError> {
        unsafe { self.set_reg_vals(&[(RegName::Rax as u32, RegVal{reg64:rax})]) }
    }

    pub fn advance_rip(&mut self, delta: u64) -> Result<(), WhpxError> {
        let mut r = self.get_regs()?;
        r.rip = r.rip.wrapping_add(delta);
        self.set_regs(&r)
    }

    pub fn canceller(&self) -> WhpxCanceller {
        WhpxCanceller { cancel: self.api.cancel_run, partition: self.partition }
    }

    /// Indica si el vCPU puede aceptar ahora una interrupcion externa.
    pub fn can_inject(&mut self) -> Result<bool, WhpxError> {
        let names = [RegName::Rflags as u32, REG_INTERRUPT_STATE, REG_PENDING_INTERRUPTION];
        let mut vals = [RegVal { reg128: [0; 16] }; 3];
        let hr = unsafe { (self.api.get_regs)(self.partition, self.vcpu_id, names.as_ptr(), 3, vals.as_mut_ptr()) };
        if hr != S_OK { return Err(WhpxError::CallFailed("WHvGetVirtualProcessorRegisters", hr)); }
        let (rflags, state, pending) = unsafe { (vals[0].reg64, vals[1].reg64, vals[2].reg64) };
        Ok(rflags & 0x200 != 0 && state & 1 == 0 && pending & 1 == 0)
    }

    /// Entrega `vector` como interrupcion externa en la siguiente ejecucion (sin APIC emulado).
    pub fn inject_interrupt(&mut self, vector: u8) -> Result<(), WhpxError> {
        let value = 1 | (u64::from(vector) << 16);
        unsafe { self.set_reg_vals(&[(REG_PENDING_INTERRUPTION, RegVal { reg64: value })]) }
    }

    /// Pide una salida en cuanto el guest pueda aceptar interrupciones.
    pub fn notify_when_interruptible(&mut self) -> Result<(), WhpxError> {
        unsafe { self.set_reg_vals(&[(REG_DELIVERABILITY_NOTIFICATIONS, RegVal { reg64: 0b10 })]) }
    }

    pub fn request_interrupt_supported(&self) -> bool { self.api.request_interrupt.is_some() }

    /// Best-effort interrupt injection for WHPX. Returns Ok(true) if API exists and call succeeded.
    /// This is a minimal slice: fixed interrupt to VP 0. Not full APIC/IOAPIC semantics.
    pub fn request_interrupt(&mut self, vector: u8) -> Result<bool, WhpxError> {
        let Some(req) = self.api.request_interrupt else { return Ok(false); };
        unsafe {
            let ctrl = InterruptControl { flags: 0, destination: 0, vector: vector as u32 };
            let hr = req(self.partition, &ctrl, std::mem::size_of::<InterruptControl>() as u32);
            if hr == S_OK {
                self.interrupt_window_requested = false;
                Ok(true)
            } else {
                Err(WhpxError::CallFailed("WHvRequestInterrupt", hr))
            }
        }
    }

    /// Minimal interrupt-window request state. WHPX exit reason is surfaced as Interrupted;
    /// this tracks intent so VM can retry injection on next run. Not full APIC semantics.
    pub fn request_interrupt_window(&mut self) {
        self.interrupt_window_requested = true;
    }

    pub fn interrupt_window_requested(&self) -> bool { self.interrupt_window_requested }

    pub fn run(&mut self) -> Result<WhpxRunExit, WhpxError> {
        // Holgado y alineado a 8: WHV_RUN_VP_EXIT_CONTEXT ocupa menos de 256 bytes en x64.
        let mut raw = [0u64; 64];
        let size = std::mem::size_of_val(&raw) as u32;
        let hr = unsafe { (self.api.run_vp)(self.partition, self.vcpu_id, raw.as_mut_ptr() as *mut c_void, size) };
        if hr != S_OK { return Err(WhpxError::CallFailed("WHvRunVirtualProcessor", hr)); }
        let mut buf = [0u8; 512];
        for (chunk, word) in buf.chunks_exact_mut(8).zip(raw) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        Ok(decode_exit(&buf))
    }
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&buf[off..off + 4]);
    u32::from_le_bytes(b)
}

fn read_u64(buf: &[u8], off: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&buf[off..off + 8]);
    u64::from_le_bytes(b)
}

fn decode_exit(buf: &[u8; 512]) -> WhpxRunExit {
    let rip = read_u64(buf, OFF_RIP);
    match read_u32(buf, 0) {
        EXIT_NONE | EXIT_INTERRUPT_WINDOW => WhpxRunExit::Interrupted,
        EXIT_HALT => WhpxRunExit::Halted,
        EXIT_CANCELED => WhpxRunExit::Canceled,
        EXIT_IO_PORT_ACCESS => {
            let info = read_u32(buf, OFF_IO_ACCESS_INFO);
            WhpxRunExit::IoPort {
                port: read_u32(buf, OFF_IO_PORT) as u16,
                access_size: ((info >> 1) & 0x7) as u8,
                is_write: info & 1 != 0,
                rax: read_u64(buf, OFF_IO_RAX),
                instruction_len: buf[OFF_INSTRUCTION_LENGTH] & 0x0F,
            }
        }
        EXIT_MEMORY_ACCESS => {
            let mut instruction = [0u8; 16];
            instruction.copy_from_slice(&buf[52..68]);
            WhpxRunExit::MemoryAccess { gpa: read_u64(buf, OFF_MEM_GPA), instruction, count: buf[48].min(16) }
        }
        EXIT_UNSUPPORTED_FEATURE => WhpxRunExit::Unsupported(format!("unsupported feature en RIP 0x{rip:X}")),
        EXIT_INVALID_VP_REGISTER_VALUE => WhpxRunExit::Unsupported(format!("invalid vp register value en RIP 0x{rip:X}")),
        EXIT_EXCEPTION => WhpxRunExit::Unsupported(format!("exception en RIP 0x{rip:X}")),
        EXIT_UNRECOVERABLE_EXCEPTION => WhpxRunExit::Failed(format!("unrecoverable exception en RIP 0x{rip:X}")),
        other => WhpxRunExit::Unsupported(format!("exit reason 0x{other:08X} en RIP 0x{rip:X}")),
    }
}
impl Drop for WhpxPartition {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.api.delete_vp)(self.partition, self.vcpu_id);
            let _ = (self.api.unmap_gpa_range)(self.partition, 0, self.mem_size);
            let _ = (self.api.delete_partition)(self.partition);
        }
    }
}
