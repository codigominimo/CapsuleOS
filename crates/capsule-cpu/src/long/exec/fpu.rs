//! Unidad x87. Los registros se guardan como `f64`: suficiente para los programas
//! habituales, pero con menos precisión que los 80 bits del procesador.

use super::*;

const C0: u16 = 1 << 8;
const C2: u16 = 1 << 10;
const C3: u16 = 1 << 14;

#[derive(Default, Clone, Copy)]
pub(crate) struct Fpu {
    st: [f64; 8],
    top: u8,
    pub control: u16,
    status: u16,
    /// Un bit por registro físico ocupado.
    used: u8,
}

impl Fpu {
    pub(crate) fn new() -> Self {
        Self { control: 0x37F, ..Self::default() }
    }

    fn index(&self, i: u8) -> usize {
        usize::from((self.top + i) & 7)
    }

    fn get(&self, i: u8) -> f64 {
        self.st[self.index(i)]
    }

    fn set(&mut self, i: u8, value: f64) {
        let n = self.index(i);
        self.st[n] = value;
        self.used |= 1 << n;
    }

    fn push(&mut self, value: f64) {
        self.top = (self.top + 7) & 7;
        self.set(0, value);
    }

    fn pop(&mut self) {
        self.used &= !(1 << self.top);
        self.top = (self.top + 1) & 7;
    }

    fn status_word(&self) -> u16 {
        (self.status & !0x3800) | (u16::from(self.top) << 11)
    }

    fn round(&self, v: f64) -> f64 {
        match (self.control >> 10) & 3 {
            0 => v.round_ties_even(),
            1 => v.floor(),
            2 => v.ceil(),
            _ => v.trunc(),
        }
    }

    fn compare(&mut self, b: f64) {
        let flags = match self.get(0).partial_cmp(&b) {
            None => C0 | C2 | C3,
            Some(std::cmp::Ordering::Less) => C0,
            Some(std::cmp::Ordering::Equal) => C3,
            Some(std::cmp::Ordering::Greater) => 0,
        };
        self.status = (self.status & !(C0 | C2 | C3)) | flags;
    }
}

/// Operaciones 0, 1 y 4..7: suma, producto, resta, resta inversa, división e inversa.
fn arithmetic(kind: u8, a: f64, b: f64) -> f64 {
    match kind {
        0 => a + b,
        1 => a * b,
        4 => a - b,
        5 => b - a,
        6 => a / b,
        _ => b / a,
    }
}

fn from_extended(mantissa: u64, high: u16) -> f64 {
    let sign = if high & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from(high & 0x7FFF);
    if exponent == 0x7FFF {
        return if mantissa << 1 == 0 { sign * f64::INFINITY } else { f64::NAN };
    }
    // En dos pasos para no salirse del rango de `f64` por el camino.
    let power = exponent - 16383 - 63;
    let half = power / 2;
    sign * (mantissa as f64) * 2f64.powi(half) * 2f64.powi(power - half)
}

fn to_extended(value: f64) -> (u64, u16) {
    let bits = value.to_bits();
    let sign = ((bits >> 63) as u16) << 15;
    let exponent = ((bits >> 52) & 0x7FF) as i32;
    let fraction = bits & ((1 << 52) - 1);
    match exponent {
        0x7FF => (1 << 63 | fraction << 11, sign | 0x7FFF),
        0 if fraction == 0 => (0, sign),
        0 => {
            // Desnormalizado en 64 bits: normal en 80.
            let shift = fraction.leading_zeros();
            (fraction << shift, sign | (16383 - 1022 + 11 - shift as i32) as u16)
        }
        _ => ((1 << 63) | (fraction << 11), sign | (exponent - 1023 + 16383) as u16),
    }
}

impl LongCpu {
    fn load_extended(&mut self, at: u64) -> Exec<f64> {
        let mantissa = self.load(at, 8)?;
        let high = self.load(at.wrapping_add(8), 2)? as u16;
        Ok(from_extended(mantissa, high))
    }

    fn store_extended(&mut self, at: u64, value: f64) -> Exec<()> {
        let (mantissa, high) = to_extended(value);
        self.store(at, 8, mantissa)?;
        self.store(at.wrapping_add(8), 2, u64::from(high))
    }

    /// Parte x87 del área de FXSAVE.
    pub(super) fn fpu_save(&mut self, at: u64) -> Exec<()> {
        let fpu = self.fpu;
        self.store(at, 2, u64::from(fpu.control))?;
        self.store(at + 2, 2, u64::from(fpu.status_word()))?;
        self.store(at + 4, 1, u64::from(fpu.used))?;
        for n in 0..8u8 {
            self.store_extended(at + 32 + 16 * u64::from(n), fpu.get(n))?;
        }
        Ok(())
    }

    pub(super) fn fpu_restore(&mut self, at: u64) -> Exec<()> {
        let mut fpu = Fpu::new();
        fpu.control = self.load(at, 2)? as u16;
        fpu.status = self.load(at + 2, 2)? as u16;
        fpu.top = ((fpu.status >> 11) & 7) as u8;
        for n in 0..8u8 {
            let value = self.load_extended(at + 32 + 16 * u64::from(n))?;
            fpu.st[fpu.index(n)] = value;
        }
        fpu.used = self.load(at + 4, 1)? as u8;
        self.fpu = fpu;
        Ok(())
    }

