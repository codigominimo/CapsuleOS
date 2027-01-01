//! SSE y SSE2, que todo programa x86-64 da por supuestos.

use super::*;

/// Aplica `f` a cada carril de `bytes` bytes.
fn lanes(a: u128, b: u128, bytes: u32, f: impl Fn(u64, u64) -> u64) -> u128 {
    let bits = 8 * bytes;
    let mask = u64::MAX >> (64 - bits);
    let mut out = 0;
    for n in 0..128 / bits {
        let shift = n * bits;
        let v = f((a >> shift) as u64 & mask, (b >> shift) as u64 & mask) & mask;
        out |= u128::from(v) << shift;
    }
    out
}

fn signed(v: u64, bytes: u32) -> i64 {
    sext(v, bytes as u8) as i64
}

fn saturate_signed(v: i64, bytes: u32) -> u64 {
    let limit = 1i64 << (8 * bytes - 1);
    v.clamp(-limit, limit - 1) as u64
}

fn saturate_unsigned(v: i64, bytes: u32) -> u64 {
    v.clamp(0, (1i64 << (8 * bytes)) - 1) as u64
}

/// PUNPCKL/H: intercala los carriles de la mitad baja o alta.
fn unpack(a: u128, b: u128, bytes: u32, high: bool) -> u128 {
    let bits = 8 * bytes;
    let mask = u128::MAX >> (128 - bits);
    let count = 64 / bits;
    let first = if high { count } else { 0 };
    let mut out = 0;
    for n in 0..count {
        let shift = (first + n) * bits;
        out |= ((a >> shift) & mask) << (2 * n * bits);
        out |= ((b >> shift) & mask) << ((2 * n + 1) * bits);
    }
    out
}

/// PACKSS/US: reduce a la mitad el ancho de cada carril, saturando.
fn pack(a: u128, b: u128, bytes: u32, unsigned: bool) -> u128 {
    let bits = 8 * bytes;
    let half = bits / 2;
    let mut out = 0;
    for (k, source) in [a, b].into_iter().enumerate() {
        for n in 0..128 / bits {
            let v = signed((source >> (n * bits)) as u64 & (u64::MAX >> (64 - bits)), bytes);
            let v = if unsigned { saturate_unsigned(v, bytes / 2) } else { saturate_signed(v, bytes / 2) };
            let v = v & (u64::MAX >> (64 - half));
            out |= u128::from(v) << (k as u32 * 64 + n * half);
        }
    }
    out
}

/// Desplazamientos por carril: 0 lógico a la derecha, 1 aritmético, 2 a la izquierda.
fn shift_lanes(a: u128, count: u64, bytes: u32, kind: u8) -> u128 {
    let bits = u64::from(8 * bytes);
    lanes(a, 0, bytes, |x, _| match kind {
        1 => (signed(x, bytes) >> count.min(bits - 1)) as u64,
        _ if count >= bits => 0,
        0 => x >> count,
        _ => x << count,
    })
}

// Con NaN, "no menor" no equivale a "mayor o igual".
#[allow(clippy::neg_cmp_op_on_partial_ord)]
fn compare(predicate: u8, a: f64, b: f64) -> bool {
    match predicate & 7 {
        0 => a == b,
        1 => a < b,
        2 => a <= b,
        3 => a.is_nan() || b.is_nan(),
        4 => a != b,
        5 => !(a < b),
        6 => !(a <= b),
        _ => !(a.is_nan() || b.is_nan()),
    }
}

/// Conversión a entero: fuera de rango o NaN da el valor mínimo, como en el procesador.
fn to_int(v: f64, bytes: u32, truncate: bool) -> u64 {
    let v = if truncate { v.trunc() } else { v.round_ties_even() };
    let limit = 2f64.powi(8 * bytes as i32 - 1);
    if v >= -limit && v < limit {
        v as i64 as u64
    } else {
        1u64 << (8 * bytes - 1)
    }
}

fn float_op(op: u8, a: f64, b: f64) -> f64 {
    match op {
        0x51 => b.sqrt(),
        0x52 => 1.0 / b.sqrt(),
        0x53 => 1.0 / b,
        0x58 => a + b,
        0x59 => a * b,
        0x5C => a - b,
        0x5D => if a < b { a } else { b },
        0x5E => a / b,
        _ => if a > b { a } else { b },
    }
}

