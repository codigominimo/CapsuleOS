//! Disco virtio-blk (transporte PCI "legacy", BAR0 de E/S) y puente PCI principal.

use crate::pci::PciDevice;
use capsule_core::types::GuestAddress;
use capsule_memory::GuestMemory;
use capsule_storage::BlockDevice;
use std::any::Any;

const SECTOR: u64 = 512;
const QUEUE_SIZE: u16 = 128;
const BAR_SIZE: u16 = 0x40;
const F_RO: u32 = 1 << 5;
const F_FLUSH: u32 = 1 << 9;
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;

const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const T_GET_ID: u32 = 8;
const S_OK: u8 = 0;
const S_IOERR: u8 = 1;
const S_UNSUPPORTED: u8 = 2;

/// Puente host en 00:00.0. Sin él, Linux considera que no hay bus PCI.
pub struct PciHostBridge;

impl PciDevice for PciHostBridge {
    fn bdf(&self) -> (u8, u8, u8) {
        (0, 0, 0)
    }
    fn config_read(&mut self, offset: u8, size: u8) -> u32 {
        // Vendor 8086, dispositivo 1237 (440FX), clase 0600 (puente host).
        let dword: u32 = match offset & !3 {
            0x00 => 0x1237_8086,
            0x08 => 0x0600_0000,
            _ => 0,
        };
        lane(dword, offset, size)
    }
    fn config_write(&mut self, _offset: u8, _value: u32, _size: u8) {}
    fn handles_io_port(&self, _port: u16) -> bool {
        false
    }
    fn io_read(&mut self, _port: u16, _size: u8) -> u32 {
        u32::MAX
    }
    fn io_write(&mut self, _port: u16, _data: u32, _size: u8) {}
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn lane(dword: u32, offset: u8, size: u8) -> u32 {
    let value = dword >> (u32::from(offset & 3) * 8);
    match size {
        1 => value & 0xFF,
        2 => value & 0xFFFF,
        _ => value,
    }
}

pub struct VirtioBlkPci {
    disk: Box<dyn BlockDevice>,
    command: u16,
    bar0: u16,
    irq_line: u8,
    guest_features: u32,
    queue_select: u16,
    queue_pfn: u32,
    last_avail: u16,
    status: u8,
    isr: u8,
    notified: bool,
    slot: u8,
}

struct Descriptor {
    addr: u64,
    len: u32,
    flags: u16,
}

impl VirtioBlkPci {
    pub fn new(disk: Box<dyn BlockDevice>) -> Self {
        Self::at_slot(disk, 0)
    }

    /// Disco numero `slot` (desde 0): ocupa 00:04+slot con su propio BAR0.
    pub fn at_slot(disk: Box<dyn BlockDevice>, slot: u8) -> Self {
        Self {
            disk,
            command: 0,
            bar0: 0xC080 + u16::from(slot) * BAR_SIZE,
            slot,
            irq_line: 11,
            guest_features: 0,
            queue_select: 0,
            queue_pfn: 0,
            last_avail: 0,
            status: 0,
            isr: 0,
            notified: false,
        }
    }

    fn capacity_sectors(&self) -> u64 {
        self.disk.capacity_bytes() / SECTOR
    }

    fn features(&self) -> u32 {
        F_FLUSH | if self.disk.is_read_only() { F_RO } else { 0 }
    }

    fn offset(&self, port: u16) -> Option<u16> {
        (self.command & 1 != 0)
            .then(|| port.checked_sub(self.bar0))
            .flatten()
            .filter(|o| *o < BAR_SIZE)
    }

    /// Bytes de los registros comunes seguidos de la configuración (capacidad).
    fn register_byte(&mut self, offset: u16) -> u8 {
        let le = |v: u64, i: u16| (v >> (8 * u32::from(i))) as u8;
        let selected = self.queue_select == 0;
        match offset {
            0x00..=0x03 => le(u64::from(self.features()), offset),
            0x04..=0x07 => le(u64::from(self.guest_features), offset - 0x04),
            0x08..=0x0B if selected => le(u64::from(self.queue_pfn), offset - 0x08),
            0x0C..=0x0D if selected => le(u64::from(QUEUE_SIZE), offset - 0x0C),
            0x0E..=0x0F => le(u64::from(self.queue_select), offset - 0x0E),
            0x12 => self.status,
            // La lectura del ISR lo limpia y baja la interrupción.
            0x13 => std::mem::take(&mut self.isr),
            0x14..=0x1B => le(self.capacity_sectors(), offset - 0x14),
            _ => 0,
        }
    }

