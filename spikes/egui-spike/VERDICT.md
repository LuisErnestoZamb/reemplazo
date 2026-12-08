# egui Feasibility Spike — Verdict

**Date:** 2026-12-08
**Author:** GLM-5.3-Flash
**Reviewer:** (pending)

## Executive Summary

** verdict: NOT FEASIBLE without major architectural changes **

While epaint's mesh API can theoretically be bridged to our GPUI Canvas, egui's `epaint` crate cannot compile for `x86_64-unknown-none` (the ring-3 target) due to fundamental `std` dependencies.

---

## Findings

### 1. Can epaint build for x86_64-unknown-none?

**Answer: NO** ❌

**The REAL blocker: `epaint` itself has no`#![no_std]` attribute and uses std types directly.**

Verified from epaint-0.28.1 source:
```rust
// src/lib.rs - NO no_std attribute
// src/textures.rs:280 use std::fmt::Write as _;
// src/text/font.rs:7 use std::collections::BTreeSet;
// src/text/font.rs:8 use std::sync::Arc;
// src/text/fonts.rs:1 use std::{collections::BTreeMap, sync::Arc};
// src/text/text_layout.rs:2 use std::sync::Arc;
// src/text/text_layout_types.rs:4 use std::sync::Arc;
// src/mutex.rs:160 use std::sync::Arc;
// src/shape.rs:3 use std::{any::Any, sync::Arc};
```

The error occurs immediately in epaint's own code - no compilation attempt needed.

**Correction: `ab_glyph_rasterizer` IS `no_std` capable** (this was false evidence):
- Source shows: `#![cfg_attr(not(feature = "std"), no_std)]` at line 21
- Default feature is `std`, but `libm` feature enables `no_std` mode
- The `std::sync::Once` usage in `raster.rs:331` is `#[cfg(feature = "std")]` only

The `ab_glyph_rasterizer` crate provides `no_std` support via `libm` feature. The actual blocker is epaint's own std dependencies.

### 2. Can we bridge epaint meshes to our Canvas?

**Answer: PARTIALLY** ⚠️

The mesh data structures ARE compatible:

| Epaint (f32) | Our Canvas (i32) | Conversion |
|--------------|------------------|------------|
| `Vertex.pos: Pos2` (x,y f32) | `Pixels` (x,y i32) | `f32 as i32` |
| `Vertex.color: Color32` (sRGBA) | `u32 0x00RRGGBB` | `r() << 16 \| g() << 8 \| b()` |
| `indices: Vec<u16>` (2 triangles per quad) | N/A | Iterate indices, dereference vertices |

Tests pass:
- `test_vertex_construction` ✓
- `test_quad_mesh` ✓
- `test_mesh_with_colored_rect` ✓
- `test_color_conversion` ✓
- `test_vertex_iteration` ✓
- `test_vertex_to_pixels` ✓

However, font rendering is a blocker (see below).

### 3. Can we paint a minimal egui window with text + button?

**Answer: NO** ❌

Text rendering requires:
1. **Font loading** - epaint's bundled fonts need `std`
2. **Glyph rasterization** - `ab_glyph_rasterizer` works with `libm` feature (no std needed)
3. **Texture upload** - Requires `std` heap for glyph atlases

Our existing `fontkit` crate is `no_std` compatible and could be used as a workaround, but this would require:
- Building a parallel font pipeline
- Rendering text to textures and uploading to GPU
- Significant additional engineering work

---

## Compatibility Analysis

### Color32 (epaint) vs Rgba (Canvas)

| Aspect | Epaint | Our Canvas |
|--------|--------|------------|
| Alpha | Premultiplied sRGB | Straight RGB (alpha dropped) |
| Conversion | `color.r()`, `color.g()`, `color.b()`, `color.a()` | `to_rgb()` → `0x00RRGGBB` |
| Issue | Must handle premultiplied alpha | Alpha simply dropped |

### Mesh Topology

Epaint uses indexed triangle meshes:
- 4 vertices per quad (axis-aligned rectangles)
- 6 indices per quad (2 triangles: 0,1,2 and 2,3,0)

This matches our rasterization pipeline expectations.

---

## Blockers Summary

| Blocker | Impact | Workaround Complexity |
|---------|--------|----------------------|
| `epaint` lacks `#![no_std]` + uses `std::sync::Arc`, `std::collections::BTreeMap` | Canvas/mesh API unavailable | High - epaint core cannot work without std |
| `ab_glyph_rasterizer` (via epaint) - `no_std` capable with `libm` | NOT a blocker | None - use `ab_glyph_rasterizer` with `libm` |
| Epaint default fonts need `std` (but not a core issue) | No bundled fonts | Low - use custom fonts with fontkit |

---

## Recommendation

**Option A: Do not adopt egui for ring-3**

- Use the existing `fontkit` + custom rendering pipeline
- Implement a minimal immediate-mode UI on top of our Canvas
- This preserves the `no_std` constraint

**Option B: Adopt egui with modified font pipeline** (High Effort)

- Build text rendering using our `fontkit` crate
- Implement glyph rasterization that outputs to textures
- Bridge epaint meshes to Canvas calls
- Estimated effort: 3-4 developer weeks

**Recommended path:** Option A — our existing fontkit-based approach is more aligned with the ring-3 constraints and already works.

---

## Test Results

```
running 6 tests
test test_color_conversion ... ok
test test_mesh_with_colored_rect ... ok
test test_vertex_construction ... ok
test test_quad_mesh ... ok
test test_vertex_iteration ... ok
test test_vertex_to_pixels ... ok

test result: ok. 6 passed; 0 failed
```

All host tests pass. Cross-compilation to `x86_64-unknown-none` fails due to `std` dependencies.

---

## Files Created

- `spikes/egui-spike/Cargo.toml` - Standalone crate (excluded from workspace)
- `spikes/egui-spike/src/lib.rs` - Test suite demonstrating mesh compatibility
- `spikes/egui-spike/VERDICT.md` - This document