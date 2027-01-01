//! Decodificación y ejecución de instrucciones en modo de 64 bits.

use super::*;

pub(super) mod fpu;
mod sse;

/// Prefijos y operandos de la instrucción en curso.
#[derive(Default)]
struct Insn {
    rex: u8,
    op66: bool,
    addr32: bool,
    rep: u8,
    segment: u64,
    reg: u8,
    rm: u8,
    /// `true` si el operando r/m está en memoria.
    memory: bool,
    ea: u64,
    rip_relative: bool,
}

impl Insn {
    /// Tamaño de operando de las instrucciones que no son de 8 bits.
    fn size(&self) -> u8 {
        if self.rex & 8 != 0 {
            8
        } else if self.op66 {
            2
        } else {
            4
        }
    }
}

fn mask(size: u8) -> u64 {
    u64::MAX >> (64 - 8 * u32::from(size))
}

fn sign(size: u8) -> u64 {
    1 << (8 * u32::from(size) - 1)
}

fn sext(value: u64, size: u8) -> u64 {
    let shift = 64 - 8 * u32::from(size);
    (((value << shift) as i64) >> shift) as u64
}

impl LongCpu {
    #[inline(always)]
    fn fetch8(&mut self) -> Exec<u8> {
        // La clave incluye el nivel de privilegio, que decide si la página es accesible.
        let page = (self.rip & !0xFFF) | u64::from(self.cs & 3);
        if page != self.code_page {
            let user = self.cpl() == 3;
            self.code_base = self.translate(self.rip, Access::Fetch, user)? & !0xFFF;
            self.code_page = page;
        }
        let pa = self.code_base | (self.rip & 0xFFF);
        self.rip = self.rip.wrapping_add(1);
        Ok(self.read_phys(pa, 1) as u8)
    }
    fn fetch(&mut self, size: u8) -> Exec<u64> {
        let mut value = 0;
        for i in 0..size {
            value |= u64::from(self.fetch8()?) << (8 * i);
        }
        Ok(value)
    }

    /// Inmediato de 16 o 32 bits según el tamaño de operando, extendido con signo.
    fn imm_z(&mut self, size: u8) -> Exec<u64> {
        let n = size.min(4);
        Ok(sext(self.fetch(n)?, n))
    }

    fn imm8s(&mut self) -> Exec<u64> {
        Ok(sext(u64::from(self.fetch8()?), 1))
    }

    #[inline(always)]
    fn modrm(&mut self, i: &mut Insn) -> Exec<()> {
        let byte = self.fetch8()?;
        let mode = byte >> 6;
        i.reg = ((byte >> 3) & 7) | ((i.rex & 4) << 1);
        let rm = byte & 7;
        i.rm = rm | ((i.rex & 1) << 3);
        if mode == 3 {
            return Ok(());
        }
        i.memory = true;
        let mut ea: u64 = 0;
        let mut disp = match mode {
            1 => 1,
            2 => 4,
            _ => 0,
        };
        if rm == 4 {
            let sib = self.fetch8()?;
            let index = ((sib >> 3) & 7) | ((i.rex & 2) << 2);
            let base = (sib & 7) | ((i.rex & 1) << 3);
            if index != 4 {
                ea = self.regs[usize::from(index)] << (sib >> 6);
            }
            if sib & 7 == 5 && mode == 0 {
                disp = 4;
            } else {
                ea = ea.wrapping_add(self.regs[usize::from(base)]);
            }
        } else if rm == 5 && mode == 0 {
            // Relativo al final de la instrucción, que aún no se conoce.
            i.rip_relative = true;
            disp = 4;
        } else {
            ea = self.regs[usize::from(i.rm)];
        }
        if disp > 0 {
            ea = ea.wrapping_add(sext(self.fetch(disp)?, disp));
        }
        i.ea = ea;
        Ok(())
    }

    /// Dirección del operando en memoria. Se pide después de leer los inmediatos.
    fn address(&self, i: &Insn) -> u64 {
        let mut ea = i.ea;
        if i.rip_relative {
            ea = ea.wrapping_add(self.rip);
        }
        if i.addr32 {
            ea &= 0xFFFF_FFFF;
        }
        ea.wrapping_add(i.segment)
    }

    fn reg(&self, index: u8, size: u8, rex: u8) -> u64 {
        // Sin REX, los registros de 8 bits 4 a 7 son AH, CH, DH y BH.
        if size == 1 && rex == 0 && (4..8).contains(&index) {
            return (self.regs[usize::from(index - 4)] >> 8) & 0xFF;
        }
        self.regs[usize::from(index)] & mask(size)
    }

    fn set_reg(&mut self, index: u8, size: u8, rex: u8, value: u64) {
        if size == 1 && rex == 0 && (4..8).contains(&index) {
            let r = &mut self.regs[usize::from(index - 4)];
            *r = (*r & !0xFF00) | ((value & 0xFF) << 8);
            return;
        }
        let r = &mut self.regs[usize::from(index)];
        match size {
            8 => *r = value,
            // Escribir 32 bits borra la mitad alta.
            4 => *r = value & 0xFFFF_FFFF,
            _ => *r = (*r & !mask(size)) | (value & mask(size)),
        }
    }

    fn rm_read(&mut self, i: &Insn, size: u8) -> Exec<u64> {
        if i.memory {
            let a = self.address(i);
            self.load(a, size)
        } else {
            Ok(self.reg(i.rm, size, i.rex))
        }
    }

    fn rm_write(&mut self, i: &Insn, size: u8, value: u64) -> Exec<()> {
        if i.memory {
            let a = self.address(i);
            self.store(a, size, value)
        } else {
            self.set_reg(i.rm, size, i.rex, value);
            Ok(())
        }
    }

    fn set_flags(&mut self, flags: u64, bits: u64) {
        self.rflags = (self.rflags & !flags) | (bits & flags);
    }

    fn result_flags(value: u64, size: u8) -> u64 {
        let v = value & mask(size);
        let mut f = 0;
        if v == 0 {
            f |= ZF;
        }
        if v & sign(size) != 0 {
            f |= SF;
        }
        if (v as u8).count_ones().is_multiple_of(2) {
            f |= PF;
        }
        f
    }