    fn write_register(&mut self, offset: u16, value: u32) {
        match offset {
            0x04 => self.guest_features = value,
            0x08 if self.queue_select == 0 => {
                self.queue_pfn = value;
                self.last_avail = 0;
            }
            0x0E => self.queue_select = value as u16,
            0x10 => self.notified = true,
            0x12 => {
                self.status = value as u8;
                if self.status == 0 {
                    self.guest_features = 0;
                    self.queue_select = 0;
                    self.queue_pfn = 0;
                    self.last_avail = 0;
                    self.isr = 0;
                }
            }
            _ => {}
        }
    }

    fn process_queue(&mut self, mem: &mut GuestMemory) -> Option<()> {
        if self.queue_pfn == 0 {
            return None;
        }
        let size = u64::from(QUEUE_SIZE);
        let desc = u64::from(self.queue_pfn) << 12;
        let avail = desc + size * 16;
        let used = (avail + 4 + size * 2 + 4095) & !4095;
        let avail_idx = u16::from_le_bytes(read(mem, avail + 2)?);

        while self.last_avail != avail_idx {
            let slot = u64::from(self.last_avail % QUEUE_SIZE);
            let head = u16::from_le_bytes(read(mem, avail + 4 + slot * 2)?);

            // La cadena está limitada al tamaño de la cola para no ciclar.
            let mut chain = Vec::new();
            let mut index = head;
            for _ in 0..QUEUE_SIZE {
                let d: [u8; 16] = read(mem, desc + u64::from(index % QUEUE_SIZE) * 16)?;
                let flags = u16::from_le_bytes([d[12], d[13]]);
                chain.push(Descriptor {
                    addr: u64::from_le_bytes(d[0..8].try_into().ok()?),
                    len: u32::from_le_bytes(d[8..12].try_into().ok()?),
                    flags,
                });
                if flags & DESC_NEXT == 0 {
                    break;
                }
                index = u16::from_le_bytes([d[14], d[15]]);
            }
            let written = self.execute(mem, &chain).unwrap_or(0);

            let used_idx = u16::from_le_bytes(read(mem, used + 2)?);
            let entry = used + 4 + u64::from(used_idx % QUEUE_SIZE) * 8;
            write(mem, entry, &u32::from(head).to_le_bytes())?;
            write(mem, entry + 4, &written.to_le_bytes())?;
            write(mem, used + 2, &used_idx.wrapping_add(1).to_le_bytes())?;
            self.last_avail = self.last_avail.wrapping_add(1);
            self.isr |= 1;
        }
        Some(())
    }

