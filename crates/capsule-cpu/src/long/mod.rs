//! Intérprete x86-64 en modo largo, suficiente para el protocolo de arranque de 64 bits de Linux.
//! Se usa cuando no hay virtualización por hardware.

mod exec;

/// Marca interna: una instruccion REP debe reanudarse.
pub(crate) const AGAIN: u8 = 0xFF;

use capsule_memory::GuestMemory;

pub const CF: u64 = 1;
pub const PF: u64 = 1 << 2;
pub const AF: u64 = 1 << 4;
pub const ZF: u64 = 1 << 6;
pub const SF: u64 = 1 << 7;
pub const TF: u64 = 1 << 8;
pub const IF: u64 = 1 << 9;
pub const DF: u64 = 1 << 10;
pub const OF: u64 = 1 << 11;
pub const NT: u64 = 1 << 14;
pub const AC: u64 = 1 << 18;

pub const RAX: usize = 0;
pub const RCX: usize = 1;
pub const RDX: usize = 2;
pub const RBX: usize = 3;
pub const RSP: usize = 4;
pub const RBP: usize = 5;
pub const RSI: usize = 6;
pub const RDI: usize = 7;

const TLB_SIZE: usize = 4096;

/// Puertos de E/S, atendidos por la máquina virtual.
pub trait IoBus {
    fn io_in(&mut self, port: u16, size: u8) -> u32;
    fn io_out(&mut self, port: u16, value: u32, size: u8);
}

#[derive(Debug)]
pub enum LongExit {
    /// Se ejecutó el número de instrucciones pedido.
    Budget,
    /// `HLT`: a la espera de una interrupción.
    Halt,
    /// Hubo E/S: conviene atender los dispositivos.
    Io,
    /// El intérprete no puede continuar.
    Error(String),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Fault {
    pub vector: u8,
    pub code: Option<u32>,
}

impl Fault {
    pub(crate) fn ud() -> Self {
        Self { vector: 6, code: None }
    }
    pub(crate) fn gp() -> Self {
        Self { vector: 13, code: Some(0) }
    }
    pub(crate) fn de() -> Self {
        Self { vector: 0, code: None }
    }
}

pub(crate) type Exec<T> = Result<T, Fault>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Read = 0,
    Write = 1,
    Fetch = 2,
}

#[derive(Clone, Copy)]
struct TlbEntry {
    tag: u64,
    page: u64,
}

const EMPTY: TlbEntry = TlbEntry { tag: u64::MAX, page: 0 };

#[derive(Debug, Clone, Copy, Default)]
pub struct Table {
    pub base: u64,
    pub limit: u16,
}

pub struct LongCpu {
    pub regs: [u64; 16],
    pub rip: u64,
    pub rflags: u64,
    pub xmm: [u128; 16],
    pub cs: u16,
    pub ss: u16,
    pub ds: u16,
    pub es: u16,
    pub fs: u16,
    pub gs: u16,
    pub fs_base: u64,
    pub gs_base: u64,
    pub kernel_gs_base: u64,
    pub cr0: u64,
    pub cr2: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub efer: u64,
    pub gdtr: Table,
    pub idtr: Table,
    pub tr_base: u64,
    pub tr: u16,
    star: u64,
    lstar: u64,
    sfmask: u64,
    pat: u64,
    mxcsr: u32,
    fpu: exec::fpu::Fpu,
    started: std::time::Instant,
    /// Instrucciones ejecutadas; también hace de contador de tiempo.
    pub count: u64,
    /// Tras `STI` y `MOV SS` no se admiten interrupciones hasta la siguiente instrucción.
    shadow: bool,
    /// Última página de código traducida: evita consultar la TLB en cada byte.
    code_page: u64,
    code_base: u64,
    tlb: Box<[[TlbEntry; TLB_SIZE]; 3]>,
    ram: *mut u8,
    ram_len: usize,
}

// SAFETY: `ram` apunta a la memoria del guest, propiedad de la misma máquina virtual.
unsafe impl Send for LongCpu {}