    fn add(&mut self, a: u64, b: u64, carry: u64, size: u8) -> u64 {
        let wide = u128::from(a) + u128::from(b) + u128::from(carry);
        let r = (wide as u64) & mask(size);
        let mut f = Self::result_flags(r, size);
        if wide > u128::from(mask(size)) {
            f |= CF;
        }
        if !(a ^ b) & (a ^ r) & sign(size) != 0 {
            f |= OF;
        }
        f |= (a ^ b ^ r) & AF;
        self.set_flags(CF | OF | AF | ZF | SF | PF, f);
        r
    }

    fn sub(&mut self, a: u64, b: u64, borrow: u64, size: u8) -> u64 {
        let r = a.wrapping_sub(b).wrapping_sub(borrow) & mask(size);
        let mut f = Self::result_flags(r, size);
        if u128::from(a) < u128::from(b) + u128::from(borrow) {
            f |= CF;
        }
        if (a ^ b) & (a ^ r) & sign(size) != 0 {
            f |= OF;
        }
        f |= (a ^ b ^ r) & AF;
        self.set_flags(CF | OF | AF | ZF | SF | PF, f);
        r
    }

    fn logic(&mut self, r: u64, size: u8) -> u64 {
        let f = Self::result_flags(r, size);
        self.set_flags(CF | OF | AF | ZF | SF | PF, f);
        r & mask(size)
    }

    /// Operaciones 0..7 del grupo aritmético: ADD OR ADC SBB AND SUB XOR CMP.
    fn alu(&mut self, op: u8, a: u64, b: u64, size: u8) -> u64 {
        let (a, b) = (a & mask(size), b & mask(size));
        let c = self.rflags & CF;
        match op {
            0 => self.add(a, b, 0, size),
            1 => self.logic(a | b, size),
            2 => self.add(a, b, c, size),
            3 => self.sub(a, b, c, size),
            4 => self.logic(a & b, size),
            5 | 7 => self.sub(a, b, 0, size),
            _ => self.logic(a ^ b, size),
        }
    }

    /// INC y DEC no tocan el acarreo.
    fn inc_dec(&mut self, a: u64, down: bool, size: u8) -> u64 {
        let carry = self.rflags & CF;
        let r = if down { self.sub(a, 1, 0, size) } else { self.add(a, 1, 0, size) };
        self.set_flags(CF, carry);
        r
    }

    /// ROL ROR RCL RCR SHL SHR SHL SAR.
    fn shift(&mut self, op: u8, value: u64, count: u64, size: u8) -> u64 {
        let bits = 8 * u32::from(size);
        let count = (count & if size == 8 { 63 } else { 31 }) as u32;
        if count == 0 {
            return value;
        }
        let v = value & mask(size);
        let msb = |x: u64| u64::from(x & sign(size) != 0);
        match op {
            0 | 1 => {
                let n = count % bits;
                let r = if n == 0 {
                    v
                } else if op == 0 {
                    ((v << n) | (v >> (bits - n))) & mask(size)
                } else {
                    ((v >> n) | (v << (bits - n))) & mask(size)
                };
                let (cf, of) = if op == 0 {
                    (r & 1, msb(r) ^ (r & 1))
                } else {
                    (msb(r), msb(r) ^ ((r >> (bits - 2)) & 1))
                };
                self.set_flags(CF | OF, cf | (of * OF));
                r
            }
            2 | 3 => {
                let width = bits + 1;
                let n = count % width;
                let wide = u128::from(v) | (u128::from(self.rflags & CF) << bits);
                let limit = (1u128 << width) - 1;
                let turned = if n == 0 {
                    wide
                } else if op == 2 {
                    ((wide << n) | (wide >> (width - n))) & limit
                } else {
                    ((wide >> n) | (wide << (width - n))) & limit
                };
                let r = turned as u64 & mask(size);
                let cf = ((turned >> bits) & 1) as u64;
                let of = if op == 2 { msb(r) ^ cf } else { msb(r) ^ ((r >> (bits - 2)) & 1) };
                self.set_flags(CF | OF, cf | (of * OF));
                r
            }
            _ => {
                let (r, cf, of) = match op {
                    5 => {
                        let r = v >> count.min(63);
                        (r, (v >> (count - 1).min(63)) & 1, msb(v))
                    }
                    7 => {
                        let s = sext(v, size) as i64;
                        let r = (s >> count.min(63)) as u64 & mask(size);
                        (r, (s >> (count - 1).min(63)) as u64 & 1, 0)
                    }
                    _ => {
                        let r = (v << count.min(63)) & mask(size);
                        let cf = if count <= bits { (v >> (bits - count)) & 1 } else { 0 };
                        (r, cf, msb(r) ^ cf)
                    }
                };
                let f = Self::result_flags(r, size) | cf | (of * OF);
                self.set_flags(CF | OF | ZF | SF | PF, f);
                r
            }
        }
    }

    /// SHLD y SHRD.
    fn double_shift(&mut self, left: bool, a: u64, b: u64, count: u64, size: u8) -> u64 {
        let bits = 8 * u32::from(size);
        let count = (count & if size == 8 { 63 } else { 31 }) as u32;
        if count == 0 || count > bits {
            return a;
        }
        let (a, b) = (a & mask(size), b & mask(size));
        let (r, cf) = if left {
            let wide = (u128::from(a) << bits) | u128::from(b);
            (((wide << count) >> bits) as u64, ((a >> (bits - count)) & 1))
        } else {
            let wide = (u128::from(b) << bits) | u128::from(a);
            ((wide >> count) as u64, (a >> (count - 1)) & 1)
        };
        let r = r & mask(size);
        let of = u64::from((r ^ a) & sign(size) != 0);
        let f = Self::result_flags(r, size) | cf | (of * OF);
        self.set_flags(CF | OF | ZF | SF | PF, f);
        r
    }

    fn condition(&self, code: u8) -> bool {
        let f = |x| self.rflags & x != 0;
        let result = match code >> 1 {
            0 => f(OF),
            1 => f(CF),
            2 => f(ZF),
            3 => f(CF) || f(ZF),
            4 => f(SF),
            5 => f(PF),
            6 => f(SF) != f(OF),
            _ => f(ZF) || f(SF) != f(OF),
        };
        result != (code & 1 != 0)
    }

    fn multiply(&mut self, signed: bool, a: u64, b: u64, size: u8) -> (u64, u64) {
        let bits = 8 * u32::from(size);
        let product = if signed {
            (i128::from(sext(a, size) as i64) * i128::from(sext(b, size) as i64)) as u128
        } else {
            u128::from(a & mask(size)) * u128::from(b & mask(size))
        };
        let low = product as u64 & mask(size);
        let high = (product >> bits) as u64 & mask(size);
        let overflow = if signed {
            product as i128 != i128::from(sext(low, size) as i64)
        } else {
            high != 0
        };
        self.set_flags(CF | OF, if overflow { CF | OF } else { 0 });
        (low, high)
    }

