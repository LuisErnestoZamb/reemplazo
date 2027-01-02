//! Which wired card the system uses (issue #99).
//!
//! The image has a driver for a card only when many computers need it to reach
//! the network at all, and it can be tested: everything else comes from the
//! service, which needs a network. To add one, give it a line in [`driver_of`]
//! and [`Found`], and an arm in [`Nic`].

use alloc::vec::Vec;
use nic_wire::intel::Part;
use pci::{Device, Location, MARVELL_VENDOR, SKY2_88E8053};

use crate::netstack::Nic;
use crate::pci::Scan;
use crate::wait::Wait;
use crate::{e1000, rtl8139, sky2};

/// Two ends need some seconds to agree on a speed. Only a computer with more
/// than one card waits for that here.
const LINK_US: u64 = 5_000_000;

enum Driver {
    E1000(Part),
    Rtl8139,
    Sky2,
}

fn driver_of(dev: &Device) -> Option<Driver> {
    if let Some(part) = e1000::part_of(dev) {
        return Some(Driver::E1000(part));
    }
    if rtl8139::drives(dev) {
        return Some(Driver::Rtl8139);
    }
    pci::is_sky2_target(dev.vendor_id, dev.device_id).then_some(Driver::Sky2)
}

/// The name of the image's driver for this card.
pub(crate) fn driver_name(dev: &Device) -> Option<&'static str> {
    driver_of(dev).map(|driver| match driver {
        Driver::E1000(_) => "e1000",
        Driver::Rtl8139 => "rtl8139",
        Driver::Sky2 => "sky2",
    })
}

/// A card that answers and has no memory yet.
enum Found {
    E1000(e1000::Found),
    Rtl8139(rtl8139::Found),
}

impl Found {
    fn has_link(&self) -> bool {
        match self {
            Found::E1000(card) => card.has_link(),
            Found::Rtl8139(card) => card.has_link(),
        }
    }

    fn start(self) -> Result<Nic, &'static str> {
        match self {
            Found::E1000(card) => Ok(Nic::e1000(card.start())),
            Found::Rtl8139(card) => card.start().map(Nic::rtl8139),
        }
    }
}

/// A card that is there and does not work. A boot proof stops; a computer that
/// somebody uses goes on without it.
fn refuse(driver: &str, why: &str, proof: bool) {
    if proof {
        serial_println!("FATAL: {driver}: {why}");
        crate::halt();
    }
    serial_println!("{driver}: the card does not work: {why}");
    crate::logdisk::log(0xDF, why.as_bytes());
}

/// Bring up the first card with a link, or the first one that works if none has
/// it: the cable may come later. Nothing is printed without a card.
pub(crate) fn open(scan: &Scan, proof: bool) -> Option<(Nic, Location)> {
    let mut cards: Vec<(Location, Found)> = Vec::new();
    for dev in scan.devices.iter().flatten() {
        let (name, found) = match driver_of(dev) {
            Some(Driver::E1000(part)) => ("e1000", e1000::probe(dev, part).map(Found::E1000)),
            Some(Driver::Rtl8139) => ("rtl8139", rtl8139::probe(dev).map(Found::Rtl8139)),
            // It needs its memory to find the link, so it comes last.
            Some(Driver::Sky2) | None => continue,
        };
        match found {
            Ok(card) => cards.push((dev.location, card)),
            Err(why) => refuse(name, why, proof),
        }
    }
    let marvell = scan.find(MARVELL_VENDOR, SKY2_88E8053);

    let linked = |cards: &[(Location, Found)]| cards.iter().position(|(_, card)| card.has_link());
    let mut chosen = linked(&cards);
    if cards.len() + usize::from(marvell.is_some()) > 1 {
        let mut wait = Wait::up_to(LINK_US);
        while chosen.is_none() && !cards.is_empty() && wait.again() {
            chosen = linked(&cards);
        }
    }
    if chosen.is_none()
        && let Some(dev) = marvell
        && let Some(mut card) = sky2::init(scan, proof && cards.is_empty())
    {
        if cards.is_empty() || card.has_link() {
            return Some((Nic::sky2(card), dev.location));
        }
        card.stop();
    }
    if cards.is_empty() {
        return None;
    }
    if cards.len() > 1 {
        let state = if chosen.is_some() { "has" } else { "may get" };
        let (location, _) = &cards[chosen.unwrap_or(0)];
        serial_println!(
            "net: {} cards; the one at {location} {state} a link",
            cards.len()
        );
    }
    // The others stay as their reset left them: they touch no memory.
    let (location, card) = cards.swap_remove(chosen.unwrap_or(0));
    let name = match card {
        Found::E1000(_) => "e1000",
        Found::Rtl8139(_) => "rtl8139",
    };
    match card.start() {
        Ok(nic) => {
            // QEMU's e1000 is the one that every boot proof knows.
            if nic.kind() != "e1000" {
                serial_println!("net: card {}", nic.kind());
            }
            Some((nic, location))
        }
        Err(why) => {
            refuse(name, why, proof);
            None
        }
    }
}
