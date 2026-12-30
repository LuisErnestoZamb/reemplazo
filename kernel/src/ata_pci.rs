//! PIO/LBA28 driver for the IDE controllers `ata.rs` does not reach.
//!
//! `ata.rs` hardcodes the ISA primary channel (0x1F0/0x3F6). A PCI IDE
//! controller can place its channels elsewhere, and the MacBook2,1's disk is
//! behind one that does: its SATA controller runs in IDE mode, not AHCI.
//!
//! ```text
//! 00:1f.2 IDE interface [0101] 8086:27c4 (rev 02) (prog-if 8f)
//!   Region 0: I/O ports at 20c8   <- command block (DATA..COMMAND)
//!   Region 1: I/O ports at 20ec   <- control block (register at +2)
//! ```
//!
//! [`probe_all`] looks at both channels of every IDE controller except that
//! primary one. QEMU has no controller in native mode, so its lanes exercise
//! this code on the secondary ISA channel; `pci::ide_channel` holds the part
//! that differs, and its tests.
//!
//! `ide_wire` has the commands, the retries and the choice between DMA and the
//! data port. Here are the ports, the memory for DMA, and the search.
use core::ptr::{addr_of, addr_of_mut};

use ide_wire::{CHUNK_SECTORS, Cause, Data, Health, Identity, Io, Patience, SECTOR};
use pci::IdeChannel;

use crate::memory;
use crate::pci::Scan;
use crate::port::{inb, inw, outb, outl, outw};
use crate::wait::Wait;

/// Boot-time snapshot for the SSH `logstatus` diagnostic: 0 =
/// nothing to report, 1 = BARs not I/O, 3 = zero capacity, 4 = bound successfully, 5 = BSY never cleared,
/// 6 = DRQ never asserted, 7 = IDENTIFY ERROR bit set.
pub(crate) fn diagnostics() -> (u8, u32, u32, u32, u8) {
    // SAFETY: single-core boot; written only by `probe` at boot.
    unsafe {
        let d = core::ptr::addr_of!(DIAG).read();
        (d.state, d.bar0, d.bar1, d.sectors, d.status)
    }
}

struct Diag {
    state: u8,
    bar0: u32,
    bar1: u32,
    sectors: u32,
    status: u8,
}

static mut DIAG: Diag = Diag {
    state: 0,
    bar0: 0,
    bar1: 0,
    sectors: 0,
    status: 0,
};

fn mark(state: u8, bar0: u32, bar1: u32, sectors: u32, status: u8) {
    // SAFETY: see `diagnostics`.
    unsafe {
        // The other units answer after the disk: neither may an empty one
        // hide its failure, nor anything hide its success.
        let now = core::ptr::addr_of!(DIAG).read().state;
        let empty = matches!(state, 5 | 6) && matches!(status, 0x00 | 0x7F | 0xFF);
        if state != 0 && state != 4 && (now == 4 || (now != 0 && empty)) {
            return;
        }
        core::ptr::addr_of_mut!(DIAG).write(Diag {
            state,
            bar0,
            bar1,
            sectors,
            status,
        });
    }
}

/// One disk on such a channel.
#[derive(Clone, Copy)]
pub(crate) struct PciIde {
    ports: IdeChannel,
    /// Its bus-master ports, when controller and disk are ready for DMA.
    master: Option<u16>,
    pub(crate) sectors: u32,
    unit: u8,
    /// Number in the disk's id, `pci-ide<index>`: four per controller.
    index: u8,
    /// Raw model string from IDENTIFY.
    model: [u8; 40],
}

/// By the disk's number, so that looking for the disks again forgets nothing.
/// The numbers of a fifth controller would share these.
static HEALTH: [Health; 16] = [const { Health::new() }; 16];

impl PciIde {
    pub(crate) fn index(&self) -> u8 {
        self.index
    }