    fn divide(&mut self, signed: bool, divisor: u64, size: u8, rex: u8) -> Exec<()> {
        let bits = 8 * u32::from(size);
        let (low, high) = if size == 1 {
            let ax = self.regs[RAX] & 0xFFFF;
            (ax & 0xFF, ax >> 8)
        } else {
            (self.regs[RAX] & mask(size), self.regs[RDX] & mask(size))
        };
        let dividend = (u128::from(high) << bits) | u128::from(low);
        let divisor = divisor & mask(size);
        if divisor == 0 {
            return Err(Fault::de());
        }
        let (q, r) = if signed {
            let shift = 128 - 2 * bits;
            let n = ((dividend << shift) as i128) >> shift;
            let d = i128::from(sext(divisor, size) as i64);
            let q = n.checked_div(d).ok_or_else(Fault::de)?;
            let limit = 1i128 << (bits - 1);
            if q >= limit || q < -limit {
                return Err(Fault::de());
            }
            (q as u64, (n % d) as u64)
        } else {
            let q = dividend / u128::from(divisor);
            if q > u128::from(mask(size)) {
                return Err(Fault::de());
            }
            (q as u64, (dividend % u128::from(divisor)) as u64)
        };
        if size == 1 {
            self.set_reg(0, 2, rex, (q & 0xFF) | ((r & 0xFF) << 8));
        } else {
            self.set_reg(0, size, rex, q);
            self.set_reg(2, size, rex, r);
        }
        Ok(())
    }

    /// Lee el descriptor de `selector` de la GDT.
    fn descriptor(&mut self, selector: u16) -> Exec<(u64, u64)> {
        let at = self.gdtr.base + u64::from(selector & !7);
        Ok((self.load_as(at, 8, false)?, self.load_as(at + 8, 8, false)?))
    }

    fn load_segment(&mut self, which: u8, selector: u16) -> Exec<()> {
        let mut base = 0;
        if selector & !7 != 0 {
            let (low, _) = self.descriptor(selector)?;
            base = ((low >> 16) & 0xFF_FFFF) | ((low >> 32) & 0xFF00_0000);
        }
        match which {
            0 => self.es = selector,
            2 => {
                self.ss = selector;
                self.shadow = true;
            }
            3 => self.ds = selector,
            4 => {
                self.fs = selector;
                self.fs_base = base;
            }
            5 => {
                self.gs = selector;
                self.gs_base = base;
            }
            _ => return Err(Fault::ud()),
        }
        Ok(())
    }

    fn privileged(&self) -> Exec<()> {
        if self.cpl() == 0 {
            Ok(())
        } else {
            Err(Fault::gp())
        }
    }

    #[inline(never)]
    fn string_op(&mut self, i: &Insn, op: u8, size: u8, io: &mut dyn IoBus) -> Exec<()> {
        let step = if self.rflags & DF != 0 { 0u64.wrapping_sub(u64::from(size)) } else { u64::from(size) };
        let address_mask = if i.addr32 { 0xFFFF_FFFF } else { u64::MAX };
        let repeat = i.rep != 0;
        // Se ejecuta por tandas para que las interrupciones puedan entrar.
        for _ in 0..4096 {
            if repeat && self.regs[RCX] & address_mask == 0 {
                return Ok(());
            }
            let source = (self.regs[RSI] & address_mask).wrapping_add(i.segment);
            let target = self.regs[RDI] & address_mask;
            let port = self.regs[RDX] as u16;
            let mut compared = false;
            if repeat && self.rflags & DF == 0 && matches!(op, 0xA4 | 0xA5 | 0xAA | 0xAB) {
                let from = (op < 0xAA).then_some(source);
                let count = self.regs[RCX] & address_mask;
                let done = self.bulk(from, target, self.regs[RAX], u64::from(size), count)?;
                if done > 0 {
                    let bytes = done * u64::from(size);
                    if from.is_some() {
                        self.regs[RSI] = self.regs[RSI].wrapping_add(bytes);
                    }
                    self.regs[RDI] = self.regs[RDI].wrapping_add(bytes);
                    self.regs[RCX] = self.regs[RCX].wrapping_sub(done) & address_mask;
                    continue;
                }
            }
            match op {
                0x6C | 0x6D => {
                    let v = io.io_in(port, size);
                    self.store(target, size, u64::from(v))?;
                }
                0x6E | 0x6F => {
                    let v = self.load(source, size)?;
                    io.io_out(port, v as u32, size);
                }
                0xA4 | 0xA5 => {
                    let v = self.load(source, size)?;
                    self.store(target, size, v)?;
                }
                0xA6 | 0xA7 => {
                    let a = self.load(source, size)?;
                    let b = self.load(target, size)?;
                    self.sub(a, b, 0, size);
                    compared = true;
                }
                0xAA | 0xAB => self.store(target, size, self.regs[RAX] & mask(size))?,
                0xAC | 0xAD => {
                    let v = self.load(source, size)?;
                    self.set_reg(0, size, i.rex, v);
                }
                _ => {
                    let v = self.load(target, size)?;
                    self.sub(self.regs[RAX] & mask(size), v, 0, size);
                    compared = true;
                }
            }
            if matches!(op, 0x6E | 0x6F | 0xA4..=0xA7 | 0xAC | 0xAD) {
                self.regs[RSI] = self.regs[RSI].wrapping_add(step);
            }
            if matches!(op, 0x6C | 0x6D | 0xA4..=0xA7 | 0xAA | 0xAB | 0xAE | 0xAF) {
                self.regs[RDI] = self.regs[RDI].wrapping_add(step);
            }
            if !repeat {
                return Ok(());
            }
            self.regs[RCX] = self.regs[RCX].wrapping_sub(1) & address_mask;
            // REPE termina cuando difieren; REPNE, cuando coinciden.
            if compared && (self.rflags & ZF != 0) != (i.rep == 0xF3) {
                return Ok(());
            }
        }
        // Quedan iteraciones: se repite la instrucción.
        Err(Fault { vector: AGAIN, code: None })
    }

