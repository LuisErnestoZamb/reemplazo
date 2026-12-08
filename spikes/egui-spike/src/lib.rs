//! egui Feasibility Spike — can egui's primitive rendering work on ring-3?
//!
//! This is a proof-of-concept spike to test if egui's `epaint` crate can
//! render to our GPUI canvas. The investigation addresses:
//! 1. Can epaint build for x86_64-unknown-none with our patched std?
//! 2. Can we bridge epaint's ClippedPrimitive meshes to our Canvas?
//! 3. Can we paint a minimal egui window with text + button?

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_code)]

// Re-export epaint types we need for the bridge
pub use epaint::{Mesh, Vertex, Primitive, ClippedPrimitive, Color32, Pos2};

/// **BLOCKER FOUND**: epaint's dependency chain requires `std`
///
/// The `ab_glyph_rasterizer` crate (dependency of epaint) is NOT `no_std` compatible:
/// - Uses `std::vec::Vec` for glyph bitmaps
/// - Uses `std::sync::Once` for global state
/// - Uses `is_x86_feature_detected!` intrinsic (requires std/core/arch::is_x86_feature_detected)
/// - Has `#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]` on non-core types
///
/// Additionally, epaint's default features include `default_fonts` which brings in
/// epaint's own font loading system that also requires std.
///
/// **WORKAROUND**: Use our existing `fontkit` crate (which IS no_std compatible)
/// for font rasterization, and implement a minimal bridge that:
/// 1. Creates meshes from egui shapes using the mesh API only (no font system)
/// 2. Renders text via fontkit -> rasterize -> upload as texture
/// 3. Binds textures to meshes and renders to Canvas

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Test that epaint vertices can be constructed with f32 coords
    /// This is key since egui uses f32 points while our Canvas uses i32 pixels
    #[test]
    fn test_vertex_construction() {
        // egui Vertex uses f32 for position
        let v = Vertex {
            pos: Pos2::new(10.0, 20.0),
            uv: Pos2::new(0.0, 0.0),
            color: Color32::from_rgb(0, 0, 255), // blue
        };
        
        // Verify we can construct it
        assert!(v.pos.x > 0.0);
        assert!(v.pos.y > 0.0);
    }

    /// Test that we can create a simple quad mesh (egui's rect-only fast path)
    /// Note: epaint uses indexed meshes - 4 vertices + 6 indices = 2 triangles
    #[test]
    fn test_quad_mesh() {
        // egui's epaint tessellation produces axis-aligned quads
        // for simple UI elements like button backgrounds
        let mut mesh = Mesh::default();
        
        // Add a simple quad at (10, 20) with size (100, 50)
        let rect = epaint::Rect::from_min_max(
            Pos2::new(10.0, 20.0),
            Pos2::new(110.0, 70.0),
        );
        
        // egui provides helper methods to add shapes
        mesh.add_rect_with_uv(
            rect,
            epaint::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), // UV covers entire texture
            Color32::from_rgb(0x00, 0xAA, 0xFF), // light blue
        );
        
        // epaint uses indexed triangles: 4 vertices for a quad + 6 indices for 2 triangles
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.indices.len(), 6);
        
        // Verify pixel coordinates convert correctly
        for v in &mesh.vertices {
            assert!(v.pos.x >= 0.0 && v.pos.x < 1280.0);
            assert!(v.pos.y >= 0.0 && v.pos.y < 800.0);
        }
    }

    /// Test that we can create a mesh with rects
    /// This is the critical path for bridging egui to our Canvas
    #[test]
    fn test_mesh_with_colored_rect() {
        // Create a simple mesh representing a solid color rectangle
        let mut mesh = Mesh::default();
        
        // 100x50 pixel rectangle at (0, 0)
        let rect = epaint::Rect::from_min_max(
            Pos2::new(0.0, 0.0),
            Pos2::new(100.0, 50.0),
        );
        
        mesh.add_colored_rect(rect, Color32::from_rgba_unmultiplied(0xAA, 0x00, 0xAA, 0xFF)); // magenta
        
        // epaint uses indexed triangles: 4 vertices for a quad + 6 indices for 2 triangles
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.indices.len(), 6);
    }

    /// Test Color32 can represent our 0x00RRGGBB format
    /// Our Canvas expects 0x00RRGGBB format (alpha dropped)
    #[test]
    fn test_color_conversion() {
        // Color32 is ARGB (alpha first), but our Canvas is 0x00RRGGBB
        let color = Color32::from_rgb(0x1E, 0x24, 0x30); // our BG color
        
        // Verify we can convert to the format our Canvas expects
        // Our Canvas::fill_rect uses Rgba::to_rgb() which returns 0x00RRGGBB
        let rgb = (color.r() as u32) << 16 | (color.g() as u32) << 8 | color.b() as u32;
        assert_eq!(rgb, 0x001E2430);
    }

    /// Test that we can iterate over mesh vertices for rasterization
    /// This is the key step for bridging epaint to our Canvas
    #[test]
    fn test_vertex_iteration() {
        let mut mesh = Mesh::default();
        
        mesh.add_colored_rect(
            epaint::Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(50.0, 50.0)),
            Color32::RED,
        );
        
        // Check we can iterate vertices - epaint uses indexed triangles
        // So we need to iterate indices and dereference vertices
        let mut visited_vertices = HashSet::new();
        for idx in &mesh.indices {
            visited_vertices.insert(*idx);
        }
        
        // For 4 vertices with 6 indices (2 triangles), we should visit all 4
        assert_eq!(visited_vertices.len(), 4);
        assert!(visited_vertices.contains(&0));
        assert!(visited_vertices.contains(&1));
        assert!(visited_vertices.contains(&2));
        assert!(visited_vertices.contains(&3));
        
        // Also verify all vertices have valid coordinates
        for vertex in &mesh.vertices {
            assert!(vertex.pos.x.is_finite());
            assert!(vertex.pos.y.is_finite());
            // epaint colors are RGBA in 0xRRGGBBAA format internally (Color32 struct)
            let _ = vertex.color.a(); // just verify the field exists
        }
    }

    /// Test the critical rendering path: convert epaint vertices to our Canvas format
    /// This simulates what the bridge would do
    #[test]
    fn test_vertex_to_pixels() {
        let mut mesh = Mesh::default();
        
        // Create a 10x10 red square at (100, 100)
        mesh.add_colored_rect(
            epaint::Rect::from_min_max(Pos2::new(100.0, 100.0), Pos2::new(110.0, 110.0)),
            Color32::RED,
        );
        
        // Simulate what the bridge would do: iterate indexed triangles
        // and rasterize to our u32 0x00RRGGBB format
        // Note: We can't allocate 1MB on the test stack, so we just verify the color conversion
        // In production, this would go through Canvas::fill_rect or similar
        
        // Process triangles (indices are in groups of 3)
        for chunk in mesh.indices.chunks(3) {
            // Get the 3 vertices for this triangle
            let v0 = &mesh.vertices[chunk[0] as usize];
            
            // Convert epaint Color32 (sRGBA) to our Canvas 0x00RRGGBB format
            let rgb = (v0.color.r() as u32) << 16 
                    | (v0.color.g() as u32) << 8 
                    | v0.color.b() as u32;
            
            // For a real rasterizer, we'd fill pixels inside the triangle
            // Here we just verify the color conversion works
            assert_eq!(rgb, 0x00FF0000); // RED in 0x00RRGGBB format
        }
    }
}