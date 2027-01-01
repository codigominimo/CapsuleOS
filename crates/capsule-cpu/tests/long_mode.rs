use capsule_core::types::GuestAddress;
use capsule_cpu::long::{IoBus, LongCpu, LongExit, RAX, RBX, RCX, RSP};
use capsule_memory::GuestMemory;

struct NoIo;

impl IoBus for NoIo {
    fn io_in(&mut self, _port: u16, _size: u8) -> u32 {
        0
    }
    fn io_out(&mut self, _port: u16, _value: u32, _size: u8) {}
}

/// CPU con los primeros 2 MiB identificados y `code` en 0x10000.
fn machine(code: &[u8]) -> (GuestMemory, LongCpu) {
    let mut memory = GuestMemory::new(2 * 1024 * 1024).unwrap();
    for (at, entry) in [(0x1000u64, 0x2003u64), (0x2000, 0x3003), (0x3000, 0x83)] {
        memory.write_bytes(GuestAddress::new(at), &entry.to_le_bytes()).unwrap();
    }
    memory.write_bytes(GuestAddress::new(0x10000), code).unwrap();
    let mut cpu = LongCpu::new(&mut memory, 0x1000, 0x500, 31);
    cpu.rip = 0x10000;
    cpu.regs[RSP] = 0x80000;
    (memory, cpu)
}

#[test]
fn loop_with_memory_and_stack() {
    // mov ecx, N; l: push rcx; add rax, rcx; mov [0x20000], rax; mov rbx, [0x20000]; pop rcx; dec ecx; jnz l; hlt
    let n: u32 = 3_000_000;
    let mut code = vec![0xB9];
    code.extend(n.to_le_bytes());
    code.extend([
        0x51, 0x48, 0x01, 0xC8, 0x48, 0x89, 0x04, 0x25, 0, 0, 2, 0, 0x48, 0x8B, 0x1C, 0x25, 0, 0, 2, 0, 0x59, 0xFF,
        0xC9, 0x75, 0xE7, 0xF4,
    ]);
    let (_memory, mut cpu) = machine(&code);
    let start = std::time::Instant::now();
    assert!(matches!(cpu.run(u64::MAX, &mut NoIo), LongExit::Halt));
    let expected = u64::from(n) * u64::from(n + 1) / 2;
    assert_eq!((cpu.regs[RAX], cpu.regs[RBX], cpu.regs[RCX]), (expected, expected, 0));
    println!("{:.1} ns por instruccion", start.elapsed().as_nanos() as f64 / cpu.count as f64);
}

#[test]
fn rep_stos_and_movs_across_pages() {
    // cld; mov edi,0x20ffd; mov eax,0x11223344; mov ecx,2000; rep stosd;
    // mov esi,0x20ffd; mov edi,0x40001; mov ecx,8000; rep movsb; hlt
    let code = [
        0xFC, 0xBF, 0xFD, 0x0F, 2, 0, 0xB8, 0x44, 0x33, 0x22, 0x11, 0xB9, 0xD0, 7, 0, 0, 0xF3, 0xAB, 0xBE, 0xFD, 0x0F,
        2, 0, 0xBF, 1, 0, 4, 0, 0xB9, 0x40, 0x1F, 0, 0, 0xF3, 0xA4, 0xF4,
    ];
    let (memory, mut cpu) = machine(&code);
    assert!(matches!(cpu.run(1000, &mut NoIo), LongExit::Halt));
    let mut copy = vec![0u8; 8001];
    memory.read_bytes(GuestAddress::new(0x40001), &mut copy).unwrap();
    assert!(copy[..8000].chunks(4).all(|c| c == [0x44, 0x33, 0x22, 0x11]));
    assert_eq!(copy[8000], 0);
}