//! Realtek RTL8139 driver (issue #99): the card of many PCs that are not new,
//! and of QEMU's `-device rtl8139`. The 8100 and 8101L are the same to it.
//!
//! Registers: Realtek's *RTL8139C(L) Datasheet*, revision 1.6, section 6. The
//! order of each operation: its *RTL8139(A/B) Programming guide*, version 0.1.
//! What needs no hardware is in [`nic_wire::rtl8139`], with its tests.
//!
//! The card has no descriptors in memory: one ring where it writes the frames
//! it receives one after the other, and four pairs of registers to send from.

use crate::clock;
use crate::pci::{read32, write32};
use crate::sky2::LinkState;
use crate::wait::Wait;
use core::sync::atomic::{Ordering, fence};
use mmpolicy::cable::{Overdue, Verdict};
use nic_wire::rtl8139::{self as wire, Sent};
use pci::{CMD_BUS_MASTER, CMD_MEMORY_SPACE, mem_bar_address};

const IDR0: u32 = 0x00; // the station address, 6 bytes
const MAR0: u32 = 0x08; // multicast filter, two dwords
const TSD0: u32 = 0x10; // transmit status, 4 dwords
const TSAD0: u32 = 0x20; // transmit address, 4 dwords
const RBSTART: u32 = 0x30; // receive ring address
const CR: u32 = 0x37; // command
const CAPR: u32 = 0x38; // read pointer
const IMR: u32 = 0x3C; // interrupt mask
const ISR: u32 = 0x3E; // interrupt status; a 1 clears its bit
const TCR: u32 = 0x40; // transmit configuration
const RCR: u32 = 0x44; // receive configuration
const MSR: u32 = 0x58; // media status
const BMCR: u32 = 0x62; // the PHY's control register

const CR_BUFE: u8 = 1 << 0; // nothing in the ring
const CR_TE: u8 = 1 << 2;
const CR_RE: u8 = 1 << 3;
const CR_RST: u8 = 1 << 4;

const ISR_ROK: u16 = 1 << 0;
const ISR_RXOVW: u16 = 1 << 4; // the ring was full
const ISR_FOVW: u16 = 1 << 6; // the card's own buffer was full
/// The programming guide (2.3): the card receives again after an overflow only
/// when these are cleared.
const ISR_RECEIVE: u16 = ISR_ROK | ISR_RXOVW | ISR_FOVW;

/// The standard gap between frames, and 1024 bytes for each transfer.
const TCR_VALUE: u32 = 0b11 << 24 | 0b110 << 8;
/// Broadcasts and our own address, in a ring of 8 KiB, with the end of the last
/// frame behind the ring. Transfers of 1024 bytes, which begin when that much
/// is there: the guide warns never to wait for the whole frame.
const RCR_VALUE: u32 = 0b110 << 13 | 0b110 << 8 | 1 << 7 | 1 << 3 | 1 << 1;

const MSR_LINKB: u8 = 1 << 2; // no link
const MSR_SPEED_10: u8 = 1 << 3;
const BMCR_FULL_DUPLEX: u16 = 1 << 8;

const FRAME_SIZE: usize = 4096;
/// Two transmit buffers fit in a page.
const SEND_BYTES: usize = FRAME_SIZE / 2;
const RESET_US: u64 = 100_000;
/// How long the card may take for the oldest frame.
const TX_LIMIT_US: u64 = 2_000_000;

/// The card's 256 bytes of registers.
#[derive(Clone, Copy)]
struct Registers(u64);

impl Registers {
    fn read<T: Copy>(self, at: u32) -> T {
        // SAFETY: `self.0` is the card's memory BAR, which `probe` checked to
        // be assigned and below 4 GiB, so it is in the identity map. Every
        // caller names a register above with its own width, so the address is
        // aligned and inside the BAR's 256 bytes, and `T` is an integer.
        unsafe { core::ptr::read_volatile((self.0 + u64::from(at)) as *const T) }
    }

    fn write<T: Copy>(self, at: u32, value: T) {
        // SAFETY: as in `read`.
        unsafe { core::ptr::write_volatile((self.0 + u64::from(at)) as *mut T, value) }
    }

    /// Software reset: transmitter and receiver stop, and the ring is empty.
    /// The station address stays.
    fn reset(self) -> Result<(), &'static str> {
        self.write(CR, CR_RST);
        let mut wait = Wait::up_to(RESET_US);
        while wait.again() {
            if self.read::<u8>(CR) & CR_RST == 0 {
                self.write(IMR, 0u16);
                self.write(ISR, 0xFFFFu16);
                return Ok(());
            }
        }
        Err("the reset never ended")
    }

    fn has_link(self) -> bool {
        self.read::<u8>(MSR) & MSR_LINKB == 0
    }
}

