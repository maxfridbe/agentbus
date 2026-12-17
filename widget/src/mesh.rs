//! 3D models (STL, binary or text; OBJ) in the viewer: read into triangles, and drawn here in Rust - a depth buffer,
//! each face lit by how it faces the light - into a picture the viewer shows; turned, moved and zoomed by the viewer.

use std::path::Path;

/// Past this many triangles a model is not read whole: the rest left out (a viewer, not a slicer)
const MAX_TRIS: usize = 4_000_000;

pub(crate) struct Model {
    /// the triangles' corners, three per triangle, made Y-up and centred on the origin
    pub v: Vec<[f32; 3]>,
    /// how far its farthest corner is from the centre
    pub radius: f32,
    /// its size along X, Y, Z (as it came: STL Z-up)
    pub size: [f32; 3],
    /// the file's up was Z (STL)
    pub z_up: bool,
    pub kind: &'static str,
}

impl Model {
    pub fn tris(&self) -> usize {
        self.v.len() / 3
    }
}

pub(crate) fn is_model(p: &Path) -> bool {
    matches!(p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref(), Some("stl" | "obj"))
}

pub(crate) fn load(p: &Path) -> Option<Model> {
    let bytes = std::fs::read(p).ok()?;
    let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
    let (v, z_up, kind) = if ext == "stl" { (stl(&bytes)?, true, "STL") } else { (obj(&bytes)?, false, "OBJ") };
    finish(v, z_up, kind)
}

