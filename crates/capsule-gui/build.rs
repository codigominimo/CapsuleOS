//! Incrusta el icono en `capsule.exe` (y por tanto en las cápsulas, que son copias suyas).
//!
//! Escribe a mano un fichero de recursos `.res`, que el enlazador de MSVC admite directamente.

use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

/// Añade un recurso identificado por números: cabecera, datos y relleno hasta 4 bytes.
fn resource(res: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes()); // tamaño de la cabecera
    for value in [0xFFFF, kind, 0xFFFF, id] {
        res.extend(value.to_le_bytes());
    }
    res.extend(0u32.to_le_bytes()); // versión de datos
    res.extend(0x1030u16.to_le_bytes()); // MOVEABLE | PURE | DISCARDABLE
    res.extend(0x0409u16.to_le_bytes()); // idioma
    res.extend([0; 8]); // versión y características
    res.extend(data);
    res.resize(res.len().next_multiple_of(4), 0);
}

fn main() {
    println!("cargo:rerun-if-changed=assets/capsule.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let ico = std::fs::read("assets/capsule.ico").expect("falta assets/capsule.ico");
    let u16_at = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]);

    // Un `.res` empieza con un recurso vacío que lo identifica como de 32 bits.
    let mut res = vec![0, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0];
    res.resize(32, 0);
    // El grupo repite el directorio del .ico, cambiando la posición de cada imagen por su id.
    let count = u16_at(4);
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let entry = 6 + usize::from(i) * 16;
        let (size, offset) = (u32_at(entry + 8) as usize, u32_at(entry + 12) as usize);
        resource(&mut res, RT_ICON, i + 1, &ico[offset..offset + size]);
        group.extend(&ico[entry..entry + 12]);
        group.extend((i + 1).to_le_bytes());
    }
    resource(&mut res, RT_GROUP_ICON, 1, &group);

    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("icon.res");
    std::fs::write(&out, res).expect("no se pudo escribir icon.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}
