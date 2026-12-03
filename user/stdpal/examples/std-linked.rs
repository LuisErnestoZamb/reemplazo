//! Opt-in link fixture for upstream `std`, patched for Reemplazo.
//!
//! Build this example explicitly with `-Z build-std=std,panic_abort`. It is not
//! part of the default `core,alloc` fixture build. The S0 allocator still
//! returns null, so executing the allocation-using body is not a runtime proof.
#![feature(restricted_std)]
#![no_main]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::string::String;
use std::vec::Vec;

/// Called directly by the fixture-specific `ENTRY(main)` linker command.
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
    let mut sums = HashMap::new();
    sums.insert("sum", sum);
    let selected = sums.get("sum").copied().unwrap_or(0);
    let rendered = format!("{report}{selected}");
    exit(if rendered == "3,5,8,13,29" { 0 } else { 1 })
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