    /// Ejecuta una petición: cabecera, datos y byte de estado. Devuelve los bytes escritos.
    fn execute(&mut self, mem: &mut GuestMemory, chain: &[Descriptor]) -> Option<u32> {
        let (header, rest) = chain.split_first()?;
        let (status, data) = rest.split_last()?;
        if header.len < 16 || status.flags & DESC_WRITE == 0 {
            return None;
        }
        let h: [u8; 16] = read(mem, header.addr)?;
        let kind = u32::from_le_bytes(h[0..4].try_into().ok()?);
        let mut sector = u64::from_le_bytes(h[8..16].try_into().ok()?);
        let mut written = 0u32;

        let result = match kind {
            T_IN | T_OUT => data.iter().try_for_each(|d| {
                let len = u64::from(d.len);
                let end = sector.checked_add(len / SECTOR).ok_or(S_IOERR)?;
                if len % SECTOR != 0 || end > self.capacity_sectors() || len > mem.size() as u64 {
                    return Err(S_IOERR);
                }
                // El disco puede usar sectores de otro tamaño, siempre múltiplo de 512.
                let unit = u64::from(self.disk.sector_size());
                if (sector * SECTOR) % unit != 0 || len % unit != 0 {
                    return Err(S_IOERR);
                }
                let (lba, count) = (sector * SECTOR / unit, (len / unit) as u32);
                let mut buf = vec![0u8; len as usize];
                if kind == T_IN {
                    self.disk.read_sectors(lba, count, &mut buf).map_err(|_| S_IOERR)?;
                    write(mem, d.addr, &buf).ok_or(S_IOERR)?;
                    written += d.len;
                } else {
                    mem.read_bytes(GuestAddress::new(d.addr), &mut buf).map_err(|_| S_IOERR)?;
                    self.disk.write_sectors(lba, count, &buf).map_err(|_| S_IOERR)?;
                }
                sector = end;
                Ok(())
            }),
            T_FLUSH => self.disk.flush().map_err(|_| S_IOERR),
            // Numero de serie: sin el, Linux no crea /dev/disk/by-id.
            T_GET_ID => data.first().ok_or(S_IOERR).and_then(|d| {
                let mut id = [0u8; 20];
                let name = format!("capsule-{}", self.slot);
                id[..name.len()].copy_from_slice(name.as_bytes());
                let len = (d.len as usize).min(id.len());
                write(mem, d.addr, &id[..len]).ok_or(S_IOERR)?;
                written += len as u32;
                Ok(())
            }),
            _ => Err(S_UNSUPPORTED),
        };
        write(mem, status.addr, &[result.err().unwrap_or(S_OK)])?;
        Some(written + 1)
    }
}

fn read<const N: usize>(mem: &GuestMemory, addr: u64) -> Option<[u8; N]> {
    let mut b = [0u8; N];
    mem.read_bytes(GuestAddress::new(addr), &mut b).ok()?;
    Some(b)
}

fn write(mem: &mut GuestMemory, addr: u64, data: &[u8]) -> Option<()> {
    mem.write_bytes(GuestAddress::new(addr), data).ok()
}

impl PciDevice for VirtioBlkPci {
    fn bdf(&self) -> (u8, u8, u8) {
        (0, 4 + self.slot, 0)
    }

    fn config_read(&mut self, offset: u8, size: u8) -> u32 {
        let dword: u32 = match offset & !3 {
            0x00 => 0x1001_1AF4,
            0x04 => u32::from(self.command),
            0x08 => 0x0180_0000, // almacenamiento, otro
            0x10 => u32::from(self.bar0) | 1,
            0x2C => 0x0002_1AF4, // subsistema: disco
            0x3C => 0x0100 | u32::from(self.irq_line),
            _ => 0,
        };
        lane(dword, offset, size)
    }

    fn config_write(&mut self, offset: u8, value: u32, size: u8) {
        match (offset, size) {
            (0x04, 2 | 4) => self.command = value as u16,
            // Al alinear la base, escribir todo unos revela el tamaño del BAR.
            (0x10, 4) => self.bar0 = value as u16 & !(BAR_SIZE - 1),
            (0x3C, _) => self.irq_line = value as u8,
            _ => {}
        }
    }

    fn handles_io_port(&self, port: u16) -> bool {
        self.offset(port).is_some()
    }

    fn io_read(&mut self, port: u16, size: u8) -> u32 {
        let Some(offset) = self.offset(port) else { return u32::MAX };
        (0..u16::from(size.min(4))).fold(0, |v, i| v | u32::from(self.register_byte(offset + i)) << (8 * i))
    }

    fn io_write(&mut self, port: u16, data: u32, _size: u8) {
        if let Some(offset) = self.offset(port) {
            self.write_register(offset, data);
        }
    }

    fn poll(&mut self, mem: &mut GuestMemory) {
        if std::mem::take(&mut self.notified) {
            // Una cola con direcciones inválidas simplemente no se atiende.
            let _ = self.process_queue(mem);
        }
    }

    fn irq_level(&self) -> bool {
        self.isr != 0
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
