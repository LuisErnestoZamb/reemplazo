//! Link fixture for Rust's own `core` + `alloc` sources.
//!
//! This is deliberately `no_std`: it does not emulate a std PAL. A small
//! process-lifetime bump heap makes the linked `Vec`/`String` code concrete;
//! runtime execution is outside this toolchain-only proof.
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::fmt::Write as _;
use core::sync::atomic::{AtomicUsize, Ordering};

core::arch::global_asm!(include_str!("../start.S"), options(att_syntax));

const HEAP_SIZE: usize = 16 * 1024;

struct BumpAllocator;

static NEXT: AtomicUsize = AtomicUsize::new(0);
static RW_SENTINEL: AtomicUsize = AtomicUsize::new(42);

// The linker script folds this input section into .data. Keeping a genuinely
// uninitialized input here proves that no separate .bss output section appears.
#[unsafe(link_section = ".bss.heap")]
static mut HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];

#[global_allocator]
static ALLOCATOR: BumpAllocator = BumpAllocator;

// SAFETY: successful allocations are disjoint, suitably aligned ranges in HEAP.
// NEXT never exceeds HEAP_SIZE, and compare_exchange reserves each range before
// its address is returned. Memory is reclaimed only at process exit; dealloc is
// intentionally a no-op for this bounded, non-production link fixture.
unsafe impl GlobalAlloc for BumpAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let base = core::ptr::addr_of_mut!(HEAP).cast::<u8>() as usize;
        let mut current = NEXT.load(Ordering::Relaxed);
        loop {
            let Some((start, end)) = allocation_range(base, current, layout) else {
                return core::ptr::null_mut();
            };
            match NEXT.compare_exchange_weak(current, end, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return (base + start) as *mut u8,
                Err(observed) => current = observed,
            }
        }
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

fn allocation_range(base: usize, current: usize, layout: Layout) -> Option<(usize, usize)> {
    let address = base.checked_add(current)?;
    let aligned = address.checked_add(layout.align() - 1)? & !(layout.align() - 1);
    let start = aligned.checked_sub(base)?;
    let end = start.checked_add(layout.size())?;
    (end <= HEAP_SIZE).then_some((start, end))
}

/// Called by `_start` with the kernel-provided, aligned user stack.
#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    let mut values = Vec::new();
    values.extend_from_slice(&[3_u32, 5, 8, 13]);

    let mut report = String::new();
    for value in &values {
        if write!(&mut report, "{value},").is_err() {
            exit(3);
        }
    }
    let sum = values.iter().copied().sum::<u32>();
    let sentinel = RW_SENTINEL.fetch_add(1, Ordering::Relaxed);
    let success = sum == 29 && report == "3,5,8,13," && sentinel == 42;
    exit(if success { 0 } else { 1 })
}

fn exit(code: i32) -> ! {
    // SAFETY: syscall 1 is the established ring-3 exit ABI; rdi carries the
    // status. No pointers or Rust stack operands cross the privilege boundary.
    unsafe {
        core::arch::asm!(
            "int 0x80",
            in("rax") 1_u64,
            in("rdi") code as i64,
            options(nostack),
        );
    }
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    exit(2)
}