impl LongCpu {
    /// Crea la CPU en modo largo, con la paginación de `pml4` y los segmentos del
    /// protocolo de arranque de Linux (CS=0x10, DS=0x18).
    ///
    /// `memory` debe vivir tanto como la CPU y no cambiar de sitio.
    pub fn new(memory: &mut GuestMemory, pml4: u64, gdt_base: u64, gdt_limit: u16) -> Self {
        Self {
            regs: [0; 16],
            rip: 0,
            rflags: 2,
            xmm: [0; 16],
            cs: 0x10,
            ss: 0x18,
            ds: 0x18,
            es: 0x18,
            fs: 0x18,
            gs: 0x18,
            fs_base: 0,
            gs_base: 0,
            kernel_gs_base: 0,
            cr0: 0x8005_0033,
            cr2: 0,
            cr3: pml4,
            cr4: 0x20,
            efer: 0x500,
            gdtr: Table { base: gdt_base, limit: gdt_limit },
            idtr: Table::default(),
            tr_base: 0,
            tr: 0,
            star: 0,
            lstar: 0,
            sfmask: 0,
            pat: 0x0007_0406_0007_0406,
            mxcsr: 0x1F80,
            fpu: exec::fpu::Fpu::new(),
            started: std::time::Instant::now(),
            count: 0,
            shadow: false,
            code_page: u64::MAX,
            code_base: 0,
            tlb: Box::new([[EMPTY; TLB_SIZE]; 3]),
            ram: memory.as_mut_ptr(),
            ram_len: memory.size(),
        }
    }

    /// TSC en nanosegundos reales, para que el guest lo calibre bien contra el PIT.
    pub(crate) fn tsc(&self) -> u64 {
        self.started.elapsed().as_nanos() as u64
    }

    pub(crate) fn cpl(&self) -> u8 {
        (self.cs & 3) as u8
    }

    pub(crate) fn flush_tlb(&mut self) {
        self.tlb.fill([EMPTY; TLB_SIZE]);
        self.code_page = u64::MAX;
    }

    pub(crate) fn invalidate(&mut self, va: u64) {
        self.code_page = u64::MAX;
        let i = (va >> 12) as usize % TLB_SIZE;
        for table in self.tlb.iter_mut() {
            table[i] = EMPTY;
        }
    }

    #[inline]
    fn read_phys(&self, pa: u64, size: usize) -> u64 {
        if pa as usize > self.ram_len.saturating_sub(size) {
            return u64::MAX >> (64 - 8 * size as u32);
        }
        // SAFETY: el rango está dentro de la RAM del guest.
        unsafe {
            let p = self.ram.add(pa as usize);
            match size {
                1 => u64::from(p.read()),
                2 => u64::from(p.cast::<u16>().read_unaligned()),
                4 => u64::from(p.cast::<u32>().read_unaligned()),
                _ => p.cast::<u64>().read_unaligned(),
            }
        }
    }

    #[inline]
    fn write_phys(&mut self, pa: u64, size: usize, value: u64) {
        if pa as usize > self.ram_len.saturating_sub(size) {
            return;
        }
        // SAFETY: el rango está dentro de la RAM del guest.
        unsafe {
            let p = self.ram.add(pa as usize);
            match size {
                1 => p.write(value as u8),
                2 => p.cast::<u16>().write_unaligned(value as u16),
                4 => p.cast::<u32>().write_unaligned(value as u32),
                _ => p.cast::<u64>().write_unaligned(value),
            }
        }
    }

    /// Copia o rellena de una vez el tramo de un `REP MOVS`/`STOS` que cabe en una página.
    /// Devuelve los elementos hechos; 0 si hay que ir de uno en uno.
    pub(crate) fn bulk(&mut self, source: Option<u64>, target: u64, fill: u64, size: u64, count: u64) -> Exec<u64> {
        let room = |a: u64| (0x1000 - (a & 0xFFF)) / size;
        let mut n = count.min(room(target));
        if let Some(s) = source {
            n = n.min(room(s));
        }
        if n == 0 {
            return Ok(0);
        }
        let user = self.cpl() == 3;
        let bytes = (n * size) as usize;
        let from = match source {
            Some(s) => Some(self.translate(s, Access::Read, user)? as usize),
            None => None,
        };
        let to = self.translate(target, Access::Write, user)? as usize;
        let limit = self.ram_len.saturating_sub(bytes);
        if to > limit || from.is_some_and(|f| f > limit || (f < to + bytes && to < f + bytes)) {
            return Ok(0);
        }
        // SAFETY: ambos rangos están dentro de la RAM y no se solapan.
        unsafe {
            match from {
                Some(f) => std::ptr::copy_nonoverlapping(self.ram.add(f), self.ram.add(to), bytes),
                None if size == 1 => std::ptr::write_bytes(self.ram.add(to), fill as u8, bytes),
                None => {
                    let pattern = fill.to_le_bytes();
                    for k in 0..n as usize {
                        std::ptr::copy_nonoverlapping(pattern.as_ptr(), self.ram.add(to + k * size as usize), size as usize);
                    }
                }
            }
        }
        Ok(n)
    }
    /// Traduce una dirección virtual a física, con caché.
    #[inline(always)]
    pub(crate) fn translate(&mut self, va: u64, access: Access, user: bool) -> Exec<u64> {
        let vpn = va >> 12;
        let i = vpn as usize % TLB_SIZE;
        let tag = (vpn << 1) | u64::from(user);
        let e = self.tlb[access as usize][i];
        if e.tag == tag {
            return Ok(e.page | (va & 0xFFF));
        }
        let pa = self.walk(va, access, user)?;
        self.tlb[access as usize][i] = TlbEntry { tag, page: pa & !0xFFF };
        Ok(pa)
    }

