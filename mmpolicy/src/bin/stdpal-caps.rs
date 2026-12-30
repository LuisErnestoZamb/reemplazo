#![forbid(unsafe_code)]

//! Print the compiled limits, and the inventory that the parent-frame cap needs.
//!
//! This is the host-consumable seam for `user/stdpal/alloc-harness/run.py`.
//! Keeping the calculation here avoids pinning Python to the source spelling of
//! a `const fn` expression while still detecting a cap that drifts from it.

use mmpolicy::budget::MIN_PROCESS_PAGES;
use mmpolicy::{
    MAX_MAPPING_BYTES, MAX_SURFACE_SPAN_BYTES, MAX_TABLE_FRAMES_PER_PROCESS, MAX_WINDOW_SPAN,
    max_table_frames_for_adjacent_spans,
};

fn main() {
    let required = max_table_frames_for_adjacent_spans(MAX_WINDOW_SPAN, MAX_SURFACE_SPAN_BYTES)
        .unwrap_or(usize::MAX);
    println!("MAX_TABLE_FRAMES_PER_PROCESS={MAX_TABLE_FRAMES_PER_PROCESS}");
    println!("MAX_TABLE_FRAMES_REQUIRED={required}");
    println!("MIN_PROCESS_PAGES={MIN_PROCESS_PAGES}");
    println!("MAX_MAPPING_BYTES={MAX_MAPPING_BYTES}");
    println!("MAX_WINDOW_SPAN={MAX_WINDOW_SPAN}");
}