fn float32_op(op: u8, a: u32, b: u32) -> u32 {
    let (x, y) = (f32::from_bits(a), f32::from_bits(b));
    let r = match op {
        0x51 => y.sqrt(),
        0x52 => 1.0 / y.sqrt(),
        0x53 => 1.0 / y,
        0x58 => x + y,
        0x59 => x * y,
        0x5C => x - y,
        0x5D => if x < y { x } else { y },
        0x5E => x / y,
        _ => if x > y { x } else { y },
    };
    r.to_bits()
}

fn f32_at(v: u128, n: u32) -> f32 {
    f32::from_bits((v >> (32 * n)) as u32)
}

fn f64_at(v: u128, n: u32) -> f64 {
    f64::from_bits((v >> (64 * n)) as u64)
}

fn from_f32(values: [f32; 4]) -> u128 {
    values.iter().rev().fold(0, |acc, v| (acc << 32) | u128::from(v.to_bits()))
}

fn from_f64(values: [f64; 2]) -> u128 {
    u128::from(values[0].to_bits()) | (u128::from(values[1].to_bits()) << 64)
}

fn from_u32(values: [u32; 4]) -> u128 {
    values.iter().rev().fold(0, |acc, &v| (acc << 32) | u128::from(v))
}

fn low(v: u128, bytes: u32) -> u128 {
    v & (u128::MAX >> (128 - 8 * bytes))
}

fn merge(old: u128, new: u128, bytes: u32) -> u128 {
    let mask = u128::MAX >> (128 - 8 * bytes);
    (old & !mask) | (new & mask)
}

impl LongCpu {
    /// Operando r/m de `bytes` bytes (4, 8 o 16).
    fn xmm_rm(&mut self, i: &Insn, bytes: u32) -> Exec<u128> {
        if !i.memory {
            return Ok(low(self.xmm[usize::from(i.rm)], bytes));
        }
        let a = self.address(i);
        if bytes == 16 {
            let first = self.load(a, 8)?;
            let second = self.load(a.wrapping_add(8), 8)?;
            Ok(u128::from(first) | (u128::from(second) << 64))
        } else {
            Ok(u128::from(self.load(a, bytes as u8)?))
        }
    }

    fn xmm_store(&mut self, i: &Insn, bytes: u32, value: u128) -> Exec<()> {
        let a = self.address(i);
        if bytes == 16 {
            self.store(a, 8, value as u64)?;
            self.store(a.wrapping_add(8), 8, (value >> 64) as u64)
        } else {
            self.store(a, bytes as u8, value as u64)
        }
    }