    #[cold]
    fn walk(&mut self, va: u64, access: Access, user: bool) -> Exec<u64> {
        const PRESENT: u64 = 1;
        const WRITABLE: u64 = 2;
        const USER: u64 = 4;
        const ACCESSED: u64 = 0x20;
        const DIRTY: u64 = 0x40;
        const LARGE: u64 = 0x80;
        const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

        if (((va as i64) << 16) >> 16) as u64 != va {
            return Err(Fault::gp());
        }
        let mut table = self.cr3 & ADDRESS;
        let (mut writable, mut user_page, mut no_exec) = (true, true, false);
        let mut level = 3;
        let fault = |cpu: &mut Self, present: bool| {
            cpu.cr2 = va;
            let code = u32::from(present)
                | u32::from(access == Access::Write) << 1
                | u32::from(user) << 2
                | u32::from(access == Access::Fetch) << 4;
            Fault { vector: 14, code: Some(code) }
        };
        loop {
            let at = table + ((va >> (12 + 9 * level)) & 511) * 8;
            let entry = self.read_phys(at, 8);
            if entry & PRESENT == 0 {
                return Err(fault(self, false));
            }
            writable &= entry & WRITABLE != 0;
            user_page &= entry & USER != 0;
            no_exec |= entry >> 63 != 0 && self.efer & 0x800 != 0;
            let leaf = level == 0 || (level < 3 && entry & LARGE != 0);
            if leaf {
                let write_protect = user || self.cr0 & (1 << 16) != 0;
                if (user && !user_page)
                    || (access == Access::Write && !writable && write_protect)
                    || (access == Access::Fetch && no_exec)
                {
                    return Err(fault(self, true));
                }
                let dirty = if access == Access::Write { DIRTY } else { 0 };
                if entry & (ACCESSED | dirty) != ACCESSED | dirty {
                    self.write_phys(at, 8, entry | ACCESSED | dirty);
                }
                let offset = (1u64 << (12 + 9 * level)) - 1;
                return Ok((entry & ADDRESS & !offset) | (va & offset));
            }
            self.write_phys(at, 8, entry | ACCESSED);
            table = entry & ADDRESS;
            level -= 1;
        }
    }

    #[inline]
    pub(crate) fn load_as(&mut self, va: u64, size: u8, user: bool) -> Exec<u64> {
        let size = usize::from(size);
        if (va & 0xFFF) as usize + size <= 0x1000 {
            let pa = self.translate(va, Access::Read, user)?;
            Ok(self.read_phys(pa, size))
        } else {
            let mut value = 0;
            for i in 0..size {
                let pa = self.translate(va.wrapping_add(i as u64), Access::Read, user)?;
                value |= self.read_phys(pa, 1) << (8 * i);
            }
            Ok(value)
        }
    }

    #[inline]
    pub(crate) fn load(&mut self, va: u64, size: u8) -> Exec<u64> {
        let user = self.cpl() == 3;
        self.load_as(va, size, user)
    }

