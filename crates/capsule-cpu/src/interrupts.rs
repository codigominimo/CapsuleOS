//! Entrega de interrupciones y excepciones.

use crate::{SimpleVcpu, FLAG_IF};
use capsule_core::types::GuestAddress;
use capsule_memory::MemoryBus;

impl SimpleVcpu {
    pub fn raise_software_interrupt(
        &mut self,
        vector: u8,
        mem: &mut dyn MemoryBus,
    ) -> Result<(), String> {
        self.deliver_interrupt(vector, mem, true)
    }

    pub fn deliver_external_interrupt(
        &mut self,
        vector: u8,
        mem: &mut dyn MemoryBus,
    ) -> Result<bool, String> {
        if !self.regs.interrupts_enabled {
            return Ok(false);
        }
        self.deliver_interrupt(vector, mem, false)?;
        Ok(true)
    }

    fn deliver_interrupt(
        &mut self,
        vector: u8,
        mem: &mut dyn MemoryBus,
        _software: bool,
    ) -> Result<(), String> {
        self.deliver_exception(vector, None, mem)
    }

    pub fn deliver_exception(
        &mut self,
        vector: u8,
        error_code: Option<u32>,
        mem: &mut dyn MemoryBus,
    ) -> Result<(), String> {
        let base = self.regs.idtr.base;
        let limit = self.regs.idtr.limit as u64;
        let off = (vector as u64) * 16;
        if base == 0 || off + 16 > limit.saturating_add(1) {
            return Err(format!(
                "IDT not configured for vector 0x{vector:02X} err={error_code:?}"
            ));
        }
        let entry_addr = GuestAddress::new(base + off);
        let mut entry = [0u8; 16];
        mem.read_bytes(entry_addr, &mut entry)
            .map_err(|e| e.to_string())?;
        let off_lo = u16::from_le_bytes([entry[0], entry[1]]) as u64;
        let selector = u16::from_le_bytes([entry[2], entry[3]]) as u64;
        let _ist = entry[4] & 0x7;
        let attr = entry[5];
        let present = (attr & 0x80) != 0;
        let gate_type = attr & 0x0F;
        let dpl = (attr >> 5) & 0x3;
        let _ = (gate_type, dpl); // minimal: no full privilege/gate checks yet
        let off_mid = u16::from_le_bytes([entry[6], entry[7]]) as u64;
        let off_hi = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as u64;
        let handler = off_lo | (off_mid << 16) | (off_hi << 32);
        if !present || handler == 0 {
            return Err(format!("IDT entry not present for vector 0x{vector:02X}"));
        }
        let rflags = self.regs.rflags;
        self.push_u64(mem, rflags)?;
        self.push_u64(mem, selector)?;
        self.push_u64(mem, self.regs.rip)?;
        if let Some(err) = error_code {
            self.push_u64(mem, err as u64)?;
        }
        self.regs.interrupts_enabled = false;
        self.regs.rflags &= !FLAG_IF;
        self.regs.rip = handler;
        Ok(())
    }
}
