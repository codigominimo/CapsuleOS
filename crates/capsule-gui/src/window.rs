//! Ventana con la pantalla de la máquina: pinta el framebuffer del guest y le pasa el teclado.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_INSERT, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CF_UNICODETEXT: u32 = 13;

pub struct Screen {
    /// Píxeles XRGB de arriba abajo, que actualiza el hilo de la máquina.
    pub pixels: Arc<Mutex<Vec<u8>>>,
    /// Scancodes PS/2 (juego 1) pulsados en la ventana.
    pub keys: Receiver<Vec<u8>>,
    /// El usuario ha cerrado la ventana.
    pub closed: Arc<AtomicBool>,
}

struct State {
    width: i32,
    height: i32,
    pixels: Arc<Mutex<Vec<u8>>>,
    keys: Sender<Vec<u8>>,
    closed: Arc<AtomicBool>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static LEFT_CTRL: Cell<bool> = const { Cell::new(false) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Abre la ventana en su propio hilo; vive hasta que se cierra o termina el proceso.
pub fn open(title: &str, width: u16, height: u16) -> Screen {
    let pixels = Arc::new(Mutex::new(vec![0u8; usize::from(width) * usize::from(height) * 4]));
    let closed = Arc::new(AtomicBool::new(false));
    let (tx, keys) = std::sync::mpsc::channel();
    let state = State {
        width: i32::from(width),
        height: i32::from(height),
        pixels: pixels.clone(),
        keys: tx,
        closed: closed.clone(),
    };
    let title = wide(title);
    std::thread::spawn(move || run(title, state));
    Screen { pixels, keys, closed }
}

fn run(title: Vec<u16>, state: State) {
    let class = wide("CapsuleScreen");
    let (width, height) = (state.width, state.height);
    let closed = state.closed.clone();
    STATE.with(|s| *s.borrow_mut() = Some(state));
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            // El icono 1 lo incrusta build.rs.
            hIcon: LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as *const u16),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let mut rect = RECT { left: 0, top: 0, right: width, bottom: height };
        AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, 0);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            closed.store(true, Ordering::Relaxed);
            return;
        }
        SetTimer(hwnd, 1, 33, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
    closed.store(true, Ordering::Relaxed);
}

pub fn show_error(message: &str) {
    let (text, title) = (wide(message), wide("CapsuleOS"));
    // SAFETY: ambas cadenas terminan en cero y viven durante la llamada.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

fn is_paste(key: u16) -> bool {
    // SAFETY: solo consulta el estado del teclado de este hilo.
    let down = |vk: u16| unsafe { GetKeyState(i32::from(vk)) } < 0;
    down(VK_SHIFT) && ((key == u16::from(b'V') && down(VK_CONTROL)) || key == VK_INSERT)
}

fn clipboard_text(hwnd: HWND) -> String {
    // SAFETY: el texto del portapapeles termina en cero y es válido mientras esté abierto.
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return String::new();
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let mut text = String::new();
        if !handle.is_null() {
            let data = GlobalLock(handle) as *const u16;
            if !data.is_null() {
                let len = (0..).take_while(|&i| *data.add(i) != 0).count();
                text = String::from_utf16_lossy(std::slice::from_raw_parts(data, len));
                GlobalUnlock(handle);
            }
        }
        CloseClipboard();
        text
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_PAINT => {
            let mut paint: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut client: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut client);
            STATE.with(|s| {
                let s = s.borrow();
                let Some(s) = s.as_ref() else { return };
                let Ok(pixels) = s.pixels.lock() else { return };
                let mut info: BITMAPINFO = std::mem::zeroed();
                info.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: s.width,
                    biHeight: -s.height, // de arriba abajo
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                };
                StretchDIBits(
                    dc,
                    0,
                    0,
                    client.right,
                    client.bottom,
                    0,
                    0,
                    s.width,
                    s.height,
                    pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            });
            EndPaint(hwnd, &paint);
            0
        }
        // Ctrl+Mayús+V o Mayús+Insert pegan el portapapeles tecleándolo en el guest.
        WM_KEYDOWN | WM_SYSKEYDOWN if is_paste(wparam as u16) => {
            let text = clipboard_text(hwnd);
            STATE.with(|s| {
                if let Some(s) = s.borrow().as_ref() {
                    // Primero se sueltan Ctrl y Mayús, que el guest cree pulsadas.
                    let _ = s.keys.send(vec![0x9D, 0xAA, 0xB6, 0xE0, 0x9D]);
                    for stroke in crate::keymap::strokes(&text) {
                        let _ = s.keys.send(stroke);
                    }
                }
            });
            0
        }
        // El scancode que da Windows es el mismo juego 1 que entrega el i8042 del guest.
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let code = (lparam >> 16) as u8;
            let released = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
            let mut bytes = Vec::with_capacity(2);
            let extended = lparam & (1 << 24) != 0;
            // AltGr llega como un Ctrl izquierdo falso seguido de Alt derecho: se suelta ese Ctrl.
            if extended && code == 0x38 && !released && LEFT_CTRL.get() {
                bytes.push(0x9D);
            }
            if !extended && code == 0x1D {
                LEFT_CTRL.set(!released);
            }
            if extended {
                bytes.push(0xE0);
            }
            bytes.push(if released { code | 0x80 } else { code });
            STATE.with(|s| {
                if let Some(s) = s.borrow().as_ref() {
                    let _ = s.keys.send(bytes);
                }
            });
            0
        }
        WM_CLOSE => {
            let text = wide("Cerrar ahora es como desenchufar el equipo: puedes perder datos.\nPara apagar bien, escribe poweroff.\n\n¿Cerrar de todos modos?");
            let title = wide("CapsuleOS");
            if MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