    fn store_as(&mut self, va: u64, size: u8, value: u64, user: bool) -> Exec<()> {
        let size = usize::from(size);
        if (va & 0xFFF) as usize + size <= 0x1000 {
            let pa = self.translate(va, Access::Write, user)?;
            self.write_phys(pa, size, value);
        } else {
            // Se comprueban las dos páginas antes de escribir nada.
            self.translate(va, Access::Write, user)?;
            self.translate(va.wrapping_add(size as u64 - 1), Access::Write, user)?;
            for i in 0..size {
                let pa = self.translate(va.wrapping_add(i as u64), Access::Write, user)?;
                self.write_phys(pa, 1, value >> (8 * i));
            }
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn store(&mut self, va: u64, size: u8, value: u64) -> Exec<()> {
        let user = self.cpl() == 3;
        self.store_as(va, size, value, user)
    }

    pub(crate) fn push(&mut self, value: u64) -> Exec<()> {
        let rsp = self.regs[RSP].wrapping_sub(8);
        self.store(rsp, 8, value)?;
        self.regs[RSP] = rsp;
        Ok(())
    }

    pub(crate) fn pop(&mut self) -> Exec<u64> {
        let value = self.load(self.regs[RSP], 8)?;
        self.regs[RSP] = self.regs[RSP].wrapping_add(8);
        Ok(value)
    }

    /// Indica si se puede entregar ahora una interrupción externa.
    pub fn interruptible(&self) -> bool {
        self.rflags & IF != 0 && !self.shadow
    }

    /// Entrega una interrupción externa.
    pub fn interrupt(&mut self, vector: u8) -> Result<(), String> {
        self.deliver(vector, None, false)
            .map_err(|f| format!("fallo {} al entregar la interrupción {vector}", f.vector))
    }

    /// Salta a la puerta `vector` de la IDT.
    pub(crate) fn deliver(&mut self, vector: u8, code: Option<u32>, software: bool) -> Exec<()> {
        let offset = u64::from(vector) * 16;
        if offset + 15 > u64::from(self.idtr.limit) {
            return Err(Fault::gp());
        }
        let low = self.load_as(self.idtr.base + offset, 8, false)?;
        let high = self.load_as(self.idtr.base + offset + 8, 8, false)?;
        let kind = (low >> 40) & 0xF;
        let dpl = ((low >> 45) & 3) as u8;
        if low & (1 << 47) == 0 || (software && dpl < self.cpl()) {
            return Err(Fault::gp());
        }
        let target = (low & 0xFFFF) | ((low >> 32) & 0xFFFF_0000) | (high << 32);
        let selector = (low >> 16) as u16;
        let ist = (low >> 32) & 7;
        let new_cpl = (selector & 3) as u8;
        let (old_ss, old_rsp, old_cs) = (self.ss, self.regs[RSP], self.cs);

        let mut rsp = old_rsp;
        if ist != 0 {
            rsp = self.load_as(self.tr_base + 36 + (ist - 1) * 8, 8, false)?;
        } else if new_cpl < self.cpl() {
            rsp = self.load_as(self.tr_base + 4, 8, false)?;
        }
        rsp &= !15;
        let mut frame = vec![u64::from(old_ss), old_rsp, self.rflags, u64::from(old_cs), self.rip];
        frame.extend(code.map(u64::from));
        for value in frame {
            rsp = rsp.wrapping_sub(8);
            self.store_as(rsp, 8, value, false)?;
        }
        if new_cpl < (old_cs & 3) as u8 {
            self.ss = u16::from(new_cpl);
        }
        self.cs = selector;
        self.regs[RSP] = rsp;
        self.rip = target;
        self.rflags &= !(TF | NT);
        if kind == 0xE {
            self.rflags &= !IF;
        }
        Ok(())
    }

    /// Ejecuta hasta `budget` instrucciones.
    pub fn run(&mut self, budget: u64, io: &mut dyn IoBus) -> LongExit {
        for _ in 0..budget {
            let start = self.rip;
            let rsp = self.regs[RSP];
            self.shadow = false;
            self.count += 1;
            match self.step(io) {
                Ok(None) => {}
                Ok(Some(exit)) => {
                    if let LongExit::Error(text) = exit {
                        self.rip = start;
                        return LongExit::Error(text);
                    }
                    return exit;
                }
                Err(fault) => {
                    // Las excepciones de fallo vuelven a la misma instrucción.
                    self.rip = start;
                    self.regs[RSP] = rsp;
                    if let Err(second) = self.deliver(fault.vector, fault.code, false) {
                        return LongExit::Error(format!(
                            "fallo doble: excepción {} y después {} (RIP=0x{start:X}, CR2=0x{:X})",
                            fault.vector, second.vector, self.cr2
                        ));
                    }
                }
            }
        }
        LongExit::Budget
    }
}
