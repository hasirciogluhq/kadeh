//! The animated test scene: a GRID x GRID grid of quads whose corners move on the CPU every frame.
//! Pure, so it is unit tested on the host.

/// Quads per side.
pub const GRID: usize = 128;
/// Two triangles of three vertices per quad.
pub const VERTICES: usize = GRID * GRID * 6;

/// Interleaved vertex: clip-space xy position and rgb colour, all f32, no padding.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertex {
    pub pos: [f32; 2],
    pub color: [f32; 3],
}

pub const VERTEX_SIZE: usize = std::mem::size_of::<Vertex>();

/// Fills `out` with the scene at time `t` (seconds). `out` is cleared first and reused across frames.
pub fn build(t: f32, out: &mut Vec<Vertex>) {
    out.clear();
    out.reserve(VERTICES);
    let cells = GRID as f32;
    let corner = |i: usize, j: usize| -> Vertex {
        let x = -1.0 + 2.0 * i as f32 / cells;
        let y = -1.0 + 2.0 * j as f32 / cells;
        let px = x + 0.02 * (10.0 * y + 2.0 * t).sin();
        let py = y + 0.02 * (10.0 * x + 2.0 * t).cos();
        let color = [
            0.5 + 0.5 * (3.0 * x + t).sin(),
            0.5 + 0.5 * (3.0 * y + 1.3 * t).sin(),
            0.5 + 0.5 * (2.0 * (x + y) - 0.7 * t).sin(),
        ];
        Vertex { pos: [px, py], color }
    };
    for j in 0..GRID {
        for i in 0..GRID {
            let a = corner(i, j);
            let b = corner(i + 1, j);
            let c = corner(i, j + 1);
            let d = corner(i + 1, j + 1);
            out.extend_from_slice(&[a, b, d, a, d, c]);
        }
    }
}

/// Views the vertices as raw bytes for upload.
pub fn as_bytes(vertices: &[Vertex]) -> &[u8] {
    // SAFETY: Vertex is repr(C) and contains only f32 values, so there is no padding and every
    // byte is initialised. The length is the size of the slice in bytes.
    unsafe { std::slice::from_raw_parts(vertices.as_ptr().cast::<u8>(), std::mem::size_of_val(vertices)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_layout_is_20_bytes() {
        assert_eq!(VERTEX_SIZE, 20);
    }

    #[test]
    fn build_fills_all_vertices_with_valid_colours() {
        let mut v = Vec::new();
        build(0.25, &mut v);
        assert_eq!(v.len(), VERTICES);
        assert_eq!(as_bytes(&v).len(), VERTICES * VERTEX_SIZE);
        assert!(v.iter().all(|x| x.color.iter().all(|c| (0.0..=1.0).contains(c))));
    }

    #[test]
    fn build_changes_with_time() {
        let mut a = Vec::new();
        let mut b = Vec::new();
        build(0.0, &mut a);
        build(1.0, &mut b);
        assert_ne!(a[0], b[0]);
    }
}
