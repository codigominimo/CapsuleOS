//! Compara los resultados y flags del intérprete con los del procesador real.
#![cfg(target_arch = "x86_64")]

use capsule_core::types::GuestAddress;
use capsule_cpu::long::{IoBus, LongCpu, LongExit, RAX, RCX, RSP};
use capsule_memory::GuestMemory;

struct NoIo;

impl IoBus for NoIo {
    fn io_in(&mut self, _port: u16, _size: u8) -> u32 {
        0
    }
    fn io_out(&mut self, _port: u16, _value: u32, _size: u8) {}
}

const CF: u64 = 1;
const PF: u64 = 1 << 2;
const AF: u64 = 1 << 4;
const ZF: u64 = 1 << 6;
const SF: u64 = 1 << 7;
const OF: u64 = 1 << 11;
const ALL: u64 = CF | PF | AF | ZF | SF | OF;

const VALUES: [u64; 14] = [
    0,
    1,
    2,
    0x0F,
    0x7F,
    0x80,
    0xFF,
    0x7FFF,
    0x8000,
    0x7FFF_FFFF,
    0x8000_0000,
    0xFFFF_FFFF,
    0x8000_0000_0000_0000,
    u64::MAX,
];

/// Ejecuta una instrucción en el procesador real: devuelve RAX y los flags.
macro_rules! native {
    ($text:literal, $a:expr, $b:expr, $carry:expr) => {{
        let mut a: u64 = $a;
        let flags: u64;
        // SAFETY: solo opera con registros y usa la pila para leer los flags.
        unsafe {
            std::arch::asm!(
                "bt {carry}, 0",
                $text,
                "pushfq",
                "pop {flags}",
                carry = in(reg) $carry,
                flags = out(reg) flags,
                inout("rax") a,
                in("rcx") $b,
            );
        }
        (a, flags)
    }};
}

type Native = fn(u64, u64, u64) -> (u64, u64);

macro_rules! sized {
    ($name:literal, $b8:literal, $b16:literal, $b32:literal, $b64:literal) => {{
        let f8: Native = |a, b, c| native!($b8, a, b, c);
        let f16: Native = |a, b, c| native!($b16, a, b, c);
        let f32_: Native = |a, b, c| native!($b32, a, b, c);
        let f64_: Native = |a, b, c| native!($b64, a, b, c);
        ($name, [f8, f16, f32_, f64_])
    }};
}

/// Codifica la instrucción de 8, 16, 32 o 64 bits: `opcode` es el de 8 bits.
fn encode(width: usize, opcode: u8, modrm: u8) -> Vec<u8> {
    match width {
        0 => vec![opcode, modrm],
        1 => vec![0x66, opcode + 1, modrm],
        2 => vec![opcode + 1, modrm],
        _ => vec![0x48, opcode + 1, modrm],
    }
}

fn guest(instruction: &[u8], a: u64, b: u64, carry: u64) -> (u64, u64) {
    let mut memory = GuestMemory::new(2 * 1024 * 1024).unwrap();
    for (at, entry) in [(0x1000u64, 0x2003u64), (0x2000, 0x3003), (0x3000, 0x83)] {
        memory.write_bytes(GuestAddress::new(at), &entry.to_le_bytes()).unwrap();
    }
    // stc/clc; instrucción; pushfq; pop rdx; hlt
    let mut code = vec![if carry & 1 != 0 { 0xF9 } else { 0xF8 }];
    code.extend_from_slice(instruction);
    code.extend([0x9C, 0x5A, 0xF4]);
    memory.write_bytes(GuestAddress::new(0x10000), &code).unwrap();
    let mut cpu = LongCpu::new(&mut memory, 0x1000, 0x500, 31);
    cpu.rip = 0x10000;
    cpu.regs[RSP] = 0x80000;
    cpu.regs[RAX] = a;
    cpu.regs[RCX] = b;
    assert!(matches!(cpu.run(100, &mut NoIo), LongExit::Halt));
    (cpu.regs[RAX], cpu.regs[2])
}

#[test]
fn arithmetic_matches_the_host_processor() {
    // (operación, variantes nativas, opcode, modrm, flags definidos)
    let cases = [
        (sized!("add", "add al,cl", "add ax,cx", "add eax,ecx", "add rax,rcx"), 0x00, 0xC8, ALL),
        (sized!("or", "or al,cl", "or ax,cx", "or eax,ecx", "or rax,rcx"), 0x08, 0xC8, ALL & !AF),
        (sized!("adc", "adc al,cl", "adc ax,cx", "adc eax,ecx", "adc rax,rcx"), 0x10, 0xC8, ALL),
        (sized!("sbb", "sbb al,cl", "sbb ax,cx", "sbb eax,ecx", "sbb rax,rcx"), 0x18, 0xC8, ALL),
        (sized!("and", "and al,cl", "and ax,cx", "and eax,ecx", "and rax,rcx"), 0x20, 0xC8, ALL & !AF),
        (sized!("sub", "sub al,cl", "sub ax,cx", "sub eax,ecx", "sub rax,rcx"), 0x28, 0xC8, ALL),
        (sized!("xor", "xor al,cl", "xor ax,cx", "xor eax,ecx", "xor rax,rcx"), 0x30, 0xC8, ALL & !AF),
        (sized!("cmp", "cmp al,cl", "cmp ax,cx", "cmp eax,ecx", "cmp rax,rcx"), 0x38, 0xC8, ALL),
        (sized!("inc", "inc al", "inc ax", "inc eax", "inc rax"), 0xFE, 0xC0, ALL),
        (sized!("dec", "dec al", "dec ax", "dec eax", "dec rax"), 0xFE, 0xC8, ALL),
        (sized!("neg", "neg al", "neg ax", "neg eax", "neg rax"), 0xF6, 0xD8, ALL),
        (sized!("shl", "shl al,cl", "shl ax,cl", "shl eax,cl", "shl rax,cl"), 0xD2, 0xE0, ALL & !AF),
        (sized!("shr", "shr al,cl", "shr ax,cl", "shr eax,cl", "shr rax,cl"), 0xD2, 0xE8, ALL & !AF),
        (sized!("sar", "sar al,cl", "sar ax,cl", "sar eax,cl", "sar rax,cl"), 0xD2, 0xF8, ALL & !AF),
    ];
    for ((name, native), opcode, modrm, defined) in cases {
        let shift = opcode == 0xD2;
        for (width, native) in native.iter().enumerate() {
            let bits = 8u64 << width;
            let code = encode(width, opcode, modrm);
            let counts = [0, 1, 2, 7, 8, 15, 16, 31, 32, 63];
            let seconds: &[u64] = if shift { &counts } else { &VALUES };
            for &a in &VALUES {
                for &b in seconds {
                    for carry in [0, 1] {
                        let (real, real_flags) = native(a, b, carry);
                        let (got, got_flags) = guest(&code, a, b, carry);
                        let mut defined = defined;
                        if shift {
                            let count = b & if width == 3 { 63 } else { 31 };
                            // OF solo está definido al desplazar 1, y CF si no se sale del operando.
                            if count > 1 {
                                defined &= !OF;
                            }
                            if count >= bits {
                                defined &= !CF;
                            }
                            // Desplazar 0 no toca los flags; solo el acarreo de partida es común.
                            if count == 0 {
                                defined = CF;
                            }
                        }
                        let context = format!("{name}{bits} a={a:#x} b={b:#x} cf={carry}");
                        assert_eq!(got, real, "resultado de {context}");
                        assert_eq!(got_flags & defined, real_flags & defined, "flags de {context}");
                    }
                }
            }
        }
    }
}