    /// Devuelve `false` si el código no es una instrucción SSE conocida.
    #[inline(never)]
    pub(super) fn sse(&mut self, i: &mut Insn, op: u8) -> Exec<bool> {
        let known = matches!(op,
            0x10..=0x17 | 0x28..=0x2F | 0x50..=0x76 | 0x7E | 0x7F | 0xC2 | 0xC4..=0xC6 | 0xD1..=0xFE);
        if !known || op == 0x77 {
            return Ok(false);
        }
        self.modrm(i)?;
        let r = usize::from(i.reg);
        let (f3, f2, p66) = (i.rep == 0xF3, i.rep == 0xF2, i.op66 && i.rep == 0);
        let a = self.xmm[r];
        // Ancho del operando en las instrucciones escalares o empaquetadas.
        let width = if f3 { 4 } else if f2 { 8 } else { 16 };

        match op {
            0x10 => {
                let v = self.xmm_rm(i, width)?;
                // Entre registros, las formas escalares conservan la parte alta.
                self.xmm[r] = if width < 16 && !i.memory { merge(a, v, width) } else { v };
            }
            0x11 => {
                if i.memory {
                    self.xmm_store(i, width, a)?;
                } else {
                    let rm = usize::from(i.rm);
                    self.xmm[rm] = merge(self.xmm[rm], a, width);
                }
            }
            0x12 => {
                let v = if i.memory { self.xmm_rm(i, 8)? } else { self.xmm[usize::from(i.rm)] >> 64 };
                self.xmm[r] = merge(a, v, 8);
            }
            0x16 => {
                let v = self.xmm_rm(i, 8)?;
                self.xmm[r] = low(a, 8) | (v << 64);
            }
            0x13 => self.xmm_store(i, 8, a)?,
            0x17 => self.xmm_store(i, 8, a >> 64)?,
            0x14 | 0x15 => {
                let v = self.xmm_rm(i, 16)?;
                self.xmm[r] = unpack(a, v, if p66 { 8 } else { 4 }, op == 0x15);
            }
            0x28 | 0x6F => self.xmm[r] = self.xmm_rm(i, 16)?,
            0x29 | 0x2B | 0x7F | 0xE7 => {
                if i.memory {
                    self.xmm_store(i, 16, a)?;
                } else {
                    self.xmm[usize::from(i.rm)] = a;
                }
            }
            0x2A => {
                let size = if i.rex & 8 != 0 { 8 } else { 4 };
                let v = signed(self.rm_read(i, size)?, u32::from(size));
                self.xmm[r] = if f2 {
                    merge(a, u128::from((v as f64).to_bits()), 8)
                } else {
                    merge(a, u128::from((v as f32).to_bits()), 4)
                };
            }
            0x2C | 0x2D => {
                let v = self.xmm_rm(i, width)?;
                let v = if f2 { f64_at(v, 0) } else { f64::from(f32_at(v, 0)) };
                let size = if i.rex & 8 != 0 { 8 } else { 4 };
                let n = to_int(v, u32::from(size), op == 0x2C);
                self.set_reg(i.reg, size, i.rex, n);
            }
            0x2E | 0x2F => {
                let v = self.xmm_rm(i, if p66 { 8 } else { 4 })?;
                let (x, y) = if p66 {
                    (f64_at(a, 0), f64_at(v, 0))
                } else {
                    (f64::from(f32_at(a, 0)), f64::from(f32_at(v, 0)))
                };
                let f = match x.partial_cmp(&y) {
                    None => ZF | PF | CF,
                    Some(std::cmp::Ordering::Less) => CF,
                    Some(std::cmp::Ordering::Equal) => ZF,
                    Some(std::cmp::Ordering::Greater) => 0,
                };
                self.set_flags(CF | PF | ZF | OF | SF | AF, f);
            }
            0x50 => {
                let v = self.xmm_rm(i, 16)?;
                let step = if p66 { 64 } else { 32 };
                let mut out = 0;
                for n in 0..128 / step {
                    out |= ((v >> (n * step + step - 1)) as u64 & 1) << n;
                }
                self.set_reg(i.reg, 4, i.rex, out);
            }
            0x54..=0x57 => {
                let v = self.xmm_rm(i, 16)?;
                self.xmm[r] = match op {
                    0x54 => a & v,
                    0x55 => !a & v,
                    0x56 => a | v,
                    _ => a ^ v,
                };
            }
            0x51..=0x53 | 0x58 | 0x59 | 0x5C..=0x5F => {
                if f2 {
                    let v = self.xmm_rm(i, 8)?;
                    let x = float_op(op, f64_at(a, 0), f64_at(v, 0));
                    self.xmm[r] = merge(a, u128::from(x.to_bits()), 8);
                } else if f3 {
                    let v = self.xmm_rm(i, 4)?;
                    let x = float32_op(op, a as u32, v as u32);
                    self.xmm[r] = merge(a, u128::from(x), 4);
                } else if p66 {
                    let v = self.xmm_rm(i, 16)?;
                    self.xmm[r] = from_f64([0, 1].map(|n| float_op(op, f64_at(a, n), f64_at(v, n))));
                } else {
                    let v = self.xmm_rm(i, 16)?;
                    self.xmm[r] = lanes(a, v, 4, |x, y| u64::from(float32_op(op, x as u32, y as u32)));
                }
            }
            0x5A => {
                if f2 {
                    let x = f64_at(self.xmm_rm(i, 8)?, 0) as f32;
                    self.xmm[r] = merge(a, u128::from(x.to_bits()), 4);
                } else if f3 {
                    let x = f64::from(f32_at(self.xmm_rm(i, 4)?, 0));
                    self.xmm[r] = merge(a, u128::from(x.to_bits()), 8);
                } else if p66 {
                    let v = self.xmm_rm(i, 16)?;
                    self.xmm[r] = from_f32([f64_at(v, 0) as f32, f64_at(v, 1) as f32, 0.0, 0.0]);
                } else {
                    let v = self.xmm_rm(i, 8)?;
                    self.xmm[r] = from_f64([0, 1].map(|n| f64::from(f32_at(v, n))));
                }
            }
            0x5B => {
                let v = self.xmm_rm(i, 16)?;
                self.xmm[r] = if p66 || f3 {
                    from_u32([0, 1, 2, 3].map(|n| to_int(f64::from(f32_at(v, n)), 4, f3) as u32))
                } else {
                    from_f32([0, 1, 2, 3].map(|n| (v >> (32 * n)) as u32 as i32 as f32))
                };
            }
            0xE6 => {
                if f3 {
                    let v = self.xmm_rm(i, 8)?;
                    self.xmm[r] = from_f64([0, 1].map(|n| f64::from((v >> (32 * n)) as u32 as i32)));
                } else {
                    let v = self.xmm_rm(i, 16)?;
                    let n = [0, 1].map(|n| to_int(f64_at(v, n), 4, !f2) as u32);
                    self.xmm[r] = from_u32([n[0], n[1], 0, 0]);
                }
            }
            0xC2 => {
                let predicate = self.fetch8()?;
                let ones = |yes: bool| if yes { u64::MAX } else { 0 };
                if f2 {
                    let v = self.xmm_rm(i, 8)?;
                    let x = ones(compare(predicate, f64_at(a, 0), f64_at(v, 0)));
                    self.xmm[r] = merge(a, u128::from(x), 8);
                } else if f3 {
                    let v = self.xmm_rm(i, 4)?;
                    let x = ones(compare(predicate, f32_at(a, 0).into(), f32_at(v, 0).into()));
                    self.xmm[r] = merge(a, u128::from(x), 4);
                } else if p66 {
                    let v = self.xmm_rm(i, 16)?;
                    self.xmm[r] = lanes(a, v, 8, |x, y| ones(compare(predicate, f64::from_bits(x), f64::from_bits(y))));
                } else {
                    let v = self.xmm_rm(i, 16)?;
                    self.xmm[r] = lanes(a, v, 4, |x, y| {
                        let (x, y) = (f32::from_bits(x as u32), f32::from_bits(y as u32));
                        ones(compare(predicate, x.into(), y.into()))
                    });
                }
            }
            0x6E => {
                let size = if i.rex & 8 != 0 { 8 } else { 4 };
                self.xmm[r] = u128::from(self.rm_read(i, size)?);
            }
            0x7E if f3 => self.xmm[r] = self.xmm_rm(i, 8)?,
            0x7E => {
                let size = if i.rex & 8 != 0 { 8 } else { 4 };
                self.rm_write(i, size, a as u64)?;
            }
            0xD6 => {
                if i.memory {
                    self.xmm_store(i, 8, a)?;
                } else {
                    self.xmm[usize::from(i.rm)] = low(a, 8);
                }
            }
            0x70 => {
                let order = self.fetch8()?;
                let v = self.xmm_rm(i, 16)?;
                let pick = |n: u32| u32::from(order >> (2 * n)) & 3;
                self.xmm[r] = if p66 {
                    from_u32([0, 1, 2, 3].map(|n| (v >> (32 * pick(n))) as u32))
                } else {
                    let base = if f3 { 64 } else { 0 };
                    let mut out = v;
                    for n in 0..4 {
                        let word = (v >> (base + 16 * pick(n))) & 0xFFFF;
                        out = (out & !(0xFFFF << (base + 16 * n))) | (word << (base + 16 * n));
                    }
                    out
                };
            }
            0xC6 => {
                let order = self.fetch8()?;
                let v = self.xmm_rm(i, 16)?;
                self.xmm[r] = if p66 {
                    let x = (a >> (64 * u32::from(order & 1))) as u64;
                    let y = (v >> (64 * u32::from((order >> 1) & 1))) as u64;
                    u128::from(x) | (u128::from(y) << 64)
                } else {
                    from_u32([0, 1, 2, 3].map(|n| {
                        let source = if n < 2 { a } else { v };
                        (source >> (32 * (u32::from(order >> (2 * n)) & 3))) as u32
                    }))
                };
            }
            0x71..=0x73 => {
                let count = u64::from(self.fetch8()?);
                let target = usize::from(i.rm);
                let v = self.xmm[target];
                let bytes = match op {
                    0x71 => 2,
                    0x72 => 4,
                    _ => 8,
                };
                self.xmm[target] = match i.reg & 7 {
                    2 => shift_lanes(v, count, bytes, 0),
                    4 => shift_lanes(v, count, bytes, 1),
                    6 => shift_lanes(v, count, bytes, 2),
                    3 if op == 0x73 => if count < 16 { v >> (8 * count) } else { 0 },
                    7 if op == 0x73 => if count < 16 { v << (8 * count) } else { 0 },
                    _ => return Err(Fault::ud()),
                };
            }
            0xC4 => {
                let v = self.rm_read(i, if i.memory { 2 } else { 4 })?;
                let shift = 16 * u32::from(self.fetch8()? & 7);
                self.xmm[r] = (a & !(0xFFFF << shift)) | (u128::from(v & 0xFFFF) << shift);
            }
            0xC5 => {
                let shift = 16 * u32::from(self.fetch8()? & 7);
                let v = (self.xmm[usize::from(i.rm)] >> shift) as u64 & 0xFFFF;
                self.set_reg(i.reg, 4, i.rex, v);
            }
            0xD7 => {
                let v = self.xmm[usize::from(i.rm)];
                let mut out = 0;
                for n in 0..16 {
                    out |= ((v >> (8 * n + 7)) as u64 & 1) << n;
                }
                self.set_reg(i.reg, 4, i.rex, out);
            }
            _ => {
                // El resto son operaciones enteras de registro completo.
                let b = self.xmm_rm(i, 16)?;
                let ones = |yes: bool| if yes { u64::MAX } else { 0 };
                let count = b as u64;
                self.xmm[r] = match op {
                    0x60..=0x62 => unpack(a, b, 1 << (op - 0x60), false),
                    0x68..=0x6A => unpack(a, b, 1 << (op - 0x68), true),
                    0x6C => unpack(a, b, 8, false),
                    0x6D => unpack(a, b, 8, true),
                    0x63 => pack(a, b, 2, false),
                    0x67 => pack(a, b, 2, true),
                    0x6B => pack(a, b, 4, false),
                    0x64..=0x66 => {
                        let n = 1 << (op - 0x64);
                        lanes(a, b, n, |x, y| ones(signed(x, n) > signed(y, n)))
                    }
                    0x74..=0x76 => lanes(a, b, 1 << (op - 0x74), |x, y| ones(x == y)),
                    0xD1..=0xD3 => shift_lanes(a, count, 2 << (op - 0xD1), 0),
                    0xE1 | 0xE2 => shift_lanes(a, count, 2 << (op - 0xE1), 1),
                    0xF1..=0xF3 => shift_lanes(a, count, 2 << (op - 0xF1), 2),
                    0xD4 => lanes(a, b, 8, u64::wrapping_add),
                    0xD5 => lanes(a, b, 2, u64::wrapping_mul),
                    0xD8 | 0xD9 => {
                        let n = u32::from(op - 0xD7);
                        lanes(a, b, n, |x, y| x.saturating_sub(y))
                    }
                    0xDC | 0xDD => {
                        let n = u32::from(op - 0xDB);
                        lanes(a, b, n, |x, y| saturate_unsigned((x + y) as i64, n))
                    }
                    0xE8 | 0xE9 => {
                        let n = u32::from(op - 0xE7);
                        lanes(a, b, n, |x, y| saturate_signed(signed(x, n) - signed(y, n), n))
                    }
                    0xEC | 0xED => {
                        let n = u32::from(op - 0xEB);
                        lanes(a, b, n, |x, y| saturate_signed(signed(x, n) + signed(y, n), n))
                    }
                    0xDA => lanes(a, b, 1, u64::min),
                    0xDE => lanes(a, b, 1, u64::max),
                    0xEA => lanes(a, b, 2, |x, y| signed(x, 2).min(signed(y, 2)) as u64),
                    0xEE => lanes(a, b, 2, |x, y| signed(x, 2).max(signed(y, 2)) as u64),
                    0xDB => a & b,
                    0xDF => !a & b,
                    0xEB => a | b,
                    0xEF => a ^ b,
                    0xE0 => lanes(a, b, 1, |x, y| (x + y + 1) >> 1),
                    0xE3 => lanes(a, b, 2, |x, y| (x + y + 1) >> 1),
                    0xE4 => lanes(a, b, 2, |x, y| (x * y) >> 16),
                    0xE5 => lanes(a, b, 2, |x, y| ((signed(x, 2) * signed(y, 2)) >> 16) as u64),
                    0xF4 => lanes(a, b, 8, |x, y| (x & 0xFFFF_FFFF) * (y & 0xFFFF_FFFF)),
                    0xF5 => lanes(a, b, 4, |x, y| {
                        let word = |v: u64, n: u32| signed((v >> (16 * n)) & 0xFFFF, 2);
                        (word(x, 0) * word(y, 0) + word(x, 1) * word(y, 1)) as u64
                    }),
                    0xF6 => lanes(a, b, 8, |x, y| {
                        x.to_le_bytes().iter().zip(y.to_le_bytes()).map(|(&p, q)| u64::from(p.abs_diff(q))).sum()
                    }),
                    0xF8..=0xFB => lanes(a, b, 1 << (op - 0xF8), u64::wrapping_sub),
                    0xFC..=0xFE => lanes(a, b, 1 << (op - 0xFC), u64::wrapping_add),
                    _ => return Err(Fault::ud()),
                };
            }
        }
        Ok(true)
    }
}