    /// Sanitized model string; see `ata::Drive::model_name`.
    pub(crate) fn model_name<'a>(&self, out: &'a mut [u8; 40]) -> &'a str {
        crate::ata::sanitize_model(&self.model, out)
    }

    /// How it works and what went wrong since the machine started.
    pub(crate) fn state(&self) -> (ide_wire::Mode, &'static Health) {
        let disk = self.wire();
        (disk.mode(), disk.health)
    }

    fn wire(&self) -> ide_wire::Disk<'static, Ports> {
        ide_wire::Disk {
            io: &Ports,
            command: self.ports.command,
            control: self.ports.control,
            master: self.master,
            unit: self.unit,
            sectors: self.sectors,
            health: &HEALTH[usize::from(self.index) % HEALTH.len()],
        }
    }

    /// Read whole sectors. `false` when the disk did not give them all.
    ///
    /// `#[inline(never)]`: a row of the stack budget gate
    /// (`xtask/src/stack_budget.rs`), which needs its symbol.
    #[inline(never)]
    pub(crate) fn read_sectors(&self, lba: u32, buf: &mut [u8]) -> bool {
        self.checked(|disk| disk.transfer(lba, Data::Read(buf)))
    }

    /// Write whole sectors; [`flush`](Self::flush) makes them last.
    #[inline(never)] // a row of the stack budget gate
    pub(crate) fn write_sectors(&self, lba: u32, buf: &[u8]) -> bool {
        self.checked(|disk| disk.transfer(lba, Data::Write(buf)))
    }

    /// `FLUSH CACHE`: `true` once the drive's write cache is on the platters.
    pub(crate) fn flush(&self) -> bool {
        self.checked(|disk| disk.flush())
    }

    /// Run `f`, and say on the serial port why it failed.
    #[inline(always)]
    fn checked(&self, f: impl FnOnce(&ide_wire::Disk<'static, Ports>) -> bool) -> bool {
        crate::optical::finish_on(self.ports.command);
        let disk = self.wire();
        let was_down = disk.health.is_down();
        let done = f(&disk);
        if !done && !was_down {
            self.complain(disk.health);
        }
        done
    }

    #[cold]
    #[inline(never)]
    fn complain(&self, health: &Health) {
        if let Some((failure, lba)) = health.last() {
            serial_println!(
                "pci-ide{}: {:?} at LBA {lba}, status {:#04x} error {:#04x}{}",
                self.index,
                failure.cause,
                failure.status,
                failure.error,
                if health.is_down() { ", given up" } else { "" }
            );
        }
    }
}

/// Memory for the transfers: the table and one chunk. All the disks here share
/// it, because one command runs at a time (`ata::TRANSFER`), and it is never
/// freed, so that no controller can be left writing to somebody else's.
struct Memory {
    table: u32,
    frames: [u32; FRAMES],
}

const FRAME: usize = 4096;
const FRAMES: usize = CHUNK_SECTORS * SECTOR / FRAME;

static mut MEMORY: Option<Memory> = None;

/// Allocate it the first time. On the boot path or inside a transfer.
fn memory() -> Option<&'static Memory> {
    // SAFETY: single core, and only a disk command comes here, one at a time
    // and never from the timer. It is written once, before anybody has a
    // reference to it.
    if let Some(memory) = unsafe { (*addr_of!(MEMORY)).as_ref() } {
        return Some(memory);
    }
    let mut taken = [None; FRAMES + 1];
    let mut addresses = [0; FRAMES + 1];
    for (slot, address) in taken.iter_mut().zip(&mut addresses) {
        *slot = memory::alloc();
        // The controller and the identity map end at 4 GiB.
        let low = slot.and_then(|frame| u32::try_from(frame.start_phys()).ok());
        let Some(low) = low else {
            taken.into_iter().flatten().for_each(memory::free);
            return None;
        };
        *address = low;
    }
    let [table, frames @ ..] = addresses;
    // SAFETY: as above; there is no reference yet.
    unsafe {
        *addr_of_mut!(MEMORY) = Some(Memory { table, frames });
        (*addr_of!(MEMORY)).as_ref()
    }
}

/// The machine's I/O ports, for the channels [`probe_all`] and
/// [`crate::optical`] found.
pub(crate) struct Ports;

impl Patience for Wait {
    #[inline(always)] // as `Wait::again` itself, for the stack budget gate
    fn again(&mut self) -> bool {
        Wait::again(self)
    }
}

impl Io for Ports {
    type Wait = Wait;

    fn in8(&self, port: u16) -> u8 {
        // SAFETY: `ide_wire` only uses ports of a channel that the
        // controller's own registers gave, and one command at a time does.
        unsafe { inb(port) }
    }

    fn out8(&self, port: u16, value: u8) {
        // SAFETY: as in `in8`.
        unsafe { outb(port, value) }
    }

    fn in16(&self, port: u16) -> u16 {
        // SAFETY: as in `in8`; the data port is 16 bits wide, and the drive
        // has said that it has data for us.
        unsafe { inw(port) }
    }

    fn out16(&self, port: u16, value: u16) {
        // SAFETY: as in `in16`; the drive waits for a packet.
        unsafe { outw(port, value) }
    }

    fn out32(&self, port: u16, value: u32) {
        // SAFETY: as in `in8`; the DMA table's register is 32 bits wide.
        unsafe { outl(port, value) }
    }

    fn sector_in(&self, port: u16, out: &mut [u8; SECTOR]) {
        for pair in out.as_chunks_mut::<2>().0 {
            // SAFETY: as in `in8`; the data port is 16 bits wide, and the disk
            // has said that it has a sector for us.
            *pair = unsafe { inw(port) }.to_le_bytes();
        }
    }

    fn sector_out(&self, port: u16, data: &[u8; SECTOR]) {
        for pair in data.as_chunks::<2>().0 {
            // SAFETY: as in `sector_in`; the disk waits for a sector.
            unsafe { outw(port, u16::from_le_bytes(*pair)) };
        }
    }

    #[inline(always)] // so that the stack budget gate sees where it waits
    fn patience(&self) -> Wait {
        Wait::for_disk()
    }

    fn delay_us(&self, us: u64) {
        let mut wait = Wait::up_to(us);
        while wait.again() {}
    }

