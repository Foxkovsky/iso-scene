//! Triangulatable polygon faces for the primitives.
//!
//! Faces are generated in object-local coordinates and include back faces;
//! each backend rasterizes them with its own depth convention and z-buffer.

#![allow(clippy::many_single_char_names)]

use std::f64::consts::PI;

use scene_core::Primitive;

/// A flat polygon with a normal and an outline flag.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshFace {
    pub points: Vec<[f64; 3]>,
    pub normal: [f64; 3],
    pub outline: bool,
}

/// Generate faces for one primitive in local coordinates.
#[must_use]
pub fn primitive_faces(primitive: &Primitive) -> Vec<MeshFace> {
    match primitive {
        Primitive::Box { at, size, bevel } => {
            if *bevel > 0.0 {
                beveled_box_faces(*at, *size, *bevel)
            } else {
                box_faces(*at, *size)
            }
        }
        Primitive::Cyl { at, radius, height } => cylinder_faces(*at, *radius, *height),
        Primitive::Sphere { at, radius } => sphere_faces(*at, *radius),
        Primitive::SlantBox { at, size, offset } => slant_box_faces(*at, *size, *offset),
        Primitive::SlantCyl {
            at,
            radius,
            height,
            offset,
        } => slant_cylinder_faces(*at, *radius, *height, *offset),
        Primitive::Ramp { at, size, rise } => ramp_faces(*at, *size, *rise),
        Primitive::Decal { corners, .. } => {
            let mut faces = Vec::new();
            add_face(&mut faces, corners.to_vec(), false);
            faces
        }
    }
}

/// Round the edges of an unchamfered box without changing its footprint.
/// Face grids share the same samples at seams. Suppress the internal wireframe.
#[must_use]
pub fn surface_faces(primitive: &Primitive, radius: f64) -> Vec<MeshFace> {
    if radius <= 0.0 || !radius.is_finite() {
        return primitive_faces(primitive);
    }
    let (at, size, offset) = match *primitive {
        Primitive::Box {
            at,
            size,
            bevel: 0.0,
        } => (at, size, [0.0; 2]),
        Primitive::SlantBox { at, size, offset } => (at, size, offset),
        _ => return primitive_faces(primitive),
    };
    let r = size.iter().fold(radius, |a, b| a.min(b * 0.5));
    if r <= 0.0 {
        return primitive_faces(primitive);
    }
    let grid = size.map(|s| [0.0, r * 0.5, r, s - r, s - r * 0.5, s]);
    let mut faces = Vec::with_capacity(150);
    for axis in 0..3 {
        let u = (axis + 1) % 3;
        let v = (axis + 2) % 3;
        for side in [0, 5] {
            let vertex = |i: usize, j: usize| {
                let mut p = [0.0; 3];
                p[axis] = grid[axis][side];
                p[u] = grid[u][i];
                p[v] = grid[v][j];
                let center: [f64; 3] = std::array::from_fn(|k| p[k].clamp(r, size[k] - r));
                let delta: [f64; 3] = std::array::from_fn(|k| p[k] - center[k]);
                let scale = r / delta.iter().map(|x| x * x).sum::<f64>().sqrt();
                let mut q: [f64; 3] = std::array::from_fn(|k| center[k] + delta[k] * scale);
                for k in 0..2 {
                    q[k] += offset[k] * (q[2] / size[2]);
                }
                std::array::from_fn(|k| at[k] + q[k])
            };
            for i in 0..5 {
                for j in 0..5 {
                    let mut points = vec![
                        vertex(i, j),
                        vertex(i + 1, j),
                        vertex(i + 1, j + 1),
                        vertex(i, j + 1),
                    ];
                    if side == 0 {
                        points.reverse();
                    }
                    add_face(&mut faces, points, false);
                }
            }
        }
    }
    faces
}

fn box_faces(at: [f64; 3], size: [f64; 3]) -> Vec<MeshFace> {
    let [x, y, z] = at;
    let [w, d, h] = size;
    let (x1, y1, z1) = (x + w, y + d, z + h);
    let mut faces = Vec::new();
    add_face(
        &mut faces,
        vec![[x, y, z1], [x1, y, z1], [x1, y1, z1], [x, y1, z1]],
        true,
    );
    add_face(
        &mut faces,
        vec![[x1, y, z], [x1, y1, z], [x1, y1, z1], [x1, y, z1]],
        true,
    );
    add_face(
        &mut faces,
        vec![[x1, y1, z], [x, y1, z], [x, y1, z1], [x1, y1, z1]],
        true,
    );
    add_face(
        &mut faces,
        vec![[x, y, z], [x, y1, z], [x1, y1, z], [x1, y, z]],
        true,
    );
    add_face(
        &mut faces,
        vec![[x, y, z], [x, y, z1], [x, y1, z1], [x, y1, z]],
        true,
    );
    add_face(
        &mut faces,
        vec![[x, y, z], [x1, y, z], [x1, y, z1], [x, y, z1]],
        true,
    );
    faces
}

