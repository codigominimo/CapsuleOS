//! Opcodes de dos bytes (prefijo 0x0F).

use crate::modrm::OperandLocation;
use crate::*;
use capsule_memory::MemoryBus;

impl SimpleVcpu {
    pub(crate) fn step_0f(
        &mut self,
        op2: u8,
        rex: &RexPrefix,
        is_64bit: bool,
        operand_size_16: bool,
        real_mode: bool,
        addr_size_16: bool,
        mem: &mut dyn MemoryBus,
    ) -> Result<Option<CpuExitReason>, String> {
        match op2 {
            // LIDT / SIDT (0F 01 /2 /3) - minimal support
            0x01 => {
                let modrm_byte = self.fetch_u8(mem)?;
                let modrm = ModRm::parse(modrm_byte, rex);
                let seg_base = self.seg_override_base.unwrap_or(if real_mode {
                    (self.regs.ds as u64) << 4
                } else {
                    0
                });
                let rm_loc = OperandLocation::resolve_rm_with_seg(
                    &modrm,
                    rex,
                    &mut self.regs,
                    mem,
                    real_mode || addr_size_16,
                    seg_base,
                )?;
                match modrm.reg & 0x07 {
                    2 => {
                        // LGDT
                        let addr = match rm_loc {
                            OperandLocation::Memory(a) => a,
                            _ => return Err("LGDT requires memory operand".into()),
                        };
                        let mut buf = [0u8; 10];
                        mem.read_bytes(addr, &mut buf).map_err(|e| e.to_string())?;
                        self.regs.gdtr.limit = u16::from_le_bytes([buf[0], buf[1]]);
                        self.regs.gdtr.base = u64::from_le_bytes([
                            buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
                        ]);
                        Ok(None)
                    }
                    3 => {
                        // LIDT
                        let addr = match rm_loc {
                            OperandLocation::Memory(a) => a,
                            _ => return Err("LIDT requires memory operand".into()),
                        };
                        let mut buf = [0u8; 10];
                        mem.read_bytes(addr, &mut buf).map_err(|e| e.to_string())?;
                        self.regs.idtr.limit = u16::from_le_bytes([buf[0], buf[1]]);
                        self.regs.idtr.base = u64::from_le_bytes([
                            buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
                        ]);
                        Ok(None)
                    }
                    0 => {
                        // SGDT
                        if let OperandLocation::Memory(a) = rm_loc {
                            let mut buf = [0u8; 10];
                            buf[0..2].copy_from_slice(&self.regs.gdtr.limit.to_le_bytes());
                            buf[2..10].copy_from_slice(&self.regs.gdtr.base.to_le_bytes());
                            mem.write_bytes(a, &buf).map_err(|e| e.to_string())?;
                        }
                        Ok(None)
                    }
                    1 => {
                        // SIDT
                        if let OperandLocation::Memory(a) = rm_loc {
                            let mut buf = [0u8; 10];
                            buf[0..2].copy_from_slice(&self.regs.idtr.limit.to_le_bytes());
                            buf[2..10].copy_from_slice(&self.regs.idtr.base.to_le_bytes());
                            mem.write_bytes(a, &buf).map_err(|e| e.to_string())?;
                        }
                        Ok(None)
                    }
                    _ => Ok(None), // other 0F 01 subops ignored
                }
            }
            // MOV r32/64, CRn (0F 20) / MOV CRn, r32/64 (0F 22) - minimal
            0x20 | 0x22 => {
                let modrm_byte = self.fetch_u8(mem)?;
                let modrm = ModRm::parse(modrm_byte, rex);
                let cr = modrm.reg & 0x07;
                let rm = modrm.rm | if rex.b { 8 } else { 0 };
                if op2 == 0x20 {
                    let val = match cr {
                        0 => self.regs.cr0,
                        2 => self.regs.cr2,
                        3 => self.regs.cr3,
                        4 => self.regs.cr4,
                        _ => 0,
                    };
                    self.regs.set_reg64(rm, val);
                } else {
                    let val = self.regs.get_reg64(rm);
                    match cr {
                        0 => {
                            self.regs.cr0 = val;
                            self.regs.real_mode = (self.regs.cr0 & 1) == 0;
                        }
                        2 => self.regs.cr2 = val,
                        3 => self.regs.cr3 = val,
                        4 => self.regs.cr4 = val,
                        _ => {}
                    }
                }
                Ok(None)
            }
            // WRMSR/RDMSR minimal stubs
            0x30 => {
                // WRMSR
                let ecx = self.regs.ecx();
                let val = ((self.regs.edx() as u64) << 32) | (self.regs.eax() as u64);
                match ecx {
                    0x0000_001B => { /* IA32_APIC_BASE: store conceptually; device model not fully wired */
                    }
                    0x0000_0174..=0x0000_0176 => { /* SYSENTER */ }
                    0xC000_0080 => {
                        // EFER
                        self.regs.efer = val;
                        if self.regs.cr0_pg() && self.regs.efer_lme() {
                            self.regs.efer |= 1 << 10;
                        } else {
                            self.regs.efer &= !(1 << 10);
                        }
                    }
                    0xC000_0081..=0xC000_0084 => { /* STAR/LSTAR/CSTAR/SFMASK */ }
                    0xC000_0100..=0xC000_0102 => { /* FS/GS/KERNEL_GS base */ }
                    _ => {}
                }
                Ok(None)
            }
            0x32 => {
                // RDMSR
                let ecx = self.regs.ecx();
                let val = match ecx {
                    0x0000_001B => 0xFEE0_0900u64, // IA32_APIC_BASE stub
                    0xC000_0080 => self.regs.efer,
                    _ => 0,
                };
                self.regs.set_eax(val as u32);
                self.regs.set_edx((val >> 32) as u32);
                Ok(None)
            }
            // CPUID (0F A2) - minimal deterministic stub
            0xA2 => {
                let leaf = self.regs.eax();
                let sub = self.regs.ecx();
                let (a, b, c, d) = match leaf {
                    0x0 => (
                        0x1,
                        u32::from_le_bytes(*b"Caps"),
                        u32::from_le_bytes(*b"uleO"),
                        u32::from_le_bytes(*b"SVM "),
                    ),
                    0x1 => {
                        let mut d = 0u32;
                        d |= 1 << 0;
                        d |= 1 << 4;
                        d |= 1 << 8;
                        d |= 1 << 15;
                        d |= 1 << 23;
                        (0x0000_0600, 0, 0, d)
                    }
                    0x8000_0000 => (0x8000_0001u32, 0, 0, 0),
                    0x8000_0001 => {
                        let mut d = 0u32;
                        d |= 1 << 29;
                        d |= 1 << 20;
                        let mut c = 0u32;
                        c |= 1 << 0;
                        (0, 0, c, d)
                    }
                    _ => {
                        let _ = sub;
                        (0, 0, 0, 0)
                    }
                };
                self.regs.set_eax(a);
                self.regs.set_ebx(b);
                self.regs.set_ecx(c);
                self.regs.set_edx(d);
                Ok(None)
            }
            // RDTSC (0F 31)
            0x31 => {
                let tsc = 0u64; // deterministic stub; real TSC/timers pending
                self.regs.set_eax(tsc as u32);
                self.regs.set_edx((tsc >> 32) as u32);
                Ok(None)
            }
            // SHRD/SHLD imm8 (0F AC/AD)
            0xAC | 0xAD => {
                let modrm_byte = self.fetch_u8(mem)?;
                let modrm = ModRm::parse(modrm_byte, rex);
                let seg = self.seg_override_base.unwrap_or(if real_mode {
                    (self.regs.ds as u64) << 4
                } else {
                    0
                });
                let rm_loc = OperandLocation::resolve_rm_with_seg(
                    &modrm,
                    rex,
                    &mut self.regs,
                    mem,
                    real_mode || addr_size_16,
                    seg,
                )?;
                let count = (self.fetch_u8(mem)? & 0x3F) as u32;
                let reg_src = if is_64bit {
                    self.regs.get_reg64(modrm.reg)
                } else if operand_size_16 {
                    self.regs.get_reg16(modrm.reg) as u64
                } else {
                    self.regs.get_reg32(modrm.reg) as u64
                };
                let dst = if operand_size_16 {
                    rm_loc.read_u16(&self.regs, mem)? as u64
                } else {
                    rm_loc.read_val(is_64bit, &self.regs, mem)?
                };
                let bits = if is_64bit {
                    64u32
                } else if operand_size_16 {
                    16u32
                } else {
                    32u32
                };
                let mask = if bits == 64 {
                    !0u64
                } else {
                    (1u64 << bits) - 1
                };
                let res = if count == 0 || count >= bits {
                    dst
                } else if op2 == 0xAC {
                    (dst >> count) | ((reg_src << (bits - count)) & mask)
                } else {
                    ((dst << count) | (reg_src >> (bits - count))) & mask
                };
                let res = res & mask;
                if operand_size_16 {
                    rm_loc.write_u16(res as u16, &mut self.regs, mem)?;
                } else {
                    rm_loc.write_val(res, is_64bit, &mut self.regs, mem)?;
                }
                Ok(None)
            }
            // Jcc rel32 (0F 80..8F)
            0x80..=0x8F => {
                let size16 = !is_64bit && operand_size_16;
                let rel = if size16 {
                    self.fetch_u16(mem)? as i16 as i64
                } else {
                    self.fetch_u32(mem)? as i32 as i64
                };
                let cond = match op2 {
                    0x80 => self.regs.of(),
                    0x81 => !self.regs.of(),
                    0x82 => self.regs.cf(),
                    0x83 => !self.regs.cf(),
                    0x84 => self.regs.zf(),
                    0x85 => !self.regs.zf(),
                    0x86 => self.regs.cf() || self.regs.zf(),
                    0x87 => !self.regs.cf() && !self.regs.zf(),
                    0x88 => self.regs.sf(),
                    0x89 => !self.regs.sf(),
                    0x8A => self.regs.pf(),
                    0x8B => !self.regs.pf(),
                    0x8C => self.regs.sf() != self.regs.of(),
                    0x8D => self.regs.sf() == self.regs.of(),
                    0x8E => self.regs.zf() || (self.regs.sf() != self.regs.of()),
                    0x8F => !self.regs.zf() && (self.regs.sf() == self.regs.of()),
                    _ => false,
                };
                if cond {
                    self.regs.rip = (self.regs.rip as i64).wrapping_add(rel) as u64;
                    if size16 {
                        self.regs.rip &= 0xFFFF;
                    }
                }
                Ok(None)
            }
            // MOVZX r, r/m8 (0F B6) / r, r/m16 (0F B7)
            0xB6 | 0xB7 => {
                let modrm_byte = self.fetch_u8(mem)?;
                let modrm = ModRm::parse(modrm_byte, rex);
                let seg = self.seg_override_base.unwrap_or(if real_mode {
                    (self.regs.ds as u64) << 4
                } else {
                    0
                });
                let rm_loc = OperandLocation::resolve_rm_with_seg(
                    &modrm,
                    rex,
                    &mut self.regs,
                    mem,
                    real_mode || addr_size_16,
                    seg,
                )?;
                let val = if op2 == 0xB6 {
                    rm_loc.read_u8(rex, &self.regs, mem)? as u64
                } else {
                    rm_loc.read_u16(&self.regs, mem)? as u64
                };
                if is_64bit {
                    self.regs.set_reg64(modrm.reg, val);
                } else if operand_size_16 {
                    self.regs.set_reg16(modrm.reg, val as u16);
                } else {
                    self.regs.set_reg32(modrm.reg, val as u32);
                }
                Ok(None)
            }
            // MOVSX r, r/m8 (0F BE) / r, r/m16 (0F BF)
            0xBE | 0xBF => {
                let modrm_byte = self.fetch_u8(mem)?;
                let modrm = ModRm::parse(modrm_byte, rex);
                let seg = self.seg_override_base.unwrap_or(if real_mode {
                    (self.regs.ds as u64) << 4
                } else {
                    0
                });
                let rm_loc = OperandLocation::resolve_rm_with_seg(
                    &modrm,
                    rex,
                    &mut self.regs,
                    mem,
                    real_mode || addr_size_16,
                    seg,
                )?;
                let val = if op2 == 0xBE {
                    (rm_loc.read_u8(rex, &self.regs, mem)? as i8 as i64) as u64
                } else {
                    (rm_loc.read_u16(&self.regs, mem)? as i16 as i64) as u64
                };
                if is_64bit {
                    self.regs.set_reg64(modrm.reg, val);
                } else if operand_size_16 {
                    self.regs.set_reg16(modrm.reg, val as u16);
                } else {
                    self.regs.set_reg32(modrm.reg, val as u32);
                }
                Ok(None)
            }
            _ => Ok(Some(CpuExitReason::InvalidOpcode(0x0F))),
        }
    }
}