/// Is this one of the driver's cards?
pub fn drives(dev: &pci::Device) -> bool {
    (dev.vendor_id, dev.device_id) == (wire::VENDOR, wire::DEVICE)
}

/// A card that answers, without any memory yet.
pub struct Found {
    registers: Registers,
    mac: [u8; 6],
}

/// Enable and reset the card, and read its MAC. `Err`: it does not work.
pub fn probe(dev: &pci::Device) -> Result<Found, &'static str> {
    let loc = dev.location;
    serial_println!("rtl8139: found at {loc}");
    // BAR0 has the same registers as I/O ports.
    let mmio = mem_bar_address(read32(loc, 0x14), 0).ok_or("memory BAR missing or unassigned")?;
    // The high half is the status register, where a 1 clears a bit.
    let want = u32::from(CMD_MEMORY_SPACE | CMD_BUS_MASTER);
    write32(loc, 0x04, read32(loc, 0x04) & 0xFFFF | want);
    if read32(loc, 0x04) & want != want {
        return Err("could not enable memory space + bus master");
    }
    let registers = Registers(mmio);
    registers.reset()?;
    let mut mac = [0u8; 6];
    for (byte, at) in mac.iter_mut().zip(IDR0..) {
        *byte = registers.read(at);
    }
    if !nic_wire::is_station_address(&mac) {
        return Err("MAC is zero/broadcast/multicast");
    }
    let [a, b, c, d, e, f] = mac;
    serial_println!("rtl8139: MAC {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}");
    Ok(Found { registers, mac })
}

impl Found {
    /// Is there a link? It may take some seconds.
    pub fn has_link(&self) -> bool {
        self.registers.has_link()
    }

    /// Give the card its memory and let it work, verified with `RTL8139_OK`.
    pub fn start(self) -> Result<Rtl8139, &'static str> {
        const OUT: &str = "out of frames";
        // Below 4 GiB, like every frame, which is all the card can address.
        let ring = crate::memory::alloc_contiguous((wire::RING_MEMORY / FRAME_SIZE) as u64);
        let ring = ring.ok_or(OUT)? as *mut u8;
        let mut buffers = [core::ptr::null_mut(); wire::SLOTS];
        for pair in buffers.as_chunks_mut::<2>().0 {
            let page = crate::memory::alloc().ok_or(OUT)?.start_phys();
            pair[0] = page as *mut u8;
            pair[1] = (page + SEND_BYTES as u64) as *mut u8;
        }
        let mut card = Rtl8139 {
            registers: self.registers,
            mac: self.mac,
            ring,
            read_at: 0,
            buffers,
            next: 0,
            waiting: 0,
            moved: 0,
            overdue: Overdue::new(),
            failed: None,
        };
        card.configure();
        if card.registers.read::<u32>(RBSTART) != ring as u32 {
            return Err("the receive ring's address did not stay");
        }
        serial_println!("RTL8139_OK"); // machine-checked by `cargo xtask videotest`
        Ok(card)
    }
}

/// A working card. It owns the ring and the buffers, which are only reached
/// through raw pointers because the card uses them too.
pub struct Rtl8139 {
    registers: Registers,
    mac: [u8; 6],
    ring: *mut u8,
    /// Offset of the next header in the ring.
    read_at: usize,
    buffers: [*mut u8; wire::SLOTS],
    /// Slot to send from next.
    next: usize,
    /// Slots before `next` that the card has not finished.
    waiting: usize,
    /// The TSC when the oldest of them began to wait.
    moved: u64,
    overdue: Overdue,
    /// It did not come back from a reset.
    failed: Option<&'static str>,
}

impl Rtl8139 {
    /// After a reset: the guide's order is enable first, then configure.
    fn configure(&mut self) {
        let registers = self.registers;
        registers.write(RBSTART, self.ring as u32);
        registers.write(CR, CR_RE | CR_TE);
        registers.write(TCR, TCR_VALUE);
        registers.write(RCR, RCR_VALUE);
        registers.write(MAR0, 0u32);
        registers.write(MAR0 + 4, 0u32);
        self.read_at = 0;
        self.next = 0;
        self.waiting = 0;
    }

