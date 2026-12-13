//! F1 ath glue's source projections (issue #30 item 5, issue #27 staging).
//!
//! QEMU has no AR5418 (`168c:0024`), so every lane returns from `ath::init`
//! before the first BAR read: the host can never execute the decode, the
//! config-space RMW or the MMIO window guard. These pins are the only
//! machine-checkable statement of that wiring, and they exist because the
//! real MacBook is the sole place the code runs — a wrong BAR half or a
//! wrong-half RMW is a wrong *physical address* on silicon, and re-entering
//! the crate's reset/EEPROM path is a hung boot on silicon.
//!
//! They project the shipped source (comment- and literal-aware, so a comment
//! can never satisfy a needle) and pin the mutations the reviews re-derived:
//!
//! - `mem_bar_address(bar0_low, bar0_high)` swapped at the call → pin fails;
//! - `write_u16`'s low-half-only RMW restored → pin fails;
//! - the full `wire::probe::probe` call (reset + bit-banged EEPROM) put back
//!   in `ath::init`, or any delay/loop/spin facility reintroduced there →
//!   the staging pins fail (issue #27: the probe hung real silicon *after*
//!   the decode fix, so the boot path must stay out of that code).

#[cfg(test)]
pub(crate) mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};
    use crate::repo_root;

    /// The unsanitized file text — needed only for needles that *are* string
    /// literals (the `ATH_ID_OK` marker), which `code()` blanks on purpose.
    fn raw_source(relative: &str) -> String {
        std::fs::read_to_string(repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"))
    }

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
        let probe = index_of(init, "wire::probe::probe_identity_only(", "init");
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

    /// Stage A only (issue #27). The boot probe must call the crate's
    /// identity-only entry point and nothing else: no full `probe` (reset +
    /// bit-banged EEPROM — the sequence that still hung the MacBook after the
    /// decode fix), no delay object, no loop, no direct register access.
    ///
    /// Mutation that matters: re-adding `wire::probe::probe(&mut pci, &mut
    /// mmio, &mut delay, &config)` to `init` fails the call-shape assertions
    /// here, so the hang cannot come back without this pin being rewritten.
    ///
    /// The scan covers the WHOLE FILE (not just `init`) for the forbidden
    /// needles: `probe(`, `Delay`, `ProbeConfig`, and the EEPROM/reset
    /// register names. A new `pub fn` anywhere calling the full probe would
    /// be caught.
    #[test]
    fn the_boot_probe_calls_only_the_identity_stage() {
        let ath = code("kernel/src/ath.rs");
        let init = block_after(&ath, "pub fn init(scan: &Scan) -> bool {", "ath");

        assert_eq!(
            init.matches("wire::probe::probe_identity_only(").count(),
            1,
            "exactly one identity-stage call in the boot probe"
        );

        // Forbidden across the ENTIRE FILE — a new pub fn with Delay calling
        // wire::probe::probe would pass the old init-only scan.
        for forbidden in [
            "wire::probe::probe(",
            "ProbeConfig",
            "enable_memory_and_bus_master",
            "read_def_eeprom",
            "power_on_reset",
            "wake_and_clear_power_save",
            "AR_RTC",
            "AR_EEPROM",
            "impl wire::platform::Delay",
        ] {
            assert!(
                !ath.contains(forbidden),
                "the file must not contain `{forbidden}` anywhere (Stage A only)"
            );
        }

        // Stage A performs no I/O of its own: the single `AR_SREV` read lives
        // in the crate behind `probe_identity_only`.
        assert!(
            !init.contains("mmio.read32(") && !init.contains("mmio.write32("),
            "the kernel probe itself reads and writes no register"
        );

        // No wait facility anywhere on this path. The former uncalibrated
        // spin loop (µs × 100 iterations, ~seconds on a wrong basis) was the
        // "bounded but slow" hazard; the stage needs no delay at all.
        assert!(
            !init.contains("delay_us") && !init.contains("spin_loop"),
            "no delay or spin call in the boot probe"
        );
        assert!(
            !init.contains("loop {") && !init.contains("while "),
            "the boot probe contains no loop at all"
        );

        // The marker is minted inside the identity arm, after the guard and
        // the logdisk record (marker text is a literal, so read it raw).
        // There are multiple logdisk calls in the file now; find the one in
        // the FIRST identity arm (raw_srev != u32::MAX).
        let raw = raw_source("kernel/src/ath.rs");
        let _guard = index_of(
            &raw,
            "Ok(id) if id.is_target() && id.raw_srev != u32::MAX =>",
            "ath",
        );
        // Find the logdisk call within the identity arm by searching after the guard
        let arm_text = block_after(
            &raw,
            "Ok(id) if id.is_target() && id.raw_srev != u32::MAX =>",
            "ath",
        );
        let logdisk_in_arm = index_of(arm_text, "crate::logdisk::log(0xED,", "identity_arm");
        let marker_in_arm = index_of(arm_text, "serial_println!(\"ATH_ID_OK\");", "identity_arm");
        assert!(
            logdisk_in_arm < marker_in_arm,
            "logdisk record → ATH_ID_OK within identity arm ({logdisk_in_arm} < {marker_in_arm})"
        );
        let arm = block_after(
            init,
            "Ok(id) if id.is_target() && id.raw_srev != u32::MAX =>",
            "init",
        );
        assert!(
            arm.contains("crate::logdisk::log(0xED,") && arm.contains("true"),
            "the identity arm records the line and returns true"
        );
        assert!(
            !arm.contains("wire::probe::probe("),
            "the identity arm must not run the full probe"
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