    pub(super) fn step(&mut self, io: &mut dyn IoBus) -> Exec<Option<LongExit>> {
        let start = self.rip;
        let mut i = Insn::default();
        let mut op;
        loop {
            op = self.fetch8()?;
            match op {
                0x66 => i.op66 = true,
                0x67 => i.addr32 = true,
                0xF0 => {}
                0xF2 | 0xF3 => i.rep = op,
                0x26 | 0x2E | 0x36 | 0x3E => {}
                0x64 => i.segment = self.fs_base,
                0x65 => i.segment = self.gs_base,
                0x40..=0x4F => {
                    i.rex = op;
                    continue;
                }
                _ => break,
            }
            // Un prefijo tras REX lo anula.
            i.rex = 0;
        }
        match self.one_byte(&mut i, op, io) {
            Err(Fault { vector: AGAIN, .. }) => {
                self.rip = start;
                Ok(None)
            }
            other => other,
        }
    }

    fn one_byte(&mut self, i: &mut Insn, op: u8, io: &mut dyn IoBus) -> Exec<Option<LongExit>> {
        let size = i.size();
        let byte_or = |s: u8| if op & 1 == 0 { 1 } else { s };
        let rex = i.rex;
        match op {
            0x0F => return self.two_byte(i, io),
            0x00..=0x3F => {
                let kind = op >> 3;
                let size = byte_or(size);
                match op & 7 {
                    0..=3 => {
                        self.modrm(i)?;
                        let (r, m) = (self.reg(i.reg, size, rex), self.rm_read(i, size)?);
                        let to_reg = op & 2 != 0;
                        let flags = self.rflags;
                        let (a, b) = if to_reg { (r, m) } else { (m, r) };
                        let v = self.alu(kind, a, b, size);
                        if kind != 7 {
                            if to_reg {
                                self.set_reg(i.reg, size, rex, v);
                            } else if let Err(fault) = self.rm_write(i, size, v) {
                                self.rflags = flags;
                                return Err(fault);
                            }
                        }
                    }
                    4 | 5 => {
                        let imm = self.imm_z(size)?;
                        let a = self.reg(0, size, rex);
                        let v = self.alu(kind, a, imm, size);
                        if kind != 7 {
                            self.set_reg(0, size, rex, v);
                        }
                    }
                    _ => return Err(Fault::ud()),
                }
            }
            0x50..=0x57 => {
                let r = usize::from((op & 7) | ((rex & 1) << 3));
                self.push(self.regs[r])?;
            }
            0x58..=0x5F => {
                let v = self.pop()?;
                self.regs[usize::from((op & 7) | ((rex & 1) << 3))] = v;
            }
            0x63 => {
                self.modrm(i)?;
                let v = self.rm_read(i, 4)?;
                let v = if size == 8 { sext(v, 4) } else { v };
                self.set_reg(i.reg, size, rex, v);
            }
            0x68 => {
                let v = self.imm_z(4)?;
                self.push(v)?;
            }
            0x6A => {
                let v = self.imm8s()?;
                self.push(v)?;
            }
            0x69 | 0x6B => {
                self.modrm(i)?;
                let b = if op == 0x69 { self.imm_z(size)? } else { self.imm8s()? };
                let a = self.rm_read(i, size)?;
                let (low, _) = self.multiply(true, a, b, size);
                self.set_reg(i.reg, size, rex, low);
            }
            0x70..=0x7F => {
                let d = self.imm8s()?;
                if self.condition(op & 15) {
                    self.rip = self.rip.wrapping_add(d);
                }
            }
            0x80 | 0x81 | 0x83 => {
                let size = if op == 0x80 { 1 } else { size };
                self.modrm(i)?;
                let imm = if op == 0x81 { self.imm_z(size)? } else { self.imm8s()? };
                let kind = i.reg & 7;
                let a = self.rm_read(i, size)?;
                let flags = self.rflags;
                let v = self.alu(kind, a, imm, size);
                if kind != 7 {
                    if let Err(fault) = self.rm_write(i, size, v) {
                        self.rflags = flags;
                        return Err(fault);
                    }
                }
            }
            0x84 | 0x85 => {
                let size = byte_or(size);
                self.modrm(i)?;
                let (a, b) = (self.rm_read(i, size)?, self.reg(i.reg, size, rex));
                self.logic(a & b, size);
            }
            0x86 | 0x87 => {
                let size = byte_or(size);
                self.modrm(i)?;
                let (a, b) = (self.rm_read(i, size)?, self.reg(i.reg, size, rex));
                self.rm_write(i, size, b)?;
                self.set_reg(i.reg, size, rex, a);
            }
            0x88 | 0x89 => {
                let size = byte_or(size);
                self.modrm(i)?;
                let v = self.reg(i.reg, size, rex);
                self.rm_write(i, size, v)?;
            }
            0x8A | 0x8B => {
                let size = byte_or(size);
                self.modrm(i)?;
                let v = self.rm_read(i, size)?;
                self.set_reg(i.reg, size, rex, v);
            }
            0x8C => {
                self.modrm(i)?;
                let v = match i.reg & 7 {
                    0 => self.es,
                    1 => self.cs,
                    2 => self.ss,
                    3 => self.ds,
                    4 => self.fs,
                    5 => self.gs,
                    _ => return Err(Fault::ud()),
                };
                let size = if i.memory { 2 } else { size };
                self.rm_write(i, size, u64::from(v))?;
            }
            0x8D => {
                self.modrm(i)?;
                if !i.memory {
                    return Err(Fault::ud());
                }
                // LEA no aplica la base del segmento.
                i.segment = 0;
                let a = self.address(i);
                self.set_reg(i.reg, size, rex, a);
            }
            0x8E => {
                self.modrm(i)?;
                let v = self.rm_read(i, 2)? as u16;
                self.load_segment(i.reg & 7, v)?;
            }
            0x8F => {
                let v = self.load(self.regs[RSP], 8)?;
                let old = self.regs[RSP];
                self.regs[RSP] = old.wrapping_add(8);
                self.modrm(i)?;
                self.rm_write(i, 8, v)?;
            }
            0x90..=0x97 => {
                let r = (op & 7) | ((rex & 1) << 3);
                // 0x90 sin REX.B es NOP, y no borra la mitad alta de RAX.
                if r != 0 {
                    let (a, b) = (self.reg(0, size, rex), self.reg(r, size, rex));
                    self.set_reg(0, size, rex, b);
                    self.set_reg(r, size, rex, a);
                }
            }
            0x98 => {
                let v = sext(self.regs[RAX], size / 2);
                self.set_reg(0, size, rex, v);
            }
            0x99 => {
                let v = if self.regs[RAX] & sign(size) != 0 { u64::MAX } else { 0 };
                self.set_reg(2, size, rex, v);
            }
            0x9B => {}
            0x9C => self.push(self.rflags & !0x0003_0000)?,
            0x9D => {
                let v = self.pop()?;
                self.restore_flags(v);
            }
            0x9E => {
                let ah = (self.regs[RAX] >> 8) & 0xFF;
                self.set_flags(SF | ZF | AF | PF | CF, ah);
            }
            0x9F => {
                let v = (self.rflags & 0xD5) | 2;
                self.set_reg(4, 1, 0, v);
            }
            0xA0..=0xA3 => {
                let size = byte_or(size);
                let n = if i.addr32 { 4 } else { 8 };
                let a = self.fetch(n)?.wrapping_add(i.segment);
                if op < 0xA2 {
                    let v = self.load(a, size)?;
                    self.set_reg(0, size, rex, v);
                } else {
                    self.store(a, size, self.reg(0, size, rex))?;
                }
            }
            0xA4..=0xA7 | 0xAA..=0xAF => self.string_op(i, op, byte_or(size), io)?,
            0x6C..=0x6F => {
                self.privileged()?;
                self.string_op(i, op, byte_or(size.min(4)), io)?;
                return Ok(Some(LongExit::Io));
            }
            0xA8 | 0xA9 => {
                let size = byte_or(size);
                let imm = self.imm_z(size)?;
                self.logic(self.reg(0, size, rex) & imm, size);
            }
            0xB0..=0xB7 => {
                let v = self.fetch(1)?;
                self.set_reg((op & 7) | ((rex & 1) << 3), 1, rex, v);
            }
            0xB8..=0xBF => {
                let v = self.fetch(size)?;
                self.set_reg((op & 7) | ((rex & 1) << 3), size, rex, v);
            }
            0xC0 | 0xC1 | 0xD0..=0xD3 => {
                let size = byte_or(size);
                self.modrm(i)?;
                let count = match op {
                    0xC0 | 0xC1 => self.fetch(1)?,
                    0xD0 | 0xD1 => 1,
                    _ => self.regs[RCX] & 0xFF,
                };
                let a = self.rm_read(i, size)?;
                let flags = self.rflags;
                let v = self.shift(i.reg & 7, a, count, size);
                if let Err(fault) = self.rm_write(i, size, v) {
                    self.rflags = flags;
                    return Err(fault);
                }
            }
            0xC2 => {
                let n = self.fetch(2)?;
                self.rip = self.pop()?;
                self.regs[RSP] = self.regs[RSP].wrapping_add(n);
            }
            0xC3 => self.rip = self.pop()?,
            0xC6 | 0xC7 => {
                let size = byte_or(size);
                self.modrm(i)?;
                let v = self.imm_z(size)?;
                self.rm_write(i, size, v)?;
            }
            0xC9 => {
                let rbp = self.load(self.regs[RBP], 8)?;
                self.regs[RSP] = self.regs[RBP].wrapping_add(8);
                self.regs[RBP] = rbp;
            }
            0xCB => {
                // Retorno lejano: RIP y CS.
                let rsp = self.regs[RSP];
                let n = if size == 8 { 8 } else { 4 };
                let rip = self.load(rsp, n)?;
                let cs = self.load(rsp.wrapping_add(u64::from(n)), n)? as u16;
                if cs & 3 != self.cs & 3 {
                    return Ok(Some(LongExit::Error("retorno lejano con cambio de privilegio".into())));
                }
                self.regs[RSP] = rsp.wrapping_add(2 * u64::from(n));
                self.rip = rip;
                self.cs = cs;
            }
            0xCC => self.deliver(3, None, true)?,
            0xCD => {
                let v = self.fetch8()?;
                self.deliver(v, None, true)?;
            }
            0xCF => self.iret(size)?,
            0xD8..=0xDF => self.x87(i, op)?,
            0xE0..=0xE3 => {
                let d = self.imm8s()?;
                let take = if op == 0xE3 {
                    self.regs[RCX] == 0
                } else {
                    self.regs[RCX] = self.regs[RCX].wrapping_sub(1);
                    let zf = self.rflags & ZF != 0;
                    self.regs[RCX] != 0 && (op == 0xE2 || zf == (op == 0xE1))
                };
                if take {
                    self.rip = self.rip.wrapping_add(d);
                }
            }
            0xE4..=0xE7 | 0xEC..=0xEF => {
                self.privileged()?;
                let port = if op < 0xE8 { u16::from(self.fetch8()?) } else { self.regs[RDX] as u16 };
                let size = byte_or(size.min(4));
                if op & 2 == 0 {
                    let v = io.io_in(port, size);
                    self.set_reg(0, size, rex, u64::from(v));
                } else {
                    io.io_out(port, self.reg(0, size, rex) as u32, size);
                }
                return Ok(Some(LongExit::Io));
            }
            0xE8 => {
                let d = self.imm_z(4)?;
                self.push(self.rip)?;
                self.rip = self.rip.wrapping_add(d);
            }
            0xE9 => {
                let d = self.imm_z(4)?;
                self.rip = self.rip.wrapping_add(d);
            }
            0xEB => {
                let d = self.imm8s()?;
                self.rip = self.rip.wrapping_add(d);
            }
            0xF4 => {
                self.privileged()?;
                return Ok(Some(LongExit::Halt));
            }
            0xF5 => self.rflags ^= CF,
            0xF8 => self.rflags &= !CF,
            0xF9 => self.rflags |= CF,
            0xFA => {
                self.privileged()?;
                self.rflags &= !IF;
            }
            0xFB => {
                self.privileged()?;
                self.shadow = self.rflags & IF == 0;
                self.rflags |= IF;
            }
            0xFC => self.rflags &= !DF,
            0xFD => self.rflags |= DF,
            0xF6 | 0xF7 => {
                let size = byte_or(size);
                self.modrm(i)?;
                match i.reg & 7 {
                    0 | 1 => {
                        let imm = self.imm_z(size)?;
                        let a = self.rm_read(i, size)?;
                        self.logic(a & imm, size);
                    }
                    2 => {
                        let v = !self.rm_read(i, size)?;
                        self.rm_write(i, size, v & mask(size))?;
                    }
                    3 => {
                        let a = self.rm_read(i, size)?;
                        let flags = self.rflags;
                        let v = self.sub(0, a, 0, size);
                        if let Err(fault) = self.rm_write(i, size, v) {
                            self.rflags = flags;
                            return Err(fault);
                        }
                    }
                    k @ (4 | 5) => {
                        let b = self.rm_read(i, size)?;
                        let (low, high) = self.multiply(k == 5, self.regs[RAX] & mask(size), b, size);
                        if size == 1 {
                            self.set_reg(0, 2, rex, low | (high << 8));
                        } else {
                            self.set_reg(0, size, rex, low);
                            self.set_reg(2, size, rex, high);
                        }
                    }
                    k => {
                        let d = self.rm_read(i, size)?;
                        self.divide(k == 7, d, size, rex)?;
                    }
                }
            }
            0xFE | 0xFF => {
                let size = byte_or(size);
                self.modrm(i)?;
                match i.reg & 7 {
                    k @ (0 | 1) => {
                        let a = self.rm_read(i, size)?;
                        let flags = self.rflags;
                        let v = self.inc_dec(a, k == 1, size);
                        if let Err(fault) = self.rm_write(i, size, v) {
                            self.rflags = flags;
                            return Err(fault);
                        }
                    }
                    2 if op == 0xFF => {
                        let target = self.rm_read(i, 8)?;
                        self.push(self.rip)?;
                        self.rip = target;
                    }
                    4 if op == 0xFF => self.rip = self.rm_read(i, 8)?,
                    6 if op == 0xFF => {
                        let v = self.rm_read(i, 8)?;
                        self.push(v)?;
                    }
                    _ => return Err(Fault::ud()),
                }
            }
            _ => return Ok(Some(LongExit::Error(format!("instrucción no implementada: {op:02X}")))),
        }
        Ok(None)
    }