    /// The ring cannot be followed, or the transmitter gave up: start again.
    /// What was in the card is lost, as on a bad cable.
    fn restart(&mut self) {
        match self.registers.reset() {
            Ok(()) => self.configure(),
            Err(why) => self.failed = Some(why),
        }
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Link state for `netinfo`.
    pub fn link(&self) -> LinkState {
        let status: u8 = self.registers.read(MSR);
        if status & MSR_LINKB != 0 {
            return LinkState::Down;
        }
        LinkState::Up {
            speed_mbps: if status & MSR_SPEED_10 != 0 { 10 } else { 100 },
            full_duplex: self.registers.read::<u16>(BMCR) & BMCR_FULL_DUPLEX != 0,
        }
    }

    /// Is there a free slot? `Err`: the card stopped sending.
    pub fn can_send(&mut self) -> Result<bool, &'static str> {
        if let Some(why) = self.failed {
            return Err(why);
        }
        let now = clock::counter();
        while self.waiting > 0 {
            let oldest = (self.next + wire::SLOTS - self.waiting) % wire::SLOTS;
            match wire::sent(self.registers.read(TSD0 + 4 * oldest as u32)) {
                Sent::NotYet => break,
                Sent::Done => {
                    self.waiting -= 1;
                    self.moved = now;
                    self.overdue.sent();
                }
                Sent::Aborted => {
                    self.restart();
                    return self.failed.map_or(Ok(true), Err);
                }
            }
        }
        if self.waiting > 0 && clock::counts_to_us(now.saturating_sub(self.moved)) > TX_LIMIT_US {
            if self.overdue.expired(self.registers.has_link()) == Verdict::Broken {
                return Err("a frame was never sent");
            }
            self.moved = now;
        }
        Ok(self.waiting < wire::SLOTS)
    }

    /// Stop the card for good: it no longer reads or writes any memory.
    pub fn stop(&mut self) {
        // The reset stops it too; this is for one that does not end.
        self.registers.write(CR, 0u8);
        let _ = self.registers.reset();
    }

    /// Queue one Ethernet frame, after [`Self::can_send`] said yes.
    pub fn transmit(&mut self, frame: &[u8]) -> Result<(), &'static str> {
        if frame.len() > SEND_BYTES {
            return Err("frame larger than the TX buffer");
        }
        if !self.can_send()? {
            return Err("no free TX slot");
        }
        if self.waiting == 0 {
            self.moved = clock::counter();
        }
        let slot = self.next;
        let buffer = self.buffers[slot];
        let len = frame.len().max(wire::SHORTEST_SENT);
        // SAFETY: `buffer` is half a page that only this driver has, and the
        // card is done with it (`can_send`). The frame fits, as checked above,
        // and so do the zeros after a short one: 60 bytes are less than that.
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer, frame.len());
            core::ptr::write_bytes(buffer.add(frame.len()), 0, len - frame.len());
        }
        // The frame must be in memory before the card is told.
        fence(Ordering::SeqCst);
        let at = 4 * slot as u32;
        self.registers.write(TSAD0 + at, buffer as u32);
        self.registers.write(TSD0 + at, wire::send(len));
        self.next = (slot + 1) % wire::SLOTS;
        self.waiting += 1;
        Ok(())
    }

    /// Take one received frame into `buf`, if there is any: its length.
    pub fn receive(&mut self, buf: &mut [u8]) -> Option<usize> {
        if self.failed.is_some() {
            return None;
        }
        if self.registers.read::<u8>(CR) & CR_BUFE != 0 {
            if self.registers.read::<u16>(ISR) & (ISR_RXOVW | ISR_FOVW) != 0 {
                self.registers.write(ISR, ISR_RECEIVE);
            }
            return None;
        }
        // The card wrote the frame before it said so.
        fence(Ordering::SeqCst);
        // SAFETY: `read_at` is a multiple of four below `wire::RING`
        // (`wire::frame`), so the header is aligned and inside our memory.
        let header = unsafe { core::ptr::read_volatile(self.ring.add(self.read_at).cast::<u32>()) };
        let Some(frame) = wire::frame(self.read_at, header) else {
            self.restart();
            return None;
        };
        let len = frame.len.min(buf.len());
        // SAFETY: `wire::frame` only gives frames that end inside the ring's
        // `RING_MEMORY` bytes, which are ours; the card does not write there
        // before CAPR moves, below. `buf` has room for `len`.
        unsafe {
            let data = self.ring.add(self.read_at + wire::HEADER);
            core::ptr::copy_nonoverlapping(data, buf.as_mut_ptr(), len);
        }
        fence(Ordering::SeqCst);
        self.read_at = frame.next;
        self.registers.write(CAPR, wire::read_pointer(frame.next));
        self.registers.write(ISR, ISR_RECEIVE);
        // Arrival jitter for the entropy pool (module docs in `entropy`).
        crate::entropy::note_event();
        Some(len)
    }
}
