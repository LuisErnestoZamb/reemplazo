//! Entropy: a boot-time jitter pool feeding an audited CSPRNG, shared
//! by every protocol that needs unpredictable bytes — DNS transaction
//! ids and source ports, TCP initial sequence numbers and source
//! ports, and (via [`embassy_crypto::rng_impl!`]) the TLS 1.3
//! ClientHello random and ECDH private keys.
//!
//! Design:
//! - The pool is a ring of `rdtsc` samples: a boot spin, then one per timer
//!   tick (the PIT and the TSC run on different crystals) and one per
//!   received frame. A sample is mixed into its slot, never dropped.
//! - The seed is SHA-256 over the previous generator's output, a secret when
//!   the boot has one ([`mix_secret`]), and the pool. It feeds `rand_chacha`'s
//!   ChaCha12 — the `rand` project's `StdRng` construction, audited, `no_std`.
//! - The generator is reseeded every [`RESEED_TICKS`], so that learning one
//!   seed does not give away what comes after it.
//!
//! Documented limits (not hidden bugs): the Core2 Duo T7400 has no
//! RDRAND/RDSEED, so this is *best-effort* entropy and not quantified. The
//! first seconds of a boot without a secret (the desktop) are the weakest.

use core::sync::atomic::{AtomicU64, Ordering};

use embassy_crypto::Sha256;
// Force-link the RustCrypto driver registrations (SHA-256, HMAC-SHA256,
// AES-128-GCM, P-256 ECDH/ECDSA) that define embassy-crypto's extern
// symbols — the embassy idiom for "linked but not named by any item".
use embassy_crypto_rustcrypto as _;
use rand_chacha::ChaCha12Rng;
use rand_core::{RngCore as _, SeedableRng as _};

/// Maximum pool entries. 512 × 8 bytes = 4 KiB of seed material.
const CAP: usize = 512;
/// Domain separation for the seed hash (versioned, protocol-named).
const SEED_LABEL: &[u8] = b"reemplazo entropy seed v2";

/// How long one seed is used: 1 s of PIT ticks.
const RESEED_TICKS: u64 = 100;

static POOL: [AtomicU64; CAP] = [const { AtomicU64::new(0) }; CAP];
static NEXT: AtomicU64 = AtomicU64::new(0);
/// Tick of the last seeding plus one; 0 = never seeded.
static SEEDED_AT: AtomicU64 = AtomicU64::new(0);
static mut CSPRNG: core::mem::MaybeUninit<ChaCha12Rng> = core::mem::MaybeUninit::uninit();

/// Four bytes from the seeded CSPRNG: the boot chain feeds these into
/// smoltcp's `Config::random_seed` (its sPCG32 then draws TCP ISNs,
/// source ports and DHCP transaction ids — docs/smoltcp-eval.md §5,
/// condition R1), and TLS randomness flows through [`rng_fill`]
/// directly. See the module docs for the entropy caveats.
pub(crate) fn boot_entropy() -> u32 {
    let mut b = [0u8; 4];
    rng_fill(&mut b);
    u32::from_le_bytes(b)
}

/// Record the time of a hardware event: a received frame or a timer tick.
/// Safe from IRQ0: the pool is atomic and a lost race only loses a sample.
pub(crate) fn note_event() {
    absorb(rdtsc());
}

/// Seed from `secret` too. An outsider can time a boot but cannot guess the
/// SSH host key, so recorded sessions stay safe even if the timing is known.
pub(crate) fn mix_secret(secret: &[u8]) {
    seed(secret);
}

/// Fill `buf` from the seeded CSPRNG — the entry point behind
/// `embassy_crypto::rng_fill_bytes` (TLS randomness).
fn rng_fill(buf: &mut [u8]) {
    ensure_seeded();
    // SAFETY: `ensure_seeded` initialized CSPRNG and nothing deinitializes it.
    // Single core; the callers run at IF=0 or before the IRQ0 network pump is
    // armed, so no second borrow of it can start here.
    unsafe {
        (*core::ptr::addr_of_mut!(CSPRNG))
            .assume_init_mut()
            .fill_bytes(buf);
    }
}

/// Seed the CSPRNG when it has no seed yet or an old one.
fn ensure_seeded() {
    let seeded_at = SEEDED_AT.load(Ordering::Relaxed);
    if seeded_at == 0 || crate::pit::ticks() + 1 - seeded_at >= RESEED_TICKS {
        seed(&[]);
    }
}

fn seed(secret: &[u8]) {
    let first = SEEDED_AT.load(Ordering::Relaxed) == 0;
    if first {
        for _ in 0..CAP {
            absorb(rdtsc());
            core::hint::spin_loop();
        }
    }
    let mut h = Sha256::new();
    h.update(SEED_LABEL);
    let mut previous = [0u8; 32];
    if !first {
        // SAFETY: SEEDED_AT is only set after the write below, so CSPRNG is
        // initialized; exclusive for the reason given in `rng_fill`.
        unsafe {
            (*core::ptr::addr_of_mut!(CSPRNG))
                .assume_init_mut()
                .fill_bytes(&mut previous);
        }
    }
    h.update(&previous);
    h.update(&(secret.len() as u64).to_le_bytes());
    h.update(secret);
    h.update(&rdtsc().to_le_bytes());
    for sample in &POOL {
        h.update(&sample.load(Ordering::Relaxed).to_le_bytes());
    }
    // SAFETY: as above; `ChaCha12Rng` has no destructor, so overwriting the
    // previous generator leaks nothing.
    unsafe { (*core::ptr::addr_of_mut!(CSPRNG)).write(ChaCha12Rng::from_seed(h.finalize())) };
    SEEDED_AT.store(crate::pit::ticks() + 1, Ordering::Relaxed);
}

/// Mix one sample into the next slot of the ring.
fn absorb(sample: u64) {
    let slot = NEXT.fetch_add(1, Ordering::Relaxed) as usize % CAP;
    let old = POOL[slot].load(Ordering::Relaxed);
    POOL[slot].store(old.rotate_left(17) ^ sample, Ordering::Relaxed);
}

/// The timestamp counter (baseline x86, present on the Core2 Duo T7400
/// and QEMU's CPU): raw jitter source for the pool.
fn rdtsc() -> u64 {
    // SAFETY: `rdtsc` writes only EAX/EDX and cannot alias memory — no
    // preconditions beyond the CPU existing.
    let (lo, hi): (u32, u32);
    unsafe {
        core::arch::asm!(
            "rdtsc",
            out("eax") lo,
            out("edx") hi,
            options(nomem, nostack, preserves_flags)
        )
    }
    ((hi as u64) << 32) | lo as u64
}

/// embassy-crypto's global RNG driver: TLS asks for its ClientHello
/// random and ECDH private keys through this.
struct KernelRng;

impl embassy_crypto::driver::Rng for KernelRng {
    fn fill_bytes(buf: &mut [u8]) {
        rng_fill(buf);
    }
}

embassy_crypto::rng_impl!(KernelRng);