    fn now_us(&self) -> u64 {
        crate::clock::counts_to_us(crate::clock::counter())
    }

    #[inline(always)] // as `patience`
    fn between_commands(&self) {
        crate::wait::between_sectors();
    }

    fn dma_begin(&self, data: &Data<'_>) -> Option<u32> {
        let memory = memory()?;
        let len = data.len();
        if len > FRAMES * FRAME {
            return None;
        }
        for (i, &frame) in memory.frames[..len.div_ceil(FRAME)].iter().enumerate() {
            let at = i * FRAME;
            let piece = (len - at).min(FRAME);
            let entry = ide_wire::table_entry(u64::from(frame), piece, at + piece == len)?;
            // SAFETY: the frames are ours and identity-mapped, and `ide_wire`
            // calls this only after the controller let go of them. The table
            // has room for 512 entries and gets at most `FRAMES`; `piece` is
            // at most a frame, and inside `data`.
            unsafe {
                let slot = (memory.table as usize as *mut [u8; ide_wire::ENTRY_BYTES]).add(i);
                slot.write_volatile(entry);
                if let Data::Write(data) = data {
                    core::ptr::copy_nonoverlapping(
                        data.as_ptr().add(at),
                        frame as usize as *mut u8,
                        piece,
                    );
                }
            }
        }
        // The controller reads all of it once its start bit is set.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        Some(memory.table)
    }

    fn dma_take(&self, out: &mut [u8]) {
        let Some(memory) = memory() else {
            return;
        };
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        for (piece, &frame) in out.chunks_mut(FRAME).zip(&memory.frames) {
            // SAFETY: the transfer is over and the controller stopped, so
            // nobody writes this frame; `piece` is at most a frame long.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    frame as usize as *const u8,
                    piece.as_mut_ptr(),
                    piece.len(),
                );
            }
        }
    }
}

/// `IDENTIFY DEVICE`: `None` unless a real ATA disk answers.
///
/// There is no software reset. The firmware leaves the channel idle, and a
/// reset would disturb the other disk on it, which may hold the log.
fn identify(ports: IdeChannel, master: Option<u16>, unit: u8, index: u8) -> Option<PciIde> {
    let mut disk = PciIde {
        ports,
        master,
        sectors: 0,
        unit,
        index,
        model: [b' '; 40],
    };
    crate::optical::finish_on(ports.command);
    let (command, control) = (u32::from(ports.command), u32::from(ports.control));
    let wire = disk.wire();
    // Whatever the firmware left there.
    let stopped = wire.stop_dma().is_ok();
    let mut block = [0; SECTOR];
    if let Err(failure) = wire.identify(&mut block) {
        let state = match failure.cause {
            Cause::Refused => 7,
            Cause::Gone => 5,
            _ => 6,
        };
        mark(state, command, control, 0, failure.status);
        return None;
    }
    let Some(identity) = Identity::parse(&block) else {
        mark(3, command, control, 0, 0);
        return None;
    };
    disk.sectors = identity.sectors;
    disk.model = identity.model;
    disk.master = master.filter(|_| identity.dma && stopped && memory().is_some());
    wire.health.found();
    mark(4, command, control, disk.sectors, 0);
    Some(disk)
}

/// Every disk that answers on a channel `ata.rs` does not drive. Read-only,
/// and silent when there is none.
pub(crate) fn probe_all(scan: &Scan) -> alloc::vec::Vec<PciIde> {
    let mut found = alloc::vec::Vec::new();
    mark(0, 0, 0, 0, 0);
    let controllers = scan
        .devices
        .iter()
        .flatten()
        .filter(|dev| (dev.class, dev.subclass) == (0x01, 0x01));
    for (number, dev) in controllers.enumerate() {
        let bars = [0x10, 0x14, 0x18, 0x1C].map(|at| crate::pci::read32(dev.location, at));
        let bar4 = crate::pci::read32(dev.location, 0x20);
        let has_dma = pci::ide_bus_master(dev.prog_if, bar4, 0).is_some();
        // The I/O decode, which firmware normally leaves on, and DMA.
        let want = 1 | if has_dma { pci::CMD_BUS_MASTER } else { 0 };
        let command = crate::pci::read32(dev.location, 0x04) & 0xFFFF;
        if command & u32::from(want) != u32::from(want) {
            // The upper half is the status register, cleared by writing ones.
            crate::pci::write32(dev.location, 0x04, command | u32::from(want));
        }
        for channel in 0..2u8 {
            let Some(ports) = pci::ide_channel(dev.prog_if, bars, usize::from(channel)) else {
                mark(1, bars[0], bars[1], 0, 0);
                continue;
            };
            if ports.command == crate::ata::PRIMARY_COMMAND {
                continue;
            }
            let master = pci::ide_bus_master(dev.prog_if, bar4, usize::from(channel));
            for unit in 0..2u8 {
                let index = number as u8 * 4 + channel * 2 + unit;
                found.extend(identify(ports, master, unit, index));
            }
        }
    }
    found
}