fn finish(mut v: Vec<[f32; 3]>, z_up: bool, kind: &'static str) -> Option<Model> {
    v.truncate(v.len() / 3 * 3);
    if v.is_empty() {
        return None;
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in &v {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
    let mut radius = 0f32;
    for p in &mut v {
        let q = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        // Z-up (STL, as printers have it) turned Y-up: what is up stands up
        *p = if z_up { [q[0], q[2], -q[1]] } else { q };
        radius = radius.max((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt());
    }
    Some(Model { v, radius: radius.max(1e-6), size, z_up, kind })
}

fn stl(b: &[u8]) -> Option<Vec<[f32; 3]>> {
    // binary: an 80-byte header, the count, 50 bytes a triangle (a file that says "solid" may still be binary)
    if b.len() >= 84 {
        let n = u32::from_le_bytes([b[80], b[81], b[82], b[83]]) as usize;
        if n > 0 && 84 + n * 50 == b.len() {
            let mut v = Vec::with_capacity(n.min(MAX_TRIS) * 3);
            for t in b[84..].chunks_exact(50).take(MAX_TRIS) {
                for k in 0..3 {
                    let at = 12 + k * 12;
                    let f = |o: usize| f32::from_le_bytes([t[at + o], t[at + o + 1], t[at + o + 2], t[at + o + 3]]);
                    v.push([f(0), f(4), f(8)]);
                }
            }
            return Some(v);
        }
    }
    let text = std::str::from_utf8(b).ok()?;
    let mut v = Vec::new();
    for line in text.lines() {
        let mut w = line.split_whitespace();
        if w.next() == Some("vertex") {
            let p: Vec<f32> = w.take(3).filter_map(|s| s.parse().ok()).collect();
            if p.len() == 3 {
                v.push([p[0], p[1], p[2]]);
                if v.len() >= MAX_TRIS * 3 {
                    break;
                }
            }
        }
    }
    Some(v)
}

fn obj(b: &[u8]) -> Option<Vec<[f32; 3]>> {
    let text = String::from_utf8_lossy(b);
    let mut pts: Vec<[f32; 3]> = Vec::new();
    let mut v = Vec::new();
    for line in text.lines() {
        let mut w = line.split_whitespace();
        match w.next() {
            Some("v") => {
                let p: Vec<f32> = w.take(3).filter_map(|s| s.parse().ok()).collect();
                if p.len() == 3 {
                    pts.push([p[0], p[1], p[2]]);
                }
            }
            Some("f") => {
                // "a", "a/t", "a//n", "a/t/n"; negative counts back from the last; more than three a fan
                let idx: Vec<usize> = w
                    .filter_map(|s| s.split('/').next()?.parse::<i64>().ok())
                    .filter_map(|i| if i > 0 { Some(i as usize - 1) } else if i < 0 { pts.len().checked_sub((-i) as usize) } else { None })
                    .filter(|&i| i < pts.len())
                    .collect();
                for k in 1..idx.len().saturating_sub(1) {
                    v.extend([pts[idx[0]], pts[idx[k]], pts[idx[k + 1]]]);
                }
                if v.len() >= MAX_TRIS * 3 {
                    break;
                }
            }
            _ => {}
        }
    }
    Some(v)
}

/// How it is looked at: turned (yaw about up, pitch up/down, radians), zoomed (1: it fits), moved (px)
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Cam {
    pub yaw: f64,
    pub pitch: f64,
    pub zoom: f64,
    pub pan: (f64, f64),
}

impl Default for Cam {
    fn default() -> Self {
        Cam { yaw: -0.6, pitch: 0.45, zoom: 1.0, pan: (0.0, 0.0) }
    }
}

/// The model drawn into w x h pixels (BGRA, premultiplied: Cairo's), `scale` pixels to the viewer's px; its colour
/// lit, the rest left clear
pub(crate) fn render(m: &Model, w: usize, h: usize, scale: f64, cam: Cam, col: (f64, f64, f64)) -> Vec<u8> {
    let mut px = vec![0u8; w * h * 4];
    let mut depth = vec![f32::INFINITY; w * h];
    if w == 0 || h == 0 {
        return px;
    }
    let (sy, cy) = (cam.yaw.sin() as f32, cam.yaw.cos() as f32);
    let (sp, cp) = (cam.pitch.sin() as f32, cam.pitch.cos() as f32);
    // fits: the model's sphere in the smaller side, a margin round it
    let fit = (w.min(h) as f32 * 0.42 / m.radius) * cam.zoom as f32;
    let (ox, oy) = (w as f32 / 2.0 + (cam.pan.0 * scale) as f32, h as f32 / 2.0 + (cam.pan.1 * scale) as f32);
    // a little perspective: the eye 3.5 radii away
    let eye = m.radius * 3.5;
    let proj = |p: &[f32; 3]| -> [f32; 3] {
        let x1 = p[0] * cy + p[2] * sy;
        let z1 = -p[0] * sy + p[2] * cy;
        let y2 = p[1] * cp - z1 * sp;
        let z2 = p[1] * sp + z1 * cp;
        let k = eye / (eye - z2).max(eye * 0.05);
        [ox + x1 * fit * k, oy - y2 * fit * k, -z2]
    };
    // the light: over the eye's shoulder
    let l = {
        let l = [-0.35f32, 0.55, 0.75];
        let n = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
        [l[0] / n, l[1] / n, l[2] / n]
    };
    let base = [col.2 as f32, col.1 as f32, col.0 as f32];
    for t in m.v.chunks_exact(3) {
        let (a, b, c) = (proj(&t[0]), proj(&t[1]), proj(&t[2]));
        // the face's normal, in view space (screen y down, so flipped); either side lit (STL normals are not trusted)
        let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let nl = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if nl == 0.0 {
            continue;
        }
        let n = [n[0] / nl, -n[1] / nl, -n[2] / nl];
        let lit = (n[0] * l[0] + n[1] * l[1] + n[2] * l[2]).abs();
        let shade = 0.22 + 0.78 * lit;
        let rgb = [(base[0] * shade * 255.0) as u8, (base[1] * shade * 255.0) as u8, (base[2] * shade * 255.0) as u8];
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area.abs() < 1e-9 {
            continue;
        }
        let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.0) as i64;
        let x1 = a[0].max(b[0]).max(c[0]).ceil().min(w as f32 - 1.0) as i64;
        let y0 = a[1].min(b[1]).min(c[1]).floor().max(0.0) as i64;
        let y1 = a[1].max(b[1]).max(c[1]).ceil().min(h as f32 - 1.0) as i64;
        if x0 > x1 || y0 > y1 {
            continue;
        }
        let inv = 1.0 / area;
        for y in y0..=y1 {
            let fy = y as f32 + 0.5;
            for x in x0..=x1 {
                let fx = x as f32 + 0.5;
                let w0 = ((b[0] - fx) * (c[1] - fy) - (b[1] - fy) * (c[0] - fx)) * inv;
                let w1 = ((c[0] - fx) * (a[1] - fy) - (c[1] - fy) * (a[0] - fx)) * inv;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * a[2] + w1 * b[2] + w2 * c[2];
                let i = y as usize * w + x as usize;
                if z < depth[i] {
                    depth[i] = z;
                    px[i * 4..i * 4 + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
            }
        }
    }
    px
}

/// Where the axes point on the screen (X, Y, Z as the file has them: STL's Z up), for the little compass in a corner
pub(crate) fn axes(cam: Cam, z_up: bool) -> [(f64, f64); 3] {
    let (sy, cy) = (cam.yaw.sin(), cam.yaw.cos());
    let (sp, cp) = (cam.pitch.sin(), cam.pitch.cos());
    let dir = |p: [f64; 3]| {
        let p = if z_up { [p[0], p[2], -p[1]] } else { p };
        let x1 = p[0] * cy + p[2] * sy;
        let z1 = -p[0] * sy + p[2] * cy;
        let y2 = p[1] * cp - z1 * sp;
        (x1, -y2)
    };
    [dir([1.0, 0.0, 0.0]), dir([0.0, 1.0, 0.0]), dir([0.0, 0.0, 1.0])]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_stl_both_ways_and_obj() {
        let tri = [[0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 1.0]];
        let mut bin = vec![0u8; 80];
        bin.extend(1u32.to_le_bytes());
        bin.extend([0u8; 12]);
        for p in tri {
            for c in p {
                bin.extend(c.to_le_bytes());
            }
        }
        bin.extend([0u8; 2]);
        assert_eq!(stl(&bin).unwrap().len(), 3);
        let ascii = "solid x\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 1\nendloop\nendfacet\nendsolid x\n";
        assert_eq!(stl(ascii.as_bytes()).unwrap(), tri.to_vec());
        let o = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1/1/1 2/2/2 3/3/3 4/4/4\nf -1 -2 -3\n";
        assert_eq!(obj(o.as_bytes()).unwrap().len(), 9);
        let m = finish(stl(&bin).unwrap(), true, "STL").unwrap();
        let px = render(&m, 64, 64, 1.0, Cam::default(), (1.0, 0.6, 0.2));
        assert!(px.chunks_exact(4).any(|p| p[3] == 255), "something drawn");
    }
}