fn beveled_box_faces([x, y, z]: [f64; 3], [w, d, h]: [f64; 3], bevel: f64) -> Vec<MeshFace> {
    let ring = |inset: f64, height: f64| {
        [
            [x + inset, y + inset, z + height],
            [x + w - inset, y + inset, z + height],
            [x + w - inset, y + d - inset, z + height],
            [x + inset, y + d - inset, z + height],
        ]
    };
    let bottom = ring(0.0, 0.0);
    let shoulder = ring(0.0, h - bevel);
    let top = ring(bevel, h);
    let mut faces = Vec::with_capacity(10);
    add_face(&mut faces, top.to_vec(), true);
    add_face(&mut faces, bottom.iter().rev().copied().collect(), true);
    for (lo, hi) in [(&bottom, &shoulder), (&shoulder, &top)] {
        for i in 0..4 {
            let j = (i + 1) % 4;
            add_face(&mut faces, vec![lo[i], lo[j], hi[j], hi[i]], true);
        }
    }
    faces
}

fn cylinder_faces(at: [f64; 3], radius: f64, height: f64) -> Vec<MeshFace> {
    const SEGMENTS: usize = 48;
    let mut bottom = Vec::with_capacity(SEGMENTS);
    let mut top = Vec::with_capacity(SEGMENTS);
    for segment in 0..SEGMENTS {
        #[allow(clippy::cast_precision_loss)]
        let angle = 2.0 * PI * segment as f64 / SEGMENTS as f64;
        let x = at[0] + radius * angle.cos();
        let y = at[1] + radius * angle.sin();
        bottom.push([x, y, at[2]]);
        top.push([x, y, at[2] + height]);
    }

    let mut faces = Vec::new();
    add_face(&mut faces, top.clone(), true);
    for index in 0..SEGMENTS {
        let next = (index + 1) % SEGMENTS;
        add_face(
            &mut faces,
            vec![bottom[index], bottom[next], top[next], top[index]],
            false,
        );
    }
    faces
}

fn sphere_faces(at: [f64; 3], radius: f64) -> Vec<MeshFace> {
    const RINGS: usize = 8;
    const SEGMENTS: usize = 16;
    let mut faces = Vec::new();
    for ring in 0..RINGS {
        #[allow(clippy::cast_precision_loss)]
        let lat0 = -PI / 2.0 + PI * ring as f64 / RINGS as f64;
        #[allow(clippy::cast_precision_loss)]
        let lat1 = -PI / 2.0 + PI * (ring + 1) as f64 / RINGS as f64;
        for segment in 0..SEGMENTS {
            #[allow(clippy::cast_precision_loss)]
            let lon0 = 2.0 * PI * segment as f64 / SEGMENTS as f64;
            #[allow(clippy::cast_precision_loss)]
            let lon1 = 2.0 * PI * (segment + 1) as f64 / SEGMENTS as f64;
            let points = vec![
                sphere_point(at, radius, lat0, lon0),
                sphere_point(at, radius, lat0, lon1),
                sphere_point(at, radius, lat1, lon1),
                sphere_point(at, radius, lat1, lon0),
            ];
            add_face(&mut faces, points, false);
        }
    }
    faces
}

fn sphere_point(at: [f64; 3], radius: f64, latitude: f64, longitude: f64) -> [f64; 3] {
    [
        at[0] + radius * latitude.cos() * longitude.cos(),
        at[1] + radius * latitude.cos() * longitude.sin(),
        at[2] + radius * latitude.sin(),
    ]
}

