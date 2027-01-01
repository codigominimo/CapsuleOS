use capsule_core::types::GuestAddress;
use capsule_devices::{PciDevice, VirtioBlkPci};
use capsule_memory::GuestMemory;
use capsule_storage::MemoryDisk;

const DESC: u64 = 0x10000;
const AVAIL: u64 = DESC + 128 * 16;
const USED: u64 = 0x11000;
const HEADER: u64 = 0x20000;
const DATA: u64 = 0x21000;
const STATUS: u64 = 0x22000;
const BASE: u16 = 0xC080;

fn put(mem: &mut GuestMemory, addr: u64, data: &[u8]) {
    mem.write_bytes(GuestAddress::new(addr), data).unwrap();
}

fn get<const N: usize>(mem: &GuestMemory, addr: u64) -> [u8; N] {
    let mut b = [0u8; N];
    mem.read_bytes(GuestAddress::new(addr), &mut b).unwrap();
    b
}

/// Envía una petición de un sector y devuelve el byte de estado.
fn request(dev: &mut VirtioBlkPci, mem: &mut GuestMemory, n: u16, kind: u32, sector: u64) -> u8 {
    let mut header = [0u8; 16];
    header[0..4].copy_from_slice(&kind.to_le_bytes());
    header[8..16].copy_from_slice(&sector.to_le_bytes());
    put(mem, HEADER, &header);
    let data_flags: u16 = if kind == 0 { 3 } else { 1 };
    for (i, (addr, len, flags)) in [(HEADER, 16u32, 1u16), (DATA, 512, data_flags), (STATUS, 1, 2)]
        .into_iter()
        .enumerate()
    {
        let d = DESC + i as u64 * 16;
        put(mem, d, &addr.to_le_bytes());
        put(mem, d + 8, &len.to_le_bytes());
        put(mem, d + 12, &flags.to_le_bytes());
        put(mem, d + 14, &(i as u16 + 1).to_le_bytes());
    }
    put(mem, AVAIL + 4 + u64::from(n) * 2, &0u16.to_le_bytes());
    put(mem, AVAIL + 2, &(n + 1).to_le_bytes());
    put(mem, STATUS, &[0xEE]);
    dev.io_write(BASE + 0x10, 0, 2);
    dev.poll(mem);
    get::<1>(mem, STATUS)[0]
}

#[test]
fn writes_and_reads_back_through_the_queue() {
    let mut mem = GuestMemory::new(1 << 20).unwrap();
    let mut dev = VirtioBlkPci::new(Box::new(MemoryDisk::new(8, 512).unwrap()));
    dev.config_write(0x04, 1, 2); // habilitar E/S
    dev.io_write(BASE + 0x08, (DESC >> 12) as u32, 4);
    assert_eq!(dev.io_read(BASE + 0x14, 4), 8, "capacidad en sectores");

    put(&mut mem, DATA, &[0x5A; 512]);
    assert_eq!(request(&mut dev, &mut mem, 0, 1, 3), 0);
    put(&mut mem, DATA, &[0; 512]);
    assert_eq!(request(&mut dev, &mut mem, 1, 0, 3), 0);
    assert_eq!(get::<512>(&mem, DATA), [0x5A; 512]);

    assert!(dev.irq_level());
    assert_eq!(dev.io_read(BASE + 0x13, 1), 1);
    assert!(!dev.irq_level(), "leer el ISR baja la interrupción");
    assert_eq!(u16::from_le_bytes(get(&mem, USED + 2)), 2);

    assert_eq!(request(&mut dev, &mut mem, 2, 0, 8), 1, "fuera del disco: error de E/S");
}

#[test]
fn bar_reports_its_size() {
    let mut dev = VirtioBlkPci::new(Box::new(MemoryDisk::new(8, 512).unwrap()));
    dev.config_write(0x10, u32::MAX, 4);
    assert_eq!(dev.config_read(0x10, 4), 0xFFC1);
}
