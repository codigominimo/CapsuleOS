//! TCP en modo usuario: termina la conexión del guest y la reenvía por un socket del host.
//!
//! El enlace virtual no pierde ni reordena tramas, así que basta con aceptar los datos en
//! orden y retransmitir si el guest descarta algo.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

const MSS: usize = 1460;
const WINDOW: usize = 0xFFFF;
const MAX_CONNECTIONS: usize = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RETRANSMIT: Duration = Duration::from_millis(500);

/// (puerto del guest, dirección de destino, puerto de destino)
type Key = (u16, Ipv4Addr, u16);

/// Segmento TCP listo para meter en un paquete IPv4 con origen `src`.
pub(crate) struct Segment {
    pub src: Ipv4Addr,
    pub bytes: Vec<u8>,
}

enum Link {
    Connecting(Receiver<std::io::Result<TcpStream>>),
    /// En `Arc` para usar el socket mientras se modifica el resto de la conexion.
    Open(Arc<TcpStream>),
}

struct Connection {
    link: Link,
    /// Siguiente byte que se espera del guest.
    rcv_next: u32,
    /// Primer byte enviado al guest y sin confirmar.
    snd_una: u32,
    unacked: VecDeque<u8>,
    guest_window: usize,
    to_host: Vec<u8>,
    guest_fin: bool,
    write_closed: bool,
    host_eof: bool,
    fin_sent: bool,
    fin_acked: bool,
    last_progress: Instant,
}

impl Connection {
    fn snd_next(&self) -> u32 {
        self.snd_una
            .wrapping_add(self.unacked.len() as u32)
            .wrapping_add(u32::from(self.fin_sent && !self.fin_acked))
    }

    fn window(&self) -> u16 {
        WINDOW.saturating_sub(self.to_host.len()) as u16
    }
}

#[derive(Default)]
pub(crate) struct TcpNat {
    connections: HashMap<Key, Connection>,
}

impl std::fmt::Debug for TcpNat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TcpNat({} conexiones)", self.connections.len())
    }
}

fn segment(guest: Ipv4Addr, key: Key, seq: u32, ack: u32, flags: u8, window: u16, data: &[u8]) -> Segment {
    let (guest_port, remote, remote_port) = key;
    // El SYN anuncia el tamaño máximo de segmento (opción 2).
    let options: &[u8] = if flags & SYN != 0 { &[2, 4, 0x05, 0xB4] } else { &[] };
    let header = 20 + options.len();
    let mut b = Vec::with_capacity(header + data.len());
    b.extend_from_slice(&remote_port.to_be_bytes());
    b.extend_from_slice(&guest_port.to_be_bytes());
    b.extend_from_slice(&seq.to_be_bytes());
    b.extend_from_slice(&ack.to_be_bytes());
    b.push(((header / 4) as u8) << 4);
    b.push(flags);
    b.extend_from_slice(&window.to_be_bytes());
    b.extend_from_slice(&[0; 4]); // suma de control y puntero urgente
    b.extend_from_slice(options);
    b.extend_from_slice(data);
    let sum = checksum(remote, guest, &b);
    b[16..18].copy_from_slice(&sum.to_be_bytes());
    Segment { src: remote, bytes: b }
}

