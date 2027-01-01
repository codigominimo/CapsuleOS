//! # capsule-devices
//!
//! Emulación de dispositivos periféricos y buses de la plataforma de PC
//! (UART 16550, ATA/IDE PIO, PIC 8259, PIT 8254, RTC/CMOS, bus PCI, virtio-net, VGA/Bochs VBE).

pub mod apic;
pub mod hpet;
pub mod ide;
pub mod pci;
pub mod pic;
pub mod platform;
pub mod ps2;
pub mod uart16550;
pub mod vga;
pub mod virtio_blk;
pub mod virtio_net;

pub use apic::{IoApic, LocalApic};
pub use hpet::Hpet;
pub use ide::{
    IdeController, PRIMARY_CTRL, PRIMARY_IO_BASE, PRIMARY_IO_END, SECONDARY_CTRL, SECONDARY_IO_BASE,
    SECONDARY_IO_END,
};
pub use pci::{PciBus, PciDevice, PCI_CONFIG_ADDRESS, PCI_CONFIG_DATA};
pub use pic::Pic8259;
pub use platform::{Pit8254, RtcCmos};
pub use ps2::{I8042Ps2Controller, PS2_DATA_PORT, PS2_STATUS_PORT};
pub use uart16550::{Uart16550, COM1_BASE};
pub use vga::{BochsVbe, VBE_DISPI_IOPORT_DATA, VBE_DISPI_IOPORT_INDEX, VBE_DISPI_LFB_PHYSICAL_ADDRESS};
pub use virtio_blk::{PciHostBridge, VirtioBlkPci};
pub use virtio_net::VirtioNetPci;
