//! Descompresión del kernel en el anfitrión.
//!
//! Un bzImage lleva dentro el kernel (ELF) comprimido y se descomprime a sí mismo al arrancar. En
//! la CPU emulada eso son muchos segundos, así que se hace antes y se entra directamente en él.
//! Solo sirve sin KASLR: el kernel queda en las direcciones para las que se enlazó.

use capsule_core::types::GuestAddress;
use capsule_memory::GuestMemory;
use std::io::Read;

/// Tope de lo descomprimido, por si el fichero está dañado.
const MAX_KERNEL: u64 = 512 << 20;

fn le(bytes: &[u8], at: usize, size: usize) -> Option<u64> {
    let mut value = [0u8; 8];
    value[..size].copy_from_slice(bytes.get(at..at.checked_add(size)?)?);
    Some(u64::from_le_bytes(value))
}

/// El kernel ELF de un bzImage, si va comprimido con gzip.
fn inflate(bzimage: &[u8]) -> Option<Vec<u8>> {
    let setup = (usize::from(*bzimage.get(0x1F1)?) + 1) * 512;
    let start = setup.checked_add(le(bzimage, 0x248, 4)? as usize)?;
    let payload = bzimage.get(start..start.checked_add(le(bzimage, 0x24C, 4)? as usize)?)?;
    if !payload.starts_with(&[0x1F, 0x8B]) {
        return None;
    }
    let mut elf = Vec::new();
    flate2::read::GzDecoder::new(payload).take(MAX_KERNEL).read_to_end(&mut elf).ok()?;
    Some(elf)
}

/// Copia los segmentos de un ELF64 a sus direcciones físicas y devuelve su punto de entrada.
/// No escribe nada si algún segmento no cabe por debajo de `limit`.
fn load_elf(mem: &mut GuestMemory, elf: &[u8], limit: u64) -> Option<u64> {
    const PT_LOAD: u64 = 1;
    if !elf.starts_with(b"\x7fELF\x02\x01") {
        return None;
    }
    let (entry, table) = (le(elf, 0x18, 8)?, le(elf, 0x20, 8)? as usize);
    let (size, count) = (le(elf, 0x36, 2)? as usize, le(elf, 0x38, 2)? as usize);
    let mut segments = Vec::new();
    for i in 0..count {
        let header = table.checked_add(i * size)?;
        if le(elf, header, 4)? != PT_LOAD {
            continue;
        }
        let offset = le(elf, header + 8, 8)? as usize;
        let address = le(elf, header + 24, 8)?;
        let in_file = le(elf, header + 32, 8)? as usize;
        let in_memory = le(elf, header + 40, 8)?;
        let data = elf.get(offset..offset.checked_add(in_file)?)?;
        let end = address.checked_add(in_memory)?;
        if address < 0x10_0000 || end > limit || (in_file as u64) > in_memory {
            return None;
        }
        segments.push((address, data, in_memory as usize));
    }
    for (address, data, in_memory) in segments {
        mem.write_bytes(GuestAddress::new(address), data).ok()?;
        let zeros = vec![0u8; in_memory - data.len()];
        mem.write_bytes(GuestAddress::new(address + data.len() as u64), &zeros).ok()?;
    }
    Some(entry)
}

/// Descomprime el kernel en la memoria del guest, por debajo de `limit`. Devuelve su punto de
/// entrada de 64 bits, o `None` si hay que dejar que se descomprima él.
pub fn unpack_kernel(mem: &mut GuestMemory, bzimage: &[u8], limit: u64) -> Option<u64> {
    load_elf(mem, &inflate(bzimage)?, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_the_segments_of_a_compressed_kernel() {
        let mut elf = vec![0u8; 0x100];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[0x18..0x20].copy_from_slice(&0x10_0000u64.to_le_bytes());
        elf[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        elf[0x36] = 56;
        elf[0x38] = 1;
        // PT_LOAD: 4 bytes del fichero (en 0x80) que ocupan 8 en memoria.
        elf[0x40] = 1;
        for (at, value) in [(8, 0x80u64), (24, 0x10_0000), (32, 4), (40, 8)] {
            elf[0x40 + at..0x48 + at].copy_from_slice(&value.to_le_bytes());
        }
        elf[0x80..0x84].copy_from_slice(b"code");

        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        std::io::Write::write_all(&mut gzip, &elf).unwrap();
        let payload = gzip.finish().unwrap();
        let mut bzimage = vec![0u8; 1024];
        bzimage[0x1F1] = 1;
        bzimage[0x24C..0x250].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        bzimage.extend(payload);

        let mut mem = GuestMemory::new(2 << 20).unwrap();
        mem.write_bytes(GuestAddress::new(0x10_0000), &[0xFF; 8]).unwrap();
        assert_eq!(unpack_kernel(&mut mem, &bzimage, 2 << 20), Some(0x10_0000));
        let mut loaded = [0u8; 8];
        mem.read_bytes(GuestAddress::new(0x10_0000), &mut loaded).unwrap();
        assert_eq!(&loaded, b"code\0\0\0\0");
        assert_eq!(unpack_kernel(&mut mem, &bzimage, 0x10_0000), None);
    }
}
