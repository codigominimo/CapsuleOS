//! Archivo de registros de la arquitectura x86-64 y manipulación de RFLAGS.

use crate::flags::*;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Idtr {
    pub base: u64,
    pub limit: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Registers {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub rsp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub rflags: u64,
    pub cs: u16,
    pub ds: u16,
    pub es: u16,
    pub ss: u16,
    pub fs: u16,
    pub gs: u16,
    pub cs_base: u64,
    pub idtr: Idtr,
    pub gdtr: Idtr,
    pub ldtr: u16,
    pub tr: u16,
    pub cr0: u64,
    pub cr2: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub efer: u64,
    pub interrupts_enabled: bool, // IF logical model for software backend
    pub real_mode: bool,
}

impl Registers {
    pub fn new() -> Self {
        Self {
            rflags: FLAG_RESERVED,
            cs: 0,
            ds: 0,
            es: 0,
            ss: 0,
            fs: 0,
            gs: 0,
            cs_base: 0,
            idtr: Idtr::default(),
            gdtr: Idtr::default(),
            ldtr: 0,
            tr: 0,
            cr0: 0,
            cr2: 0,
            cr3: 0,
            cr4: 0,
            efer: 0,
            interrupts_enabled: false,
            real_mode: false,
            ..Default::default()
        }
    }

    /// Retorna el valor de un registro de 64 bits por su índice x86-64 (0 a 15).
    pub fn get_reg64(&self, idx: u8) -> u64 {
        match idx & 0x0F {
            0 => self.rax,
            1 => self.rcx,
            2 => self.rdx,
            3 => self.rbx,
            4 => self.rsp,
            5 => self.rbp,
            6 => self.rsi,
            7 => self.rdi,
            8 => self.r8,
            9 => self.r9,
            10 => self.r10,
            11 => self.r11,
            12 => self.r12,
            13 => self.r13,
            14 => self.r14,
            15 => self.r15,
            _ => unreachable!(),
        }
    }

    /// Establece el valor de un registro de 64 bits por su índice (0 a 15).
    pub fn set_reg64(&mut self, idx: u8, val: u64) {
        match idx & 0x0F {
            0 => self.rax = val,
            1 => self.rcx = val,
            2 => self.rdx = val,
            3 => self.rbx = val,
            4 => self.rsp = val,
            5 => self.rbp = val,
            6 => self.rsi = val,
            7 => self.rdi = val,
            8 => self.r8 = val,
            9 => self.r9 = val,
            10 => self.r10 = val,
            11 => self.r11 = val,
            12 => self.r12 = val,
            13 => self.r13 = val,
            14 => self.r14 = val,
            15 => self.r15 = val,
            _ => unreachable!(),
        }
    }

    /// Retorna el valor de 32 bits de un registro.
    pub fn get_reg32(&self, idx: u8) -> u32 {
        self.get_reg64(idx) as u32
    }

    /// Establece el valor de 32 bits (con extensión a cero en los 32 bits superiores como dicta x86-64).
    pub fn set_reg32(&mut self, idx: u8, val: u32) {
        self.set_reg64(idx, val as u64);
    }

    pub fn get_reg16(&self, idx: u8) -> u16 {
        (self.get_reg64(idx) & 0xFFFF) as u16
    }
    pub fn set_reg16(&mut self, idx: u8, val: u16) {
        let cur = self.get_reg64(idx);
        self.set_reg64(idx, (cur & !0xFFFF) | (val as u64));
    }

    pub fn cr0_pg(&self) -> bool {
        (self.cr0 & (1 << 31)) != 0
    }
    pub fn cr0_pe(&self) -> bool {
        (self.cr0 & 1) != 0
    }
    pub fn efer_lme(&self) -> bool {
        (self.efer & (1 << 8)) != 0
    }
    pub fn efer_lma(&self) -> bool {
        (self.efer & (1 << 10)) != 0
    }
    pub fn long_mode_active(&self) -> bool {
        self.cr0_pg() && self.efer_lme()
    }
    pub fn ss_base(&self) -> u64 {
        if self.real_mode {
            (self.ss as u64) << 4
        } else {
            0
        }
    }
    /// Retorna el valor de 8 bits de un registro.
    pub fn get_reg8(&self, idx: u8, has_rex: bool) -> u8 {
        if !has_rex && (4..=7).contains(&idx) {
            // AH, CH, DH, BH
            match idx {
                4 => ((self.rax >> 8) & 0xFF) as u8,
                5 => ((self.rcx >> 8) & 0xFF) as u8,
                6 => ((self.rdx >> 8) & 0xFF) as u8,
                7 => ((self.rbx >> 8) & 0xFF) as u8,
                _ => unreachable!(),
            }
        } else {
            (self.get_reg64(idx) & 0xFF) as u8
        }
    }

    /// Establece el valor de 8 bits preservando los 56 bits superiores del registro de 64 bits.
    pub fn set_reg8(&mut self, idx: u8, val: u8, has_rex: bool) {
        if !has_rex && (4..=7).contains(&idx) {
            let mask = !(0xFF00u64);
            let shifted = (val as u64) << 8;
            match idx {
                4 => self.rax = (self.rax & mask) | shifted,
                5 => self.rcx = (self.rcx & mask) | shifted,
                6 => self.rdx = (self.rdx & mask) | shifted,
                7 => self.rbx = (self.rbx & mask) | shifted,
                _ => unreachable!(),
            }
        } else {
            let cur = self.get_reg64(idx);
            let new_val = (cur & !0xFF) | (val as u64);
            self.set_reg64(idx, new_val);
        }
    }

    #[inline]
    pub fn eax(&self) -> u32 {
        self.rax as u32
    }

    #[inline]
    pub fn set_eax(&mut self, val: u32) {
        self.rax = val as u64;
    }

    #[inline]
    pub fn ebx(&self) -> u32 {
        self.rbx as u32
    }

    #[inline]
    pub fn set_ebx(&mut self, val: u32) {
        self.rbx = val as u64;
    }

    #[inline]
    pub fn ecx(&self) -> u32 {
        self.rcx as u32
    }

    #[inline]
    pub fn set_ecx(&mut self, val: u32) {
        self.rcx = val as u64;
    }

    #[inline]
    pub fn edx(&self) -> u32 {
        self.rdx as u32
    }

    #[inline]
    pub fn set_edx(&mut self, val: u32) {
        self.rdx = val as u64;
    }

    #[inline]
    pub fn zf(&self) -> bool {
        (self.rflags & FLAG_ZF) != 0
    }

    #[inline]
    pub fn cf(&self) -> bool {
        (self.rflags & FLAG_CF) != 0
    }

    #[inline]
    pub fn sf(&self) -> bool {
        (self.rflags & FLAG_SF) != 0
    }

    #[inline]
    pub fn of(&self) -> bool {
        (self.rflags & FLAG_OF) != 0
    }

    #[inline]
    pub fn pf(&self) -> bool {
        (self.rflags & FLAG_PF) != 0
    }
}

impl fmt::Display for Registers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "RAX: 0x{:016X}  RBX: 0x{:016X}", self.rax, self.rbx)?;
        writeln!(f, "RCX: 0x{:016X}  RDX: 0x{:016X}", self.rcx, self.rdx)?;
        writeln!(f, "RSI: 0x{:016X}  RDI: 0x{:016X}", self.rsi, self.rdi)?;
        writeln!(f, "RBP: 0x{:016X}  RSP: 0x{:016X}", self.rbp, self.rsp)?;
        writeln!(f, "R8 : 0x{:016X}  R9 : 0x{:016X}", self.r8, self.r9)?;
        writeln!(f, "R10: 0x{:016X}  R11: 0x{:016X}", self.r10, self.r11)?;
        writeln!(f, "R12: 0x{:016X}  R13: 0x{:016X}", self.r12, self.r13)?;
        writeln!(f, "R14: 0x{:016X}  R15: 0x{:016X}", self.r14, self.r15)?;
        writeln!(
            f,
            "RIP: 0x{:016X}  RFLAGS: 0x{:016X} [CF:{} ZF:{} SF:{} OF:{}]",
            self.rip,
            self.rflags,
            self.cf() as u8,
            self.zf() as u8,
            self.sf() as u8,
            self.of() as u8
        )
    }
}
