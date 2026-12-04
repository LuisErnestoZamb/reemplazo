#![forbid(unsafe_code)]

//! Print the compiled parent-frame cap and the inventory its inputs require.
//!
//! This is the host-consumable seam for `user/stdpal/alloc-harness/run.py`.
//! Keeping the calculation here avoids pinning Python to the source spelling of
//! a `const fn` expression while still detecting a cap that drifts from it.

use mmpolicy::{
    MAX_SURFACE_SPAN_BYTES, MAX_TABLE_FRAMES_PER_PROCESS, MAX_WINDOW_SPAN,
    max_table_frames_for_adjacent_spans,
};

fn main() {
    let required = max_table_frames_for_adjacent_spans(MAX_WINDOW_SPAN, MAX_SURFACE_SPAN_BYTES)
        .unwrap_or(usize::MAX);
    println!("MAX_TABLE_FRAMES_PER_PROCESS={MAX_TABLE_FRAMES_PER_PROCESS}");
    println!("MAX_TABLE_FRAMES_REQUIRED={required}");
}