    #[inline(never)]
    pub(super) fn x87(&mut self, i: &mut Insn, op: u8) -> Exec<()> {
        let start = self.rip;
        let byte = self.fetch8()?;
        if byte >= 0xC0 {
            self.x87_registers(op, byte, i.rex);
            return Ok(());
        }
        self.rip = start;
        self.modrm(i)?;
        let at = self.address(i);
        let k = i.reg & 7;
        match (op, k) {
            (0xD8 | 0xDA | 0xDC | 0xDE, _) => {
                let v = match op {
                    0xD8 => f64::from(f32::from_bits(self.load(at, 4)? as u32)),
                    0xDA => f64::from(self.load(at, 4)? as u32 as i32),
                    0xDC => f64::from_bits(self.load(at, 8)?),
                    _ => f64::from(self.load(at, 2)? as u16 as i16),
                };
                if k == 2 || k == 3 {
                    self.fpu.compare(v);
                    if k == 3 {
                        self.fpu.pop();
                    }
                } else {
                    let r = arithmetic(k, self.fpu.get(0), v);
                    self.fpu.set(0, r);
                }
            }
            (0xD9, 0) => {
                let v = f32::from_bits(self.load(at, 4)? as u32);
                self.fpu.push(v.into());
            }
            (0xD9, 2 | 3) => {
                let v = self.fpu.get(0) as f32;
                self.store(at, 4, u64::from(v.to_bits()))?;
                if k == 3 {
                    self.fpu.pop();
                }
            }
            (0xD9, 4) => {
                self.fpu.control = self.load(at, 2)? as u16;
                self.fpu.status = self.load(at + 4, 2)? as u16;
                self.fpu.top = ((self.fpu.status >> 11) & 7) as u8;
            }
            (0xD9, 5) => self.fpu.control = self.load(at, 2)? as u16,
            (0xD9, 6) => {
                for n in 0..7 {
                    self.store(at + 4 * n, 4, 0)?;
                }
                self.store(at, 2, u64::from(self.fpu.control))?;
                self.store(at + 4, 2, u64::from(self.fpu.status_word()))?;
            }
            (0xD9, 7) => self.store(at, 2, u64::from(self.fpu.control))?,
            (0xDB, 5) => {
                let v = self.load_extended(at)?;
                self.fpu.push(v);
            }
            (0xDB, 7) => {
                self.store_extended(at, self.fpu.get(0))?;
                self.fpu.pop();
            }
            (0xDD, 0) => {
                let v = f64::from_bits(self.load(at, 8)?);
                self.fpu.push(v);
            }
            (0xDD, 2 | 3) => {
                self.store(at, 8, self.fpu.get(0).to_bits())?;
                if k == 3 {
                    self.fpu.pop();
                }
            }
            (0xDD, 7) => self.store(at, 2, u64::from(self.fpu.status_word()))?,
            (0xDB, 0) | (0xDF, 0 | 5) => {
                let size: u8 = match (op, k) {
                    (0xDB, _) => 4,
                    (_, 0) => 2,
                    _ => 8,
                };
                let v = sext(self.load(at, size)?, size) as i64;
                self.fpu.push(v as f64);
            }
            (0xDB, 1..=3) | (0xDD, 1) | (0xDF, 1..=3 | 7) => {
                let size: u8 = match (op, k) {
                    (0xDB, _) => 4,
                    (0xDD, _) | (_, 7) => 8,
                    _ => 2,
                };
                let v = self.fpu.get(0);
                let v = if k == 1 { v.trunc() } else { self.fpu.round(v) };
                let limit = 2f64.powi(8 * i32::from(size) - 1);
                let n = if v >= -limit && v < limit { v as i64 as u64 } else { 1 << (8 * size - 1) };
                self.store(at, size, n)?;
                if k != 2 {
                    self.fpu.pop();
                }
            }
            _ => return Err(Fault::ud()),
        }
        Ok(())
    }

