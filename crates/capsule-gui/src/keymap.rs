//! Lleva al guest la distribución de teclado de Windows.
//!
//! La ventana entrega scancodes, así que es Linux quien decide qué carácter es cada tecla. Aquí se
//! pregunta a Windows por cada una y se anotan las que difieren de la distribución de EE. UU. El
//! guest parchea con ellas su mapa (`dumpkmap`, cambios, `loadkmap`).

use std::fmt::Write;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MapVirtualKeyExW, ToUnicodeEx, MAPVK_VSC_TO_VK_EX, VK_CONTROL, VK_MENU,
    VK_SHIFT,
};

/// Teclas con carácter: el scancode del juego 1 coincide con el código de tecla de Linux.
const US: [(u8, &str, &str); 5] = [
    (0x02, "1234567890-=", "!@#$%^&*()_+"),
    (0x10, "qwertyuiop[]", "QWERTYUIOP{}"),
    (0x1E, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
    (0x2B, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    (0x56, "<", ">"),
];

// Tablas del mapa de Linux, y su posición dentro de lo que escribe `dumpkmap`.
const PLAIN: usize = 0;
const SHIFT: usize = 1;
const ALTGR: usize = 2;
const CTRL: usize = 3; // tabla 4: `dumpkmap` omite la 3

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Char(char),
    Dead(char),
}

/// Valor de 16 bits de una entrada del mapa de teclado de Linux.
fn linux_value(key: Key) -> Option<u16> {
    match key {
        // Teclas muertas: grave, aguda, circunflejo, virgulilla y diéresis.
        Key::Dead(c) => ['`', '´', '^', '~', '¨']
            .iter()
            .position(|&d| d == c)
            .map(|i| 0x0400 + i as u16),
        Key::Char(c) => {
            let code = u16::try_from(u32::from(c)).ok()?;
            Some(match code {
                // Las letras llevan otro tipo para que les afecte Bloq Mayús.
                0..=0xFF if c.is_alphabetic() => 0x0B00 | code,
                0..=0xFF => code,
                // Fuera de Latin-1, el kernel espera el código Unicode con 0xF000 invertido.
                _ => code ^ 0xF000,
            })
        }
    }
}

/// Una línea por entrada: posición en el fichero de `dumpkmap` y sus dos bytes en octal.
fn patch_line(out: &mut String, table: usize, code: u8, value: u16) {
    let offset = 7 + 256 + table * 256 + usize::from(code) * 2;
    let [low, high] = value.to_le_bytes();
    let _ = writeln!(out, "{offset} {low:o} {high:o}");
}

fn host_key(layout: *mut core::ffi::c_void, scancode: u8, table: usize) -> Option<Key> {
    // SAFETY: las funciones solo leen `state` y escriben en `buf`, ambos con el tamaño que piden.
    unsafe {
        let vk = MapVirtualKeyExW(u32::from(scancode), MAPVK_VSC_TO_VK_EX, layout);
        if vk == 0 {
            return None;
        }
        let mut state = [0u8; 256];
        if table == SHIFT {
            state[usize::from(VK_SHIFT)] = 0x80;
        }
        if table == ALTGR {
            state[usize::from(VK_CONTROL)] = 0x80;
            state[usize::from(VK_MENU)] = 0x80;
        }
        let mut buf = [0u16; 8];
        // El bit 2 evita que la consulta altere el estado de las teclas muertas.
        let n = ToUnicodeEx(vk, u32::from(scancode), state.as_ptr(), buf.as_mut_ptr(), 8, 4, layout);
        let c = char::from_u32(u32::from(buf[0])).filter(|c| !c.is_control())?;
        match n {
            1 => Some(Key::Char(c)),
            n if n < 0 => Some(Key::Dead(c)),
            _ => None,
        }
    }
}

/// Cambios respecto a la distribución de EE. UU. para la distribución activa en Windows.
pub fn host_patch() -> String {
    // SAFETY: sin argumentos con punteros.
    let layout = unsafe { GetKeyboardLayout(0) };
    let mut out = String::new();
    for (first, plain, shifted) in US {
        for (i, (us_plain, us_shift)) in plain.chars().zip(shifted.chars()).enumerate() {
            let code = first + i as u8;
            for (table, us) in [(PLAIN, Some(us_plain)), (SHIFT, Some(us_shift)), (ALTGR, None)] {
                let Some(key) = host_key(layout, code, table) else { continue };
                if Some(key) == us.map(Key::Char) {
                    continue;
                }
                let Some(value) = linux_value(key) else { continue };
                patch_line(&mut out, table, code, value);
                // Ctrl+letra sigue a la letra (importa en AZERTY y similares).
                if let (PLAIN, Key::Char(c @ 'a'..='z')) = (table, key) {
                    patch_line(&mut out, CTRL, code, c as u16 & 0x1F);
                }
            }
        }
    }
    out
}

/// Letras que se escriben con cada tecla muerta, como parejas letra base y resultado.
const ACCENTS: [(char, &str); 5] = [
    ('´', "aáeéiíoóuúyýAÁEÉIÍOÓUÚYÝ"),
    ('`', "aàeèiìoòuùAÀEÈIÌOÒUÙ"),
    ('^', "aâeêiîoôuûAÂEÊIÎOÔUÛ"),
    ('¨', "aäeëiïoöuüyÿAÄEËIÏOÖUÜ"),
    ('~', "aãnñoõAÃNÑOÕ"),
];

/// Pulsar y soltar una tecla, con Shift o AltGr según la tabla.
fn stroke(code: u8, table: usize) -> Vec<u8> {
    let (down, up): (&[u8], &[u8]) = match table {
        SHIFT => (&[0x2A], &[0xAA]),
        ALTGR => (&[0xE0, 0x38], &[0xE0, 0xB8]),
        _ => (&[], &[]),
    };
    [down, &[code, code | 0x80], up].concat()
}

/// Pulsaciones que escriben `text` en el guest; lo que el teclado no puede escribir se omite.
pub fn strokes(text: &str) -> Vec<Vec<u8>> {
    // SAFETY: sin argumentos con punteros.
    let layout = unsafe { GetKeyboardLayout(0) };
    let mut keys = vec![
        (Key::Char(' '), stroke(0x39, PLAIN)),
        (Key::Char('\n'), stroke(0x1C, PLAIN)),
        (Key::Char('\t'), stroke(0x0F, PLAIN)),
    ];
    for (first, plain, _) in US {
        for code in (first..).take(plain.len()) {
            for table in [PLAIN, SHIFT, ALTGR] {
                if let Some(key) = host_key(layout, code, table) {
                    keys.push((key, stroke(code, table)));
                }
            }
        }
    }
    let find = |key: Key| keys.iter().find(|(k, _)| *k == key).map(|(_, s)| s.clone());
    let mut out = Vec::new();
    for c in text.chars() {
        if let Some(s) = find(Key::Char(c)) {
            out.push(s);
            continue;
        }
        let composed = ACCENTS.iter().find_map(|&(dead, pairs)| {
            let pairs: Vec<char> = pairs.chars().collect();
            let pair = pairs.chunks(2).find(|p| p[1] == c)?;
            Some((find(Key::Dead(dead))?, find(Key::Char(pair[0]))?))
        });
        if let Some((dead, base)) = composed {
            out.extend([dead, base]);
        }
    }
    out
}

/// Añade `data` como fichero `name` al initramfs: el kernel admite varios cpio concatenados.
pub fn append_file(initrd: &mut Vec<u8>, name: &str, data: &[u8]) {
    let pad = |v: &mut Vec<u8>| v.resize(v.len().next_multiple_of(4), 0);
    pad(initrd);
    for (name, mode, data) in [(name, 0o100_644, data), ("TRAILER!!!", 0, &[][..])] {
        // Cabecera "newc": número de inodo, modo, uid, gid, enlaces, fecha, tamaño,
        // cuatro números de dispositivo, longitud del nombre y suma de control.
        let fields = [1, mode, 0, 0, 1, 0, data.len(), 0, 0, 0, 0, name.len() + 1, 0];
        initrd.extend_from_slice(b"070701");
        for field in fields {
            initrd.extend_from_slice(format!("{field:08x}").as_bytes());
        }
        initrd.extend_from_slice(name.as_bytes());
        initrd.push(0);
        pad(initrd);
        initrd.extend_from_slice(data);
        pad(initrd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_follow_the_linux_keymap_encoding() {
        assert_eq!(linux_value(Key::Char('ñ')), Some(0x0BF1));
        assert_eq!(linux_value(Key::Char('@')), Some(0x0040));
        assert_eq!(linux_value(Key::Char('€')), Some(0xD0AC));
        assert_eq!(linux_value(Key::Dead('´')), Some(0x0401));
    }

    #[test]
    fn appended_archive_is_aligned() {
        let mut initrd = vec![1, 2, 3];
        append_file(&mut initrd, "keymap", b"abc");
        assert_eq!(&initrd[4..10], b"070701");
        assert_eq!(initrd.len() % 4, 0);
    }
}