/// Suma de control TCP, incluida la pseudocabecera IPv4.
fn checksum(src: Ipv4Addr, dst: Ipv4Addr, tcp: &[u8]) -> u16 {
    let mut sum: u32 = 6 + tcp.len() as u32;
    let addresses = [src.octets(), dst.octets()].concat();
    for chunk in addresses.chunks(2).chain(tcp.chunks(2)) {
        sum += u32::from(u16::from_be_bytes([chunk[0], *chunk.get(1).unwrap_or(&0)]));
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

impl TcpNat {
    /// Procesa un segmento del guest. `allowed` indica si se puede abrir ese destino.
    pub fn from_guest(&mut self, guest: Ipv4Addr, dst: Ipv4Addr, tcp: &[u8], allowed: bool, out: &mut Vec<Segment>) {
        if tcp.len() < 20 {
            return;
        }
        let word = |i: usize| u32::from_be_bytes([tcp[i], tcp[i + 1], tcp[i + 2], tcp[i + 3]]);
        let key = (u16::from_be_bytes([tcp[0], tcp[1]]), dst, u16::from_be_bytes([tcp[2], tcp[3]]));
        let (seq, ack, flags) = (word(4), word(8), tcp[13]);
        let window = usize::from(u16::from_be_bytes([tcp[14], tcp[15]]));
        let offset = usize::from(tcp[12] >> 4) * 4;
        if offset < 20 || offset > tcp.len() {
            return;
        }
        let data = &tcp[offset..];

        if flags & RST != 0 {
            self.connections.remove(&key);
            return;
        }
        if flags & SYN != 0 {
            if self.connections.contains_key(&key) {
                return; // SYN repetido mientras se conecta
            }
            if !allowed || self.connections.len() >= MAX_CONNECTIONS {
                out.push(segment(guest, key, 0, seq.wrapping_add(1), RST | ACK, 0, &[]));
                return;
            }
            let (tx, rx) = channel();
            let address = SocketAddr::V4(SocketAddrV4::new(dst, key.2));
            std::thread::spawn(move || {
                let _ = tx.send(TcpStream::connect_timeout(&address, CONNECT_TIMEOUT));
            });
            self.connections.insert(
                key,
                Connection {
                    link: Link::Connecting(rx),
                    rcv_next: seq.wrapping_add(1),
                    snd_una: seq.wrapping_mul(31).wrapping_add(0x1000),
                    unacked: VecDeque::new(),
                    guest_window: window,
                    to_host: Vec::new(),
                    guest_fin: false,
                    write_closed: false,
                    host_eof: false,
                    fin_sent: false,
                    fin_acked: false,
                    last_progress: Instant::now(),
                },
            );
            return;
        }

        let Some(c) = self.connections.get_mut(&key) else {
            out.push(segment(guest, key, ack, 0, RST, 0, &[]));
            return;
        };
        if flags & ACK != 0 {
            let acked = ack.wrapping_sub(c.snd_una) as usize;
            let outstanding = c.snd_next().wrapping_sub(c.snd_una) as usize;
            if acked > 0 && acked <= outstanding {
                let bytes = acked.min(c.unacked.len());
                c.unacked.drain(..bytes);
                c.snd_una = c.snd_una.wrapping_add(bytes as u32);
                if acked > bytes {
                    c.fin_acked = true;
                    c.snd_una = c.snd_una.wrapping_add(1);
                }
                c.last_progress = Instant::now();
            }
            c.guest_window = window;
        }

        let fin = flags & FIN != 0;
        if !data.is_empty() || fin {
            if seq == c.rcv_next && !c.guest_fin && data.len() <= usize::from(c.window()) {
                c.to_host.extend_from_slice(data);
                c.rcv_next = c.rcv_next.wrapping_add(data.len() as u32);
                if fin {
                    c.guest_fin = true;
                    c.rcv_next = c.rcv_next.wrapping_add(1);
                }
            }
            out.push(segment(guest, key, c.snd_next(), c.rcv_next, ACK, c.window(), &[]));
        }
    }

    /// Avanza las conexiones: completa las pendientes y mueve datos en ambos sentidos.
    /// `room` limita cuántos segmentos de datos se generan.
    pub fn pump(&mut self, guest: Ipv4Addr, mut room: usize, out: &mut Vec<Segment>) {
        self.connections.retain(|&key, c| {
            if let Link::Connecting(rx) = &c.link {
                match rx.try_recv() {
                    Ok(Ok(stream)) if stream.set_nonblocking(true).is_ok() => {
                        c.link = Link::Open(Arc::new(stream));
                        out.push(segment(guest, key, c.snd_una, c.rcv_next, SYN | ACK, c.window(), &[]));
                        // El SYN consume un número de secuencia.
                        c.snd_una = c.snd_una.wrapping_add(1);
                        c.last_progress = Instant::now();
                    }
                    Err(TryRecvError::Empty) => return true,
                    _ => {
                        out.push(segment(guest, key, 0, c.rcv_next, RST | ACK, 0, &[]));
                        return false;
                    }
                }
            }
            let Link::Open(shared) = &c.link else { return true };
            let shared = Arc::clone(shared);
            let mut stream: &TcpStream = &shared;

            if !c.to_host.is_empty() {
                match stream.write(&c.to_host) {
                    Ok(n) => {
                        let was_full = c.window() < MSS as u16;
                        c.to_host.drain(..n);
                        if was_full && n > 0 {
                            out.push(segment(guest, key, c.snd_next(), c.rcv_next, ACK, c.window(), &[]));
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => {
                        out.push(segment(guest, key, c.snd_next(), c.rcv_next, RST | ACK, 0, &[]));
                        return false;
                    }
                }
            }
            if c.guest_fin && c.to_host.is_empty() && !c.write_closed {
                let _ = stream.shutdown(Shutdown::Write);
                c.write_closed = true;
            }

            while room > 0 && !c.host_eof && c.unacked.len() < c.guest_window {
                let mut buf = [0u8; MSS];
                let limit = MSS.min(c.guest_window - c.unacked.len());
                match stream.read(&mut buf[..limit]) {
                    Ok(0) => c.host_eof = true,
                    Ok(n) => {
                        if c.unacked.is_empty() {
                            c.last_progress = Instant::now();
                        }
                        out.push(segment(guest, key, c.snd_next(), c.rcv_next, ACK | PSH, c.window(), &buf[..n]));
                        c.unacked.extend(&buf[..n]);
                        room -= 1;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        out.push(segment(guest, key, c.snd_next(), c.rcv_next, RST | ACK, 0, &[]));
                        return false;
                    }
                }
            }
            if c.host_eof && !c.fin_sent {
                out.push(segment(guest, key, c.snd_next(), c.rcv_next, FIN | ACK, c.window(), &[]));
                c.fin_sent = true;
                c.last_progress = Instant::now();
            }

            let waiting = !c.unacked.is_empty() || (c.fin_sent && !c.fin_acked);
            if waiting && c.last_progress.elapsed() > RETRANSMIT {
                let first: Vec<u8> = c.unacked.iter().take(MSS).copied().collect();
                let flags = if first.is_empty() { FIN | ACK } else { ACK | PSH };
                out.push(segment(guest, key, c.snd_una, c.rcv_next, flags, c.window(), &first));
                c.last_progress = Instant::now();
            }
            !(c.guest_fin && c.write_closed && c.fin_acked)
        });
    }
}