fn slant_box_faces(at: [f64; 3], size: [f64; 3], offset: [f64; 2]) -> Vec<MeshFace> {
    let [x, y, z] = at;
    let [w, d, h] = size;
    let bottom = vec![[x, y, z], [x + w, y, z], [x + w, y + d, z], [x, y + d, z]];
    let top = vec![
        [x + offset[0], y + offset[1], z + h],
        [x + w + offset[0], y + offset[1], z + h],
        [x + w + offset[0], y + d + offset[1], z + h],
        [x + offset[0], y + d + offset[1], z + h],
    ];
    prism_faces(&bottom, &top, true)
}

fn slant_cylinder_faces(at: [f64; 3], radius: f64, height: f64, offset: [f64; 2]) -> Vec<MeshFace> {
    const SEGMENTS: usize = 48;
    let mut bottom = Vec::with_capacity(SEGMENTS);
    let mut top = Vec::with_capacity(SEGMENTS);
    for segment in 0..SEGMENTS {
        #[allow(clippy::cast_precision_loss)]
        let angle = 2.0 * PI * segment as f64 / SEGMENTS as f64;
        let x = at[0] + radius * angle.cos();
        let y = at[1] + radius * angle.sin();
        bottom.push([x, y, at[2]]);
        top.push([x + offset[0], y + offset[1], at[2] + height]);
    }

    let mut faces = Vec::new();
    add_face(&mut faces, top.clone(), true);
    for index in 0..SEGMENTS {
        let next = (index + 1) % SEGMENTS;
        add_face(
            &mut faces,
            vec![bottom[index], bottom[next], top[next], top[index]],
            false,
        );
    }
    faces
}

fn ramp_faces(at: [f64; 3], size: [f64; 2], rise: [f64; 2]) -> Vec<MeshFace> {
    let [x, y, z] = at;
    let [w, d] = size;
    let bottom = vec![[x, y, z], [x + w, y, z], [x + w, y + d, z], [x, y + d, z]];
    let top = vec![
        [x, y, z + rise[0]],
        [x + w, y, z + rise[1]],
        [x + w, y + d, z + rise[1]],
        [x, y + d, z + rise[0]],
    ];
    prism_faces(&bottom, &top, true)
}

fn prism_faces(bottom: &[[f64; 3]], top: &[[f64; 3]], outline: bool) -> Vec<MeshFace> {
    let mut faces = Vec::new();
    add_face(&mut faces, top.to_vec(), outline);
    add_face(&mut faces, bottom.iter().rev().copied().collect(), outline);
    for index in 0..bottom.len() {
        let next = (index + 1) % bottom.len();
        add_face(
            &mut faces,
            vec![bottom[index], bottom[next], top[next], top[index]],
            outline,
        );
    }
    faces
}

fn add_face(faces: &mut Vec<MeshFace>, points: Vec<[f64; 3]>, outline: bool) {
    let normal = normal(&points);
    if normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2] < 1e-18 {
        return;
    }
    faces.push(MeshFace {
        points,
        normal,
        outline,
    });
}

fn normal(points: &[[f64; 3]]) -> [f64; 3] {
    let mut normal = [0.0; 3];
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        normal[0] += (a[1] - b[1]) * (a[2] + b[2]);
        normal[1] += (a[2] - b[2]) * (a[0] + b[0]);
        normal[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    normal
}

#[cfg(test)]
mod tests {
    use super::{Primitive, primitive_faces};

    #[test]
    fn rounds_only_when_requested_and_keeps_normals_outward() {
        let block = Primitive::Box {
            at: [-2.0, -3.0, -1.0],
            size: [4.0, 6.0, 2.0],
            bevel: 0.0,
        };
        assert_eq!(super::surface_faces(&block, 0.0), primitive_faces(&block));
        let faces = super::surface_faces(&block, 10.0);
        assert!(faces.len() > 6);
        for face in faces {
            for [x, y, z] in face.points {
                assert!(x.abs() <= 2.0 && y.abs() <= 3.0 && z.abs() <= 1.0);
                let [a, b, c] = face.normal;
                assert!(a * x + b * y + c * z > 0.0);
            }
        }
    }

    #[test]
    fn sphere_normals_point_outward() {
        let center = [3.0, -2.0, 5.0];
        let sphere = Primitive::Sphere {
            at: center,
            radius: 2.0,
        };
        let faces = primitive_faces(&sphere);
        assert_eq!(faces.len(), 8 * 16);
        for face in faces {
            let dot = face
                .normal
                .into_iter()
                .zip(face.points[0])
                .zip(center)
                .map(|((n, p), c)| n * (p - c))
                .sum::<f64>();
            assert!(dot > 0.0);
        }
    }
}
