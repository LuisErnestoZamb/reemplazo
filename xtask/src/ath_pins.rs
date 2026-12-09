//! F1 ath glue's source projections (issue #30 item 5).
//!
//! QEMU has no AR5418 (`168c:0024`), so every lane returns from `ath::init`
//! before the first BAR read: the host can never execute the decode, the
//! config-space RMW or the MMIO window guard. These pins are the only
//! machine-checkable statement of that wiring, and they exist because the
//! real MacBook is the sole place the code runs — a wrong BAR half or a
//! wrong-half RMW is a wrong *physical address* on silicon.
//!
//! They project the shipped source (comment- and literal-aware, so a comment
//! can never satisfy a needle) and pin the two mutations the round-3 review
//! re-derived:
//!
//! - `mem_bar_address(bar0_low, bar0_high)` swapped at the call → pin fails;
//! - `write_u16`'s low-half-only RMW restored → pin fails.

#[cfg(test)]
pub(crate) mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    /// BAR0 is a 64-bit memory BAR: the low dword (`0x10`) carries the address
    /// bits 31:4 **and** the type/flags in bits 3:0, the high dword (`0x14`)
    /// the upper half. `pci::mem_bar_address(bar0, bar1)` takes them as
    /// `(low, high)` — the same order `display.rs` passes for the GMA950.
    ///
    /// The mutation that matters: swapping the two arguments at the call
    /// (`mem_bar_address(bar0_high, bar0_low)`) turns a valid base into
    /// `high << 32 | low`, i.e. MMIO at a wrong physical address on the one
    /// machine that has the card.
    #[test]
    fn the_bar0_halves_are_decoded_in_architectural_order() {
        let ath = code("kernel/src/ath.rs");
        assert!(
            ath.contains("const PCI_BAR0_LOW: u8 = 0x10;"),
            "BAR0's low dword lives at config offset 0x10 (it carries the flags)"
        );
        assert!(
            ath.contains("const PCI_BAR0_HIGH: u8 = 0x14;"),
            "the 64-bit BAR's high dword lives at config offset 0x14"
        );

        let low = index_of(
            &ath,
            "let bar0_low = read32(dev.location, PCI_BAR0_LOW);",
            "ath",
        );
        let high = index_of(
            &ath,
            "let bar0_high = read32(dev.location, PCI_BAR0_HIGH);",
            "ath",
        );
        assert!(
            low < high,
            "the low dword is read first ({low} < {high}) so the names cannot drift"
        );

        index_of(&ath, "mem_bar_address(bar0_low, bar0_high)", "ath");
        assert!(
            !ath.contains("mem_bar_address(bar0_high, bar0_low)"),
            "the BAR halves must never be swapped at the decode call"
        );
    }

    /// The probe (which sets the command register's memory-decode bit) runs
    /// only after the BAR is proven usable, and the *whole* register window —
    /// not just the base — must end below the 4 GiB identity map. Enabling
    /// decode first would leave a firmware-unassigned BAR (base 0) answering
    /// for address 0 on a device nothing has validated.
    #[test]
    fn the_bar_is_validated_before_memory_decode_is_enabled() {
        let ath = code("kernel/src/ath.rs");
        let init = block_after(&ath, "pub fn init(scan: &Scan) -> bool {", "ath");

        let decode = index_of(init, "mem_bar_address(bar0_low, bar0_high)", "init");
        let probe = index_of(init, "wire::probe::probe(", "init");
        assert!(
            decode < probe,
            "the BAR is decoded and bounded before the probe enables anything"
        );
        assert!(
            !init.contains("write32(dev.location, PCI_COMMAND"),
            "the kernel must not flip the command register itself (the probe does it, RMW, after validation)"
        );
        assert!(
            init.contains("mmio_base.saturating_add(REGISTER_WINDOW) > IDENTITY_MAP_BOUND"),
            "the register window's end is bounded, not just its base"
        );

        // The MMIO accessor enforces the same window: an out-of-window offset
        // is never dereferenced (the base+window bound makes `base + offset`
        // provably inside the identity map).
        let mmio = block_after(&ath, "impl wire::platform::Mmio for Mmio {", "ath");
        assert!(
            mmio.contains("if u64::from(offset) >= REGISTER_WINDOW {"),
            "both MMIO directions refuse offsets outside the validated window"
        );
        let reads_guard = index_of(mmio, "if u64::from(offset) >= REGISTER_WINDOW {", "mmio");
        let reads = index_of(
            mmio,
            "read_volatile((self.base + u64::from(offset))",
            "mmio",
        );
        assert!(
            reads_guard < reads,
            "the window guard precedes the volatile read"
        );
    }

    /// PCI mechanism #1 has no byte enables, so a 16-bit config access must
    /// read-modify-write the dword **containing** the offset: `0x06` is the
    /// high half of the register at `0x04`. The old shape always rewrote the
    /// low half, so `write_u16(0x06, ..)` clobbered `0x04` (the command
    /// register) and never wrote `0x06`.
    #[test]
    fn the_config_write_u16_rmws_the_dword_containing_the_offset() {
        let ath = code("kernel/src/ath.rs");
        let write = block_after(
            &ath,
            "fn write_u16(&mut self, offset: u8, value: u16) {",
            "ath",
        );
        let aligned = index_of(write, "let aligned = offset & !3;", "write_u16");
        let shift = index_of(write, "let shift = u32::from(offset & 2) * 8;", "write_u16");
        let read = index_of(write, "let old = read32(self.loc, aligned);", "write_u16");
        let mask = index_of(write, "let mask = 0x0000_FFFFu32 << shift;", "write_u16");
        let store = index_of(write, "write32(self.loc, aligned, new);", "write_u16");
        assert!(
            aligned < shift && shift < mask && mask < read && read < store,
            "align → shift → mask → read the containing dword → merge → write it back"
        );
        assert!(
            write.contains("let new = (old & !mask) | (u32::from(value) << shift);"),
            "only the requested 16-bit half changes"
        );
        assert!(
            !write.contains("& 0xFFFF_0000) | (value as u32)"),
            "the low-half-only RMW must never come back"
        );

        let read16 = block_after(&ath, "fn read_u16(&mut self, offset: u8) -> u16 {", "ath");
        assert!(
            read16.contains("(read32(self.loc, aligned) >> shift) as u16"),
            "read_u16 shifts the same half down from the containing dword"
        );
    }

    /// F1 performs no DMA, and the ath-wire helper it calls is named
    /// `enable_memory_and_bus_master`: the glue keeps the bus-master bit clear
    /// until F2 allocates (and clears) the RX rings, so an unquiesced device
    /// can never master the bus on our behalf.
    #[test]
    fn the_glue_never_grants_bus_mastering_in_f1() {
        let ath = code("kernel/src/ath.rs");
        let write = block_after(
            &ath,
            "fn write_u16(&mut self, offset: u8, value: u16) {",
            "ath",
        );
        assert!(
            write.contains("value & !CMD_BUS_MASTER"),
            "the command register's bus-master bit is masked off"
        );
        assert!(
            write.contains("aligned == PCI_COMMAND"),
            "the mask is scoped to the command register, not every config write"
        );
    }
}
