//! Banco del intérprete con una mezcla parecida a la del arranque de Linux.
//! Uso: cargo test --release -p capsule-cpu --test bench -- --ignored --nocapture

use capsule_core::types::GuestAddress;
use capsule_cpu::long::{IoBus, LongCpu, LongExit, RSP};
use capsule_memory::GuestMemory;

struct NoIo;

impl IoBus for NoIo {
    fn io_in(&mut self, _port: u16, _size: u8) -> u32 {
        0
    }
    fn io_out(&mut self, _port: u16, _value: u32, _size: u8) {}
}

#[test]
#[ignore = "banco de rendimiento"]
fn instruction_mix() {
    #[rustfmt::skip]
    let body: &[u8] = &[
        0x0F, 0xB6, 0x06,             // movzx eax, byte [rsi]
        0x0F, 0xB7, 0x56, 0x02,       // movzx edx, word [rsi+2]
        0x83, 0xC0, 0x03,             // add eax, 3
        0x89, 0xC3,                   // mov ebx, eax
        0xD3, 0xE3,                   // shl ebx, cl
        0x39, 0xD3,                   // cmp ebx, edx
        0x77, 0x02,                   // ja +2
        0x29, 0xDA,                   // sub edx, ebx
        0x21, 0xD8,                   // and eax, ebx
        0x01, 0xD0,                   // add eax, edx
        0x31, 0xD2,                   // xor edx, edx
        0x8D, 0x5C, 0x18, 0x01,       // lea ebx, [rax+rbx+1]
        0x88, 0x47, 0x08,             // mov [rdi+8], al
        0x8B, 0x57, 0x08,             // mov edx, [rdi+8]
        0x85, 0xD2,                   // test edx, edx
        0x83, 0xEF, 0x00,             // sub edi, 0
        0x49, 0xFF, 0xC8,             // dec r8
    ];
    // mov r8d, N; mov esi, 0x20000; mov edi, 0x30000; mov ecx, 3; l: ...; jnz l; hlt
    let n: u32 = 5_000_000;
    let mut code = vec![0x41, 0xB8];
    code.extend(n.to_le_bytes());
    code.extend([0xBE, 0, 0, 2, 0, 0xBF, 0, 0, 3, 0, 0xB9, 3, 0, 0, 0]);
    code.extend_from_slice(body);
    code.extend([0x75, (0u8).wrapping_sub(body.len() as u8 + 2), 0xF4]);

    let mut memory = GuestMemory::new(2 * 1024 * 1024).unwrap();
    for (at, entry) in [(0x1000u64, 0x2003u64), (0x2000, 0x3003), (0x3000, 0x83)] {
        memory.write_bytes(GuestAddress::new(at), &entry.to_le_bytes()).unwrap();
    }
    memory.write_bytes(GuestAddress::new(0x10000), &code).unwrap();
    let mut best = f64::MAX;
    for _ in 0..7 {
        let mut cpu = LongCpu::new(&mut memory, 0x1000, 0x500, 31);
        cpu.rip = 0x10000;
        cpu.regs[RSP] = 0x80000;
        let start = std::time::Instant::now();
        assert!(matches!(cpu.run(u64::MAX, &mut NoIo), LongExit::Halt));
        best = best.min(start.elapsed().as_nanos() as f64 / cpu.count as f64);
    }
    println!("BENCH {best:.2} ns por instruccion");
}