    /// Formas entre registros (ModRM >= 0xC0).
    fn x87_registers(&mut self, op: u8, byte: u8, rex: u8) {
        let n = byte & 7;
        let k = (byte >> 3) & 7;
        let (st0, sti) = (self.fpu.get(0), self.fpu.get(n));
        match (op, byte) {
            (0xD8, _) if k == 2 || k == 3 => {
                self.fpu.compare(sti);
                if k == 3 {
                    self.fpu.pop();
                }
            }
            (0xD8, _) => self.fpu.set(0, arithmetic(k, st0, sti)),
            (0xDC | 0xDE, _) if k != 2 && k != 3 => {
                // Con destino ST(i) las restas y divisiones se codifican al revés.
                let kind = if k >= 4 { k ^ 1 } else { k };
                self.fpu.set(n, arithmetic(kind, sti, st0));
                if op == 0xDE {
                    self.fpu.pop();
                }
            }
            (0xD9, 0xC0..=0xC7) => self.fpu.push(sti),
            (0xD9, 0xC8..=0xCF) => {
                self.fpu.set(0, sti);
                self.fpu.set(n, st0);
            }
            (0xD9, 0xE0) => self.fpu.set(0, -st0),
            (0xD9, 0xE1) => self.fpu.set(0, st0.abs()),
            (0xD9, 0xE4) => self.fpu.compare(0.0),
            (0xD9, 0xE5) => {
                let class = if self.fpu.used & (1 << self.fpu.top) == 0 {
                    C3 | C0
                } else if st0.is_nan() {
                    C0
                } else if st0.is_infinite() {
                    C2 | C0
                } else if st0 == 0.0 {
                    C3
                } else {
                    C2
                };
                let sign = u16::from(st0.is_sign_negative()) << 9;
                self.fpu.status = (self.fpu.status & !(C0 | C2 | C3 | 1 << 9)) | class | sign;
            }
            (0xD9, 0xE8..=0xEE) => {
                use std::f64::consts::*;
                let constants = [1.0, LOG2_10, LOG2_E, PI, LOG10_2, LN_2, 0.0];
                self.fpu.push(constants[usize::from(byte - 0xE8)]);
            }
            (0xD9, 0xF0) => self.fpu.set(0, st0.exp2() - 1.0),
            (0xD9, 0xF1) => {
                self.fpu.set(1, self.fpu.get(1) * st0.log2());
                self.fpu.pop();
            }
            (0xD9, 0xF2) => {
                self.fpu.set(0, st0.tan());
                self.fpu.push(1.0);
            }
            (0xD9, 0xF3) => {
                self.fpu.set(1, self.fpu.get(1).atan2(st0));
                self.fpu.pop();
            }
            (0xD9, 0xF4) => {
                let exponent = st0.abs().log2().floor();
                self.fpu.set(0, exponent);
                self.fpu.push(st0 / exponent.exp2());
            }
            (0xD9, 0xF5 | 0xF8) => {
                let st1 = self.fpu.get(1);
                let q = st0 / st1;
                let q = if byte == 0xF8 { q.trunc() } else { q.round_ties_even() };
                self.fpu.set(0, st0 - q * st1);
                self.fpu.status &= !C2;
            }
            (0xD9, 0xF6) => self.fpu.top = (self.fpu.top + 7) & 7,
            (0xD9, 0xF7) => self.fpu.top = (self.fpu.top + 1) & 7,
            (0xD9, 0xF9) => {
                self.fpu.set(1, self.fpu.get(1) * (st0 + 1.0).log2());
                self.fpu.pop();
            }
            (0xD9, 0xFA) => self.fpu.set(0, st0.sqrt()),
            (0xD9, 0xFB) => {
                self.fpu.set(0, st0.sin());
                self.fpu.push(st0.cos());
                self.fpu.status &= !C2;
            }
            (0xD9, 0xFC) => {
                let v = self.fpu.round(st0);
                self.fpu.set(0, v);
            }
            (0xD9, 0xFD) => {
                let power = self.fpu.get(1).trunc();
                self.fpu.set(0, st0 * power.exp2());
            }
            (0xD9, 0xFE) => self.fpu.set(0, st0.sin()),
            (0xD9, 0xFF) => self.fpu.set(0, st0.cos()),
            // FCMOVcc: B, E, BE y U en DA; sus negaciones en DB.
            (0xDA | 0xDB, 0xC0..=0xDF) => {
                let flags = [CF, ZF, CF | ZF, PF][usize::from(k)];
                if (self.rflags & flags != 0) == (op == 0xDA) {
                    self.fpu.set(0, sti);
                }
            }
            (0xDA, 0xE9) | (0xDE, 0xD9) => {
                self.fpu.compare(self.fpu.get(1));
                self.fpu.pop();
                self.fpu.pop();
            }
            (0xDB, 0xE2) => self.fpu.status &= 0x7F00,
            (0xDB, 0xE3) => self.fpu = Fpu::new(),
            // FCOMI y FUCOMI: el resultado va a RFLAGS.
            (0xDB | 0xDF, 0xE8..=0xF7) => {
                let f = match st0.partial_cmp(&sti) {
                    None => ZF | PF | CF,
                    Some(std::cmp::Ordering::Less) => CF,
                    Some(std::cmp::Ordering::Equal) => ZF,
                    Some(std::cmp::Ordering::Greater) => 0,
                };
                self.set_flags(CF | PF | ZF | OF | SF | AF, f);
                if op == 0xDF {
                    self.fpu.pop();
                }
            }
            (0xDD, 0xC0..=0xC7) => self.fpu.used &= !(1 << self.fpu.index(n)),
            (0xDD, 0xD0..=0xDF) => {
                self.fpu.set(n, st0);
                if byte >= 0xD8 {
                    self.fpu.pop();
                }
            }
            (0xDD, 0xE0..=0xEF) => {
                self.fpu.compare(sti);
                if byte >= 0xE8 {
                    self.fpu.pop();
                }
            }
            (0xDF, 0xE0) => {
                let status = u64::from(self.fpu.status_word());
                self.set_reg(0, 2, rex, status);
            }
            _ => {}
        }
    }
}