    fn restore_flags(&mut self, value: u64) {
        let mut allowed = CF | PF | AF | ZF | SF | TF | DF | OF | NT | AC | (1 << 21);
        if self.cpl() == 0 {
            allowed |= IF | 0x3000;
        }
        self.set_flags(allowed, value);
    }

    fn iret(&mut self, size: u8) -> Exec<()> {
        if size != 8 {
            return Err(Fault::ud());
        }
        let rsp = self.regs[RSP];
        let mut frame = [0u64; 5];
        for (n, slot) in frame.iter_mut().enumerate() {
            *slot = self.load(rsp.wrapping_add(8 * n as u64), 8)?;
        }
        let [rip, cs, flags, new_rsp, ss] = frame;
        self.restore_flags(flags);
        self.rip = rip;
        self.cs = cs as u16;
        self.ss = ss as u16;
        self.regs[RSP] = new_rsp;
        Ok(())
    }

    fn cpuid(&mut self) {
        let leaf = self.regs[RAX] as u32;
        let (a, b, c, d): (u32, u32, u32, u32) = match leaf {
            0 => (7, 0x756E_6547, 0x6C65_746E, 0x4965_6E69), // "GenuineIntel"
            1 => (
                0x0000_06F1,
                0x0000_0800,
                (1 << 13) | (1 << 31),
                // FPU TSC MSR PAE CX8 SEP PGE CMOV PAT CLFSH MMX FXSR SSE SSE2
                (1 << 0) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 8) | (1 << 11) | (1 << 13)
                    | (1 << 15) | (1 << 16) | (1 << 19) | (1 << 23) | (1 << 24) | (1 << 25) | (1 << 26),
            ),
            0x8000_0000 => (0x8000_0008, 0, 0, 0),
            // SYSCALL, NX y modo largo.
            0x8000_0001 => (0, 0, 1, (1 << 11) | (1 << 20) | (1 << 29)),
            0x8000_0008 => (0x3024, 0, 0, 0),
            _ => (0, 0, 0, 0),
        };
        self.regs[RAX] = u64::from(a);
        self.regs[RBX] = u64::from(b);
        self.regs[RCX] = u64::from(c);
        self.regs[RDX] = u64::from(d);
    }

    fn msr_read(&self, index: u32) -> u64 {
        match index {
            0x10 => self.tsc(),
            0x277 => self.pat,
            0xC000_0080 => self.efer,
            0xC000_0081 => self.star,
            0xC000_0082 => self.lstar,
            0xC000_0084 => self.sfmask,
            0xC000_0100 => self.fs_base,
            0xC000_0101 => self.gs_base,
            0xC000_0102 => self.kernel_gs_base,
            _ => 0,
        }
    }

    fn msr_write(&mut self, index: u32, value: u64) {
        match index {
            0x277 => self.pat = value,
            0xC000_0080 => {
                self.efer = value;
                self.flush_tlb();
            }
            0xC000_0081 => self.star = value,
            0xC000_0082 => self.lstar = value,
            0xC000_0084 => self.sfmask = value,
            0xC000_0100 => self.fs_base = value,
            0xC000_0101 => self.gs_base = value,
            0xC000_0102 => self.kernel_gs_base = value,
            _ => {}
        }
    }

    #[inline(never)]
    fn two_byte(&mut self, i: &mut Insn, io: &mut dyn IoBus) -> Exec<Option<LongExit>> {
        let _ = io;
        let op = self.fetch8()?;
        let size = i.size();
        let rex = i.rex;
        match op {
            0x00 => {
                self.privileged()?;
                self.modrm(i)?;
                match i.reg & 7 {
                    0 => self.rm_write(i, 2, 0)?,
                    1 => self.rm_write(i, 2, u64::from(self.tr))?,
                    2 => {
                        self.rm_read(i, 2)?;
                    }
                    3 => {
                        let selector = self.rm_read(i, 2)? as u16;
                        let (low, high) = self.descriptor(selector)?;
                        self.tr = selector;
                        self.tr_base = ((low >> 16) & 0xFF_FFFF) | ((low >> 32) & 0xFF00_0000) | (high << 32);
                    }
                    // VERR y VERW: el kernel usa VERW para vaciar buferes al salir.
                    4 | 5 => {
                        self.rm_read(i, 2)?;
                        self.rflags |= ZF;
                    }
                    _ => return Err(Fault::ud()),
                }
            }
            0x01 => return self.system_group(i),
            0x05 => {
                self.regs[RCX] = self.rip;
                self.regs[11] = self.rflags;
                self.rflags &= !self.sfmask;
                self.cs = ((self.star >> 32) as u16) & !3;
                self.ss = self.cs + 8;
                self.rip = self.lstar;
            }
            0x07 => {
                self.privileged()?;
                let base = (self.star >> 48) as u16;
                self.rip = self.regs[RCX];
                let flags = self.regs[11];
                self.restore_flags(flags);
                self.cs = (base + 16) | 3;
                self.ss = (base + 8) | 3;
            }
            0x06 => self.privileged()?,
            0x08 | 0x09 => self.privileged()?,
            0x0B => return Err(Fault::ud()),
            // Sugerencias de prelectura y NOP largos.
            0x0D | 0x18..=0x1F => self.modrm(i)?,
            0x20 | 0x22 => {
                self.privileged()?;
                self.modrm(i)?;
                if op == 0x20 {
                    let v = match i.reg {
                        0 => self.cr0,
                        2 => self.cr2,
                        3 => self.cr3,
                        4 => self.cr4,
                        8 => 0,
                        _ => return Err(Fault::ud()),
                    };
                    self.regs[usize::from(i.rm)] = v;
                } else {
                    let v = self.regs[usize::from(i.rm)];
                    match i.reg {
                        0 => self.cr0 = v | 0x10,
                        2 => self.cr2 = v,
                        3 => self.cr3 = v,
                        4 => self.cr4 = v,
                        8 => {}
                        _ => return Err(Fault::ud()),
                    }
                    if i.reg != 2 {
                        self.flush_tlb();
                    }
                }
            }
            // Registros de depuración: no hay puntos de parada.
            0x21 | 0x23 => {
                self.privileged()?;
                self.modrm(i)?;
                if op == 0x21 {
                    self.regs[usize::from(i.rm)] = 0;
                }
            }
            0x30 => {
                self.privileged()?;
                let v = (self.regs[RDX] << 32) | (self.regs[RAX] & 0xFFFF_FFFF);
                self.msr_write(self.regs[RCX] as u32, v);
            }
            0x31 | 0x32 => {
                let v = if op == 0x31 {
                    self.tsc()
                } else {
                    self.privileged()?;
                    self.msr_read(self.regs[RCX] as u32)
                };
                self.regs[RAX] = v & 0xFFFF_FFFF;
                self.regs[RDX] = v >> 32;
            }
            0x40..=0x4F => {
                self.modrm(i)?;
                let v = self.rm_read(i, size)?;
                let v = if self.condition(op & 15) { v } else { self.reg(i.reg, size, rex) };
                self.set_reg(i.reg, size, rex, v);
            }
            0x80..=0x8F => {
                let d = self.imm_z(4)?;
                if self.condition(op & 15) {
                    self.rip = self.rip.wrapping_add(d);
                }
            }
            0x90..=0x9F => {
                self.modrm(i)?;
                let v = u64::from(self.condition(op & 15));
                self.rm_write(i, 1, v)?;
            }
            0xA0 => self.push(u64::from(self.fs))?,
            0xA8 => self.push(u64::from(self.gs))?,
            0xA1 | 0xA9 => {
                let v = self.pop()? as u16;
                self.load_segment(if op == 0xA1 { 4 } else { 5 }, v)?;
            }
            0xA2 => self.cpuid(),
            0xA3 | 0xAB | 0xB3 | 0xBB | 0xBA => {
                self.modrm(i)?;
                let (kind, mut index) = if op == 0xBA {
                    let k = i.reg & 7;
                    if k < 4 {
                        return Err(Fault::ud());
                    }
                    (k - 4, self.fetch(1)?)
                } else {
                    ((op >> 3) & 3, self.reg(i.reg, size, rex))
                };
                let bits = 8 * u64::from(size);
                // Con índice en registro, el operando en memoria es una cadena de bits.
                if i.memory && op != 0xBA {
                    let words = (sext(index, size) as i64) >> bits.trailing_zeros();
                    i.ea = i.ea.wrapping_add((words as u64).wrapping_mul(u64::from(size)));
                }
                index &= bits - 1;
                let v = self.rm_read(i, size)?;
                let bit = 1u64 << index;
                let new = match kind {
                    1 => v | bit,
                    2 => v & !bit,
                    3 => v ^ bit,
                    _ => v,
                };
                if kind != 0 {
                    self.rm_write(i, size, new)?;
                }
                self.set_flags(CF, u64::from(v & bit != 0));
            }
            0xA4 | 0xA5 | 0xAC | 0xAD => {
                self.modrm(i)?;
                let count = if op & 1 == 0 { self.fetch(1)? } else { self.regs[RCX] & 0xFF };
                let (a, b) = (self.rm_read(i, size)?, self.reg(i.reg, size, rex));
                let flags = self.rflags;
                let v = self.double_shift(op < 0xA8, a, b, count, size);
                if let Err(fault) = self.rm_write(i, size, v) {
                    self.rflags = flags;
                    return Err(fault);
                }
            }
            0xAE => {
                self.modrm(i)?;
                let k = i.reg & 7;
                if i.memory {
                    match k {
                        0 | 1 => {
                            // FXSAVE / FXRSTOR: palabra de control, MXCSR y registros XMM.
                            let a = self.address(i);
                            if k == 0 {
                                self.fpu_save(a)?;
                                self.store(a + 24, 4, u64::from(self.mxcsr))?;
                                self.store(a + 28, 4, 0xFFFF)?;
                                for n in 0..16 {
                                    let v = self.xmm[n];
                                    self.store(a + 160 + 16 * n as u64, 8, v as u64)?;
                                    self.store(a + 168 + 16 * n as u64, 8, (v >> 64) as u64)?;
                                }
                            } else {
                                self.fpu_restore(a)?;
                                self.mxcsr = self.load(a + 24, 4)? as u32;
                                for n in 0..16 {
                                    let low = self.load(a + 160 + 16 * n as u64, 8)?;
                                    let high = self.load(a + 168 + 16 * n as u64, 8)?;
                                    self.xmm[n] = u128::from(low) | (u128::from(high) << 64);
                                }
                            }
                        }
                        2 => self.mxcsr = self.rm_read(i, 4)? as u32,
                        3 => self.rm_write(i, 4, u64::from(self.mxcsr))?,
                        _ => {}
                    }
                } else if i.rep == 0xF3 {
                    // RD/WRFSBASE y GSBASE.
                    match k {
                        0 => self.set_reg(i.rm, size, rex, self.fs_base),
                        1 => self.set_reg(i.rm, size, rex, self.gs_base),
                        2 => self.fs_base = self.reg(i.rm, size, rex),
                        _ => self.gs_base = self.reg(i.rm, size, rex),
                    }
                }
            }
            0xAF => {
                self.modrm(i)?;
                let (a, b) = (self.reg(i.reg, size, rex), self.rm_read(i, size)?);
                let (low, _) = self.multiply(true, a, b, size);
                self.set_reg(i.reg, size, rex, low);
            }
            0xB0 | 0xB1 => {
                let size = if op == 0xB0 { 1 } else { size };
                self.modrm(i)?;
                let (old, new) = (self.rm_read(i, size)?, self.reg(i.reg, size, rex));
                let acc = self.reg(0, size, rex);
                if acc == old {
                    self.rm_write(i, size, new)?;
                } else {
                    // El destino se reescribe aunque no coincida (y puede fallar).
                    self.rm_write(i, size, old)?;
                    self.set_reg(0, size, rex, old);
                }
                self.sub(acc, old, 0, size);
            }
            0xB6 | 0xB7 | 0xBE | 0xBF => {
                let from = if op & 1 == 0 { 1 } else { 2 };
                self.modrm(i)?;
                let mut v = self.rm_read(i, from)?;
                if op >= 0xBE {
                    v = sext(v, from);
                }
                self.set_reg(i.reg, size, rex, v);
            }
            0xB8 if i.rep == 0xF3 => {
                self.modrm(i)?;
                let v = u64::from(self.rm_read(i, size)?.count_ones());
                self.set_flags(CF | OF | AF | ZF | SF | PF, if v == 0 { ZF } else { 0 });
                self.set_reg(i.reg, size, rex, v);
            }
            0xBC | 0xBD => {
                self.modrm(i)?;
                let v = self.rm_read(i, size)?;
                self.set_flags(ZF, if v == 0 { ZF } else { 0 });
                if v != 0 {
                    let n = if op == 0xBC { v.trailing_zeros() } else { 63 - v.leading_zeros() };
                    self.set_reg(i.reg, size, rex, u64::from(n));
                }
            }
            0xC0 | 0xC1 => {
                let size = if op == 0xC0 { 1 } else { size };
                self.modrm(i)?;
                let (a, b) = (self.rm_read(i, size)?, self.reg(i.reg, size, rex));
                let flags = self.rflags;
                let sum = self.add(a, b, 0, size);
                if i.memory {
                    if let Err(fault) = self.rm_write(i, size, sum) {
                        self.rflags = flags;
                        return Err(fault);
                    }
                    self.set_reg(i.reg, size, rex, a);
                } else {
                    self.set_reg(i.reg, size, rex, a);
                    self.set_reg(i.rm, size, rex, sum);
                }
            }
            0xC3 => {
                self.modrm(i)?;
                let v = self.reg(i.reg, size, rex);
                self.rm_write(i, size, v)?;
            }
            0xC7 => {
                self.modrm(i)?;
                if i.reg & 7 != 1 || !i.memory {
                    return Err(Fault::ud());
                }
                // CMPXCHG8B / CMPXCHG16B.
                let half = if rex & 8 != 0 { 8 } else { 4 };
                let a = self.address(i);
                let high_at = a.wrapping_add(u64::from(half));
                let (low, high) = (self.load(a, half)?, self.load(high_at, half)?);
                if low == self.regs[RAX] & mask(half) && high == self.regs[RDX] & mask(half) {
                    self.store(a, half, self.regs[RBX])?;
                    self.store(high_at, half, self.regs[RCX])?;
                    self.rflags |= ZF;
                } else {
                    self.set_reg(0, half, rex, low);
                    self.set_reg(2, half, rex, high);
                    self.rflags &= !ZF;
                }
            }
            0xC8..=0xCF => {
                let r = (op & 7) | ((rex & 1) << 3);
                let v = self.reg(r, size, rex);
                let v = if size == 8 { v.swap_bytes() } else { u64::from((v as u32).swap_bytes()) };
                self.set_reg(r, size, rex, v);
            }
            _ if self.sse(i, op)? => {}
            _ => {
                return Ok(Some(LongExit::Error(format!(
                    "instrucción no implementada: 0F {op:02X} (prefijos 66={} rep={:02X})",
                    i.op66, i.rep
                ))))
            }
        }
        Ok(None)
    }

    fn system_group(&mut self, i: &mut Insn) -> Exec<Option<LongExit>> {
        let start = self.rip;
        let byte = self.fetch8()?;
        // Las formas con ModRM de registro son instrucciones propias.
        if byte >= 0xC0 {
            match byte {
                0xC1 | 0xC8 | 0xC9 => {} // VMCALL, MONITOR, MWAIT
                0xCA | 0xCB => {
                    self.privileged()?;
                    self.set_flags(AC, if byte == 0xCB { AC } else { 0 });
                }
                0xD0 => {
                    // XGETBV
                    self.regs[RAX] = 3;
                    self.regs[RDX] = 0;
                }
                0xF8 => {
                    self.privileged()?;
                    std::mem::swap(&mut self.gs_base, &mut self.kernel_gs_base);
                }
                0xF9 => {
                    let t = self.tsc();
                    self.regs[RAX] = t & 0xFFFF_FFFF;
                    self.regs[RDX] = t >> 32;
                    self.regs[RCX] = 0;
                }
                0xE0..=0xE7 => {
                    let r = (byte & 7) | ((i.rex & 1) << 3);
                    self.set_reg(r, i.size(), i.rex, self.cr0 & 0xFFFF);
                }
                _ => return Err(Fault::ud()),
            }
            return Ok(None);
        }
        self.rip = start;
        self.modrm(i)?;
        let a = self.address(i);
        match i.reg & 7 {
            k @ (0 | 1) => {
                let table = if k == 0 { self.gdtr } else { self.idtr };
                self.store(a, 2, u64::from(table.limit))?;
                self.store(a + 2, 8, table.base)?;
            }
            k @ (2 | 3) => {
                self.privileged()?;
                let table = Table { limit: self.load(a, 2)? as u16, base: self.load(a + 2, 8)? };
                if k == 2 {
                    self.gdtr = table;
                } else {
                    self.idtr = table;
                }
            }
            4 => self.store(a, 2, self.cr0 & 0xFFFF)?,
            7 => {
                self.privileged()?;
                self.invalidate(a);
            }
            _ => return Err(Fault::ud()),
        }
        Ok(None)
    }
}
