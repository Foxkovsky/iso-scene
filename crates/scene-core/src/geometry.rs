//! Geometry primitives, compiled objects and the scene graph.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use scene_syntax::ast::{Axis, Background, RenderKind};

/// A solid primitive in object-local coordinates, measured in blocks.
#[derive(Clone, Debug, PartialEq)]
pub enum Primitive {
    Box {
        bevel: f64,
        at: [f64; 3],
        size: [f64; 3],
    },
    Cyl {
        at: [f64; 3],
        radius: f64,
        height: f64,
    },
    Sphere {
        at: [f64; 3],
        radius: f64,
    },
    SlantBox {
        at: [f64; 3],
        size: [f64; 3],
        offset: [f64; 2],
    },
    SlantCyl {
        at: [f64; 3],
        radius: f64,
        height: f64,
        offset: [f64; 2],
    },
    Ramp {
        at: [f64; 3],
        size: [f64; 2],
        rise: [f64; 2],
    },
    /// A flat PNG on a plane, stored as four corners with fixed UVs.
    Decal {
        corners: [[f64; 3]; 4],
        path: PathBuf,
        /// Bloom mask, 0..=255.
        glow: u8,
        /// Scene animation whose frames select a strip frame.
        animation: Option<String>,
    },
}

impl Primitive {
    /// Local axis-aligned bounds of the primitive.
    #[must_use]
    pub fn local_bounds(&self) -> Bounds {
        match self {
            Self::Box { at, size, .. } => Bounds::from_min_max(*at, add(*at, *size)),
            Self::Cyl { at, radius, height } => Bounds::from_min_max(
                [at[0] - radius, at[1] - radius, at[2]],
                [at[0] + radius, at[1] + radius, at[2] + height],
            ),
            Self::Sphere { at, radius } => Bounds::from_min_max(
                [at[0] - radius, at[1] - radius, at[2] - radius],
                [at[0] + radius, at[1] + radius, at[2] + radius],
            ),
            Self::SlantBox { at, size, offset } => {
                let bottom = Bounds::from_min_max(*at, add(*at, *size));
                let top_min = [at[0] + offset[0], at[1] + offset[1], at[2] + size[2]];
                let top = Bounds::from_min_max(
                    top_min,
                    [top_min[0] + size[0], top_min[1] + size[1], top_min[2]],
                );
                bottom.union(top)
            }
            Self::SlantCyl {
                at,
                radius,
                height,
                offset,
            } => {
                let bottom = Bounds::from_min_max(
                    [at[0] - radius, at[1] - radius, at[2]],
                    [at[0] + radius, at[1] + radius, at[2]],
                );
                let top = Bounds::from_min_max(
                    [
                        at[0] + offset[0] - radius,
                        at[1] + offset[1] - radius,
                        at[2] + height,
                    ],
                    [
                        at[0] + offset[0] + radius,
                        at[1] + offset[1] + radius,
                        at[2] + height,
                    ],
                );
                bottom.union(top)
            }
            Self::Ramp { at, size, rise } => {
                let z_min = at[2] + rise[0].min(rise[1]).min(0.0);
                let z_max = at[2] + rise[0].max(rise[1]).max(0.0);
                Bounds::from_min_max(
                    [at[0], at[1], z_min],
                    [at[0] + size[0], at[1] + size[1], z_max],
                )
            }
            Self::Decal { corners, .. } => {
                let mut bounds = Bounds::empty();
                for corner in corners {
                    bounds.include(*corner);
                }
                bounds
            }
        }
    }

    #[must_use]
    fn mirrored(&self, axis: Axis, width: f64, depth: f64) -> Self {
        match self {
            Self::Box { at, size, bevel } => Self::Box {
                bevel: *bevel,
                at: mirror_at(*at, *size, axis, width, depth),
                size: *size,
            },
            Self::Cyl { at, radius, height } => Self::Cyl {
                at: mirror_center(*at, axis, width, depth),
                radius: *radius,
                height: *height,
            },
            Self::Sphere { at, radius } => Self::Sphere {
                at: mirror_center(*at, axis, width, depth),
                radius: *radius,
            },
            Self::SlantBox { at, size, offset } => Self::SlantBox {
                at: mirror_at(*at, *size, axis, width, depth),
                size: *size,
                offset: mirror_offset(*offset, axis),
            },
            Self::SlantCyl {
                at,
                radius,
                height,
                offset,
            } => Self::SlantCyl {
                at: mirror_center(*at, axis, width, depth),
                radius: *radius,
                height: *height,
                offset: mirror_offset(*offset, axis),
            },
            Self::Ramp { at, size, rise } => Self::Ramp {
                at: mirror_at(*at, [size[0], size[1], 0.0], axis, width, depth),
                size: *size,
                rise: if axis == Axis::X {
                    [rise[1], rise[0]]
                } else {
                    *rise
                },
            },
            Self::Decal {
                corners,
                path,
                glow,
                animation,
            } => Self::Decal {
                corners: corners.map(|point| mirror_point(point, axis, width, depth)),
                path: path.clone(),
                glow: *glow,
                animation: animation.clone(),
            },
        }
    }
}

impl Primitive {
    /// Rotate the primitive in 90 degree steps around the object footprint.
    #[must_use]
    pub(crate) fn rotated(&self, rotation: u16, width: f64, depth: f64) -> Self {
        if rotation == 0 {
            return self.clone();
        }
        let point = |x: f64, y: f64| rotate_xy(x, y, width, depth, rotation);
        let vector = |dx: f64, dy: f64| match rotation {
            90 => (-dy, dx),
            180 => (-dx, -dy),
            270 => (dy, -dx),
            _ => (dx, dy),
        };
        match self {
            Self::Box { at, size, bevel } => {
                let (x1, y1) = point(at[0], at[1]);
                let (x2, y2) = point(at[0] + size[0], at[1] + size[1]);
                Self::Box {
                    bevel: *bevel,
                    at: [x1.min(x2), y1.min(y2), at[2]],
                    size: [(x2 - x1).abs(), (y2 - y1).abs(), size[2]],
                }
            }
            Self::Cyl { at, radius, height } => {
                let (x, y) = point(at[0], at[1]);
                Self::Cyl {
                    at: [x, y, at[2]],
                    radius: *radius,
                    height: *height,
                }
            }
            Self::Sphere { at, radius } => {
                let (x, y) = point(at[0], at[1]);
                Self::Sphere {
                    at: [x, y, at[2]],
                    radius: *radius,
                }
            }
            Self::SlantBox { at, size, offset } => {
                let (x1, y1) = point(at[0], at[1]);
                let (x2, y2) = point(at[0] + size[0], at[1] + size[1]);
                let (dx, dy) = vector(offset[0], offset[1]);
                Self::SlantBox {
                    at: [x1.min(x2), y1.min(y2), at[2]],
                    size: [(x2 - x1).abs(), (y2 - y1).abs(), size[2]],
                    offset: [dx, dy],
                }
            }
            Self::SlantCyl {
                at,
                radius,
                height,
                offset,
            } => {
                let (x, y) = point(at[0], at[1]);
                let (dx, dy) = vector(offset[0], offset[1]);
                Self::SlantCyl {
                    at: [x, y, at[2]],
                    radius: *radius,
                    height: *height,
                    offset: [dx, dy],
                }
            }
            Self::Ramp { at, size, rise } => {
                let (x1, y1) = point(at[0], at[1]);
                let (x2, y2) = point(at[0] + size[0], at[1] + size[1]);
                let (dx, dy) = vector(rise[0], rise[1]);
                Self::Ramp {
                    at: [x1.min(x2), y1.min(y2), at[2]],
                    size: [(x2 - x1).abs(), (y2 - y1).abs()],
                    rise: [dx, dy],
                }
            }
            Self::Decal {
                corners,
                path,
                glow,
                animation,
            } => Self::Decal {
                corners: corners.map(|corner| {
                    let (x, y) = point(corner[0], corner[1]);
                    [x, y, corner[2]]
                }),
                path: path.clone(),
                glow: *glow,
                animation: animation.clone(),
            },
        }
    }

    /// Translate the primitive by an object-local offset.
    #[must_use]
    pub(crate) fn translated(&self, offset: [f64; 3]) -> Self {
        let shift = |at: &[f64; 3]| [at[0] + offset[0], at[1] + offset[1], at[2] + offset[2]];
        match self {
            Self::Box { at, size, bevel } => Self::Box {
                bevel: *bevel,
                at: shift(at),
                size: *size,
            },
            Self::Cyl { at, radius, height } => Self::Cyl {
                at: shift(at),
                radius: *radius,
                height: *height,
            },
            Self::Sphere { at, radius } => Self::Sphere {
                at: shift(at),
                radius: *radius,
            },
            Self::SlantBox {
                at,
                size,
                offset: slant,
            } => Self::SlantBox {
                at: shift(at),
                size: *size,
                offset: *slant,
            },
            Self::SlantCyl {
                at,
                radius,
                height,
                offset: slant,
            } => Self::SlantCyl {
                at: shift(at),
                radius: *radius,
                height: *height,
                offset: *slant,
            },
            Self::Ramp { at, size, rise } => Self::Ramp {
                at: shift(at),
                size: *size,
                rise: *rise,
            },
            Self::Decal {
                corners,
                path,
                glow,
                animation,
            } => Self::Decal {
                corners: corners.map(|corner| {
                    [
                        corner[0] + offset[0],
                        corner[1] + offset[1],
                        corner[2] + offset[2],
                    ]
                }),
                path: path.clone(),
                glow: *glow,
                animation: animation.clone(),
            },
        }
    }
}

/// Origin of a compiled object or primitive in its `.model` or `.scene` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRef {
    /// `None` when defined in the root file; `Some(path)` when loaded via `include`.
    pub file: Option<PathBuf>,
    pub span: scene_syntax::Span,
}

/// Inverse affine transform from a part's current coordinates back to its
/// authored local coordinate frame.
///
/// Stored once per [`Part`] during evaluation so `origin` shifts, nested
/// `use ... at ... rot ...` placements and mirrored `use`d sub-objects retain
/// their original local axes and coordinates without allocating per pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PartFrame {
    /// 2x2 orthogonal linear map applied to `(x, y)` (row-major).
    pub xy: [[f64; 2]; 2],
    /// Translation added after the 2x2 linear map: `local = xy * p_xy + offset`.
    pub offset: [f64; 3],
}

impl PartFrame {
    /// Identity mapping (`local == current`).
    pub const IDENTITY: Self = Self {
        xy: [[1.0, 0.0], [0.0, 1.0]],
        offset: [0.0, 0.0, 0.0],
    };

    /// Map a point from the part's current space back to its authored local space.
    #[must_use]
    #[inline]
    pub fn to_local(self, point: [f64; 3]) -> [f64; 3] {
        [
            self.xy[0][0] * point[0] + self.xy[0][1] * point[1] + self.offset[0],
            self.xy[1][0] * point[0] + self.xy[1][1] * point[1] + self.offset[1],
            point[2] + self.offset[2],
        ]
    }

    /// Map a direction or surface normal from the part's current space back to
    /// its authored local space. Since `xy` is orthogonal (rotations and axis
    /// reflections), its inverse transpose equals `xy` itself.
    #[must_use]
    #[inline]
    pub fn to_local_normal(self, normal: [f64; 3]) -> [f64; 3] {
        [
            self.xy[0][0] * normal[0] + self.xy[0][1] * normal[1],
            self.xy[1][0] * normal[0] + self.xy[1][1] * normal[1],
            normal[2],
        ]
    }

    /// Compose `self` with an inverse step `inv_xy * q + inv_offset` so that
    /// `result.to_local(F(p)) == self.to_local(p)`.
    #[must_use]
    fn compose_inverse(self, inv_xy: [[f64; 2]; 2], inv_offset: [f64; 3]) -> Self {
        let m = self.xy;
        let xy = [
            [
                m[0][0] * inv_xy[0][0] + m[0][1] * inv_xy[1][0],
                m[0][0] * inv_xy[0][1] + m[0][1] * inv_xy[1][1],
            ],
            [
                m[1][0] * inv_xy[0][0] + m[1][1] * inv_xy[1][0],
                m[1][0] * inv_xy[0][1] + m[1][1] * inv_xy[1][1],
            ],
        ];
        let offset = [
            m[0][0] * inv_offset[0] + m[0][1] * inv_offset[1] + self.offset[0],
            m[1][0] * inv_offset[0] + m[1][1] * inv_offset[1] + self.offset[1],
            inv_offset[2] + self.offset[2],
        ];
        Self { xy, offset }
    }

    /// Update the frame after translating the part forward by `offset`.
    #[must_use]
    pub fn after_translate(self, offset: [f64; 3]) -> Self {
        self.compose_inverse(
            [[1.0, 0.0], [0.0, 1.0]],
            [-offset[0], -offset[1], -offset[2]],
        )
    }

    /// Update the frame after a forward quarter-turn [`rotate_xy`].
    #[must_use]
    pub fn after_rotate(self, rotation: u16, width: f64, depth: f64) -> Self {
        match rotation % 360 {
            90 => self.compose_inverse([[0.0, 1.0], [-1.0, 0.0]], [0.0, depth, 0.0]),
            180 => self.compose_inverse([[-1.0, 0.0], [0.0, -1.0]], [width, depth, 0.0]),
            270 => self.compose_inverse([[0.0, -1.0], [1.0, 0.0]], [width, 0.0, 0.0]),
            _ => self,
        }
    }

    /// Update the frame after a forward yaw [`rotate_degrees`] around the origin.
    #[must_use]
    pub fn after_yaw(self, degrees: f64) -> Self {
        if degrees == 0.0 {
            return self;
        }
        let (sin, cos) = degrees.to_radians().sin_cos();
        // Forward yaw is [[cos, -sin], [sin, cos]]; its inverse is [[cos, sin], [-sin, cos]].
        self.compose_inverse([[cos, sin], [-sin, cos]], [0.0, 0.0, 0.0])
    }

    /// Update the frame after mirroring forward across `axis` in a `width x depth` span.
    #[must_use]
    pub fn after_mirror(self, axis: Axis, width: f64, depth: f64) -> Self {
        match axis {
            Axis::X => self.compose_inverse([[-1.0, 0.0], [0.0, 1.0]], [width, 0.0, 0.0]),
            Axis::Y => self.compose_inverse([[1.0, 0.0], [0.0, -1.0]], [0.0, depth, 0.0]),
        }
    }
}

/// A primitive together with its material alias.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub primitive: Primitive,
    pub material: Option<String>,
    /// Parts sharing a merge group are welded into one solid when rendered.
    pub group: Option<u32>,
    /// Source file and byte span that produced this part.
    pub source: Option<SourceRef>,
    /// Inverse transform from this object's canonical footprint back to the
    /// part's authored local space (preserving `origin`, nested `use` and `rot`).
    pub frame: PartFrame,
    /// Whether this part was imported from another object via `use`.
    /// Direct parts keep continuous coordinates across `mirror`; imported
    /// sub-objects mirror their own local frame symmetrically.
    pub(crate) from_use: bool,
}

impl Part {
    #[must_use]
    pub(crate) fn rotated(&self, rotation: u16, width: f64, depth: f64) -> Self {
        Self {
            primitive: self.primitive.rotated(rotation, width, depth),
            material: self.material.clone(),
            group: self.group,
            source: self.source.clone(),
            frame: self.frame.after_rotate(rotation, width, depth),
            from_use: self.from_use,
        }
    }

    #[must_use]
    pub(crate) fn translated(&self, offset: [f64; 3]) -> Self {
        Self {
            primitive: self.primitive.translated(offset),
            material: self.material.clone(),
            group: self.group,
            source: self.source.clone(),
            frame: self.frame.after_translate(offset),
            from_use: self.from_use,
        }
    }

    #[must_use]
    pub(crate) fn mirrored(&self, axis: Axis, width: f64, depth: f64) -> Self {
        Self {
            primitive: self.primitive.mirrored(axis, width, depth),
            material: self.material.clone(),
            group: self.group,
            source: self.source.clone(),
            frame: if self.from_use {
                self.frame.after_mirror(axis, width, depth)
            } else {
                self.frame
            },
            from_use: self.from_use,
        }
    }
}

/// A reusable object compiled from a `.model` file or an inline `object`.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledObject {
    pub name: String,
    pub width: f64,
    pub depth: f64,
    /// Shift applied from authored coordinates (for `origin center|front`) into
    /// the canonical `0..width`, `0..depth` footprint. Subtracting this recovers
    /// the author's local object coordinates.
    pub origin_shift: [f64; 3],
    pub parts: Vec<Part>,
    /// Source file and byte span of the `object` declaration.
    pub source: Option<SourceRef>,
}

/// Deterministic non-zero 32-bit FNV-1a identifier for a material or object name.
#[must_use]
pub fn stable_id(name: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    if hash == 0 { 1 } else { hash }
}

/// Stable identifier for an instance, independent of position, rotation and
/// camera order. The first placement of an object gets `stable_id(name)`; later
/// placements of the same object mix in their occurrence index.
#[must_use]
pub fn instance_object_id(name: &str, occurrence: u32) -> u32 {
    let base = stable_id(name);
    if occurrence == 0 {
        return base;
    }
    let mut hash = base ^ occurrence.wrapping_mul(0x9e37_79b1);
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x7feb_352d);
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(0x846c_a68b);
    hash ^= hash >> 16;
    if hash == 0 { 1 } else { hash }
}

impl CompiledObject {
    #[must_use]
    pub fn local_bounds(&self) -> Bounds {
        self.parts
            .iter()
            .fold(Bounds::empty(), |bounds, part| {
                bounds.union(part.primitive.local_bounds())
            })
            .or_zero()
    }
}

/// A placed object in a scene.
#[derive(Clone, Debug)]
pub struct Instance {
    pub object: Arc<CompiledObject>,
    pub at: [f64; 3],
    pub rotation: u16,
    /// Extra yaw in degrees, applied around the object's local origin.
    pub angle: f64,
}

/// Rotate a point around the origin by an arbitrary angle in degrees.
#[must_use]
pub fn rotate_degrees(x: f64, y: f64, degrees: f64) -> (f64, f64) {
    if degrees == 0.0 {
        return (x, y);
    }
    let radians = degrees.to_radians();
    let (sin, cos) = radians.sin_cos();
    (x * cos - y * sin, x * sin + y * cos)
}

impl Instance {
    /// Object-local point to world space, including the extra yaw.
    #[must_use]
    pub fn to_world(&self, point: [f64; 3]) -> [f64; 3] {
        // The yaw turns around the local origin, so apply it before the
        // quarter turn moves that origin to another corner of the footprint.
        let (x, y) = rotate_degrees(point[0], point[1], self.angle);
        let (x, y) = rotate_xy(x, y, self.object.width, self.object.depth, self.rotation);
        [x + self.at[0], y + self.at[1], point[2] + self.at[2]]
    }

    /// Transform a direction without the translation of the footprint or anchor.
    #[must_use]
    pub fn world_normal(&self, [x, y, z]: [f64; 3]) -> [f64; 3] {
        let (x, y) = rotate_degrees(x, y, self.angle);
        let (x, y) = rotate_xy(x, y, 0.0, 0.0, self.rotation);
        [x, y, z]
    }

    /// World point back to object-local space.
    #[must_use]
    pub fn to_local(&self, point: [f64; 3]) -> [f64; 3] {
        let x = point[0] - self.at[0];
        let y = point[1] - self.at[1];
        let (x, y) = match self.rotation {
            90 => (y, self.object.depth - x),
            180 => (self.object.width - x, self.object.depth - y),
            270 => (self.object.width - y, x),
            _ => (x, y),
        };
        let (x, y) = rotate_degrees(x, y, -self.angle);
        [x, y, point[2] - self.at[2]]
    }

    /// Compose this instance's world-to-object inverse with `part_frame` into a
    /// single affine frame mapping world points and normals straight into the
    /// part's authored local coordinates.
    #[must_use]
    pub fn world_to_local_frame(&self, part_frame: PartFrame) -> PartFrame {
        part_frame
            .after_yaw(self.angle)
            .after_rotate(self.rotation, self.object.width, self.object.depth)
            .after_translate(self.at)
    }

    /// World-space bounds of the placed object.
    #[must_use]
    pub fn world_bounds(&self) -> Bounds {
        let mut bounds = Bounds::empty();
        for part in &self.object.parts {
            let local = part.primitive.local_bounds();
            for corner in corners(local) {
                bounds.include(self.to_world(corner));
            }
        }
        bounds.or_zero()
    }
}

/// Everything a render backend needs.
#[derive(Clone, Debug)]
pub struct SceneGraph {
    pub render: RenderKind,
    /// Contact and wall shadow style.
    pub shadow: Shadow,
    /// Screen-space bloom style.
    pub halo: Halo,
    /// Material of the optional ground plane.
    pub floor: Option<String>,
    pub scale: u32,
    pub canvas: Option<[f64; 3]>,
    pub sun: [f64; 2],
    pub ambient: f64,
    pub background: Background,
    pub materials: BTreeMap<String, PathBuf>,
    pub instances: Vec<Instance>,
    pub bounds: Bounds,
    /// The `animation` directives, in source order.
    pub animations: Vec<SceneAnimation>,
    /// The animation frame currently being evaluated, for animated decals.
    pub animation_frame: Option<(String, u32)>,
}

impl SceneGraph {
    /// Each instance with its original index, in a canonical order: object
    /// name, then position, rotation and extra yaw. Backends collect faces in
    /// this order, so a pixel where two faces have exactly the same depth does
    /// not depend on the order of the `place` statements.
    #[must_use]
    pub fn ordered_instances(&self) -> Vec<(usize, &Instance)> {
        let mut items: Vec<(usize, &Instance)> = self.instances.iter().enumerate().collect();
        items.sort_by(|(_, left), (_, right)| {
            left.object
                .name
                .cmp(&right.object.name)
                .then(left.at[0].total_cmp(&right.at[0]))
                .then(left.at[1].total_cmp(&right.at[1]))
                .then(left.at[2].total_cmp(&right.at[2]))
                .then(left.rotation.cmp(&right.rotation))
                .then(left.angle.total_cmp(&right.angle))
        });
        items
    }

    /// Rotate the whole scene around the centre of its plan bounds.
    ///
    /// `degrees` must be a quarter turn: 0, 90, 180 or 270. Other values are
    /// ignored, so callers can validate their own input first. The scene's
    /// instances, their quarter turns and the bounds are updated together, so
    /// the result is a rigid rotation: distances, heights and z-order in the
    /// world are preserved.
    pub fn rotate_z(&mut self, degrees: u16) {
        let degrees = degrees % 360;
        if !matches!(degrees, 0 | 90 | 180 | 270) || self.instances.is_empty() {
            return;
        }
        let center = [
            self.bounds.min[0].midpoint(self.bounds.max[0]),
            self.bounds.min[1].midpoint(self.bounds.max[1]),
        ];
        for instance in &mut self.instances {
            // `at` is the corner of the footprint after the quarter turn, so
            // track the footprint's local origin through the rotation.
            let before = anchor_offset(
                instance.rotation,
                instance.object.width,
                instance.object.depth,
            );
            let origin = [instance.at[0] + before[0], instance.at[1] + before[1]];
            let rotation = (instance.rotation + degrees) % 360;
            let after = anchor_offset(rotation, instance.object.width, instance.object.depth);
            let (x, y) = quarter_turn(origin[0] - center[0], origin[1] - center[1], degrees);
            instance.rotation = rotation;
            instance.at[0] = center[0] + x - after[0];
            instance.at[1] = center[1] + y - after[1];
        }
        self.bounds = self
            .instances
            .iter()
            .fold(Bounds::empty(), |bounds, instance| {
                bounds.union(instance.world_bounds())
            })
            .or_zero();
    }
}

/// Local origin offset produced by `rotate_xy(0, 0, width, depth, rotation)`.
fn anchor_offset(rotation: u16, width: f64, depth: f64) -> [f64; 2] {
    match rotation {
        90 => [depth, 0.0],
        180 => [width, depth],
        270 => [0.0, width],
        _ => [0.0, 0.0],
    }
}

/// Exact quarter turn around the origin, keeping integer coordinates integral.
fn quarter_turn(x: f64, y: f64, degrees: u16) -> (f64, f64) {
    match degrees {
        90 => (-y, x),
        180 => (-x, -y),
        270 => (y, -x),
        _ => (x, y),
    }
}

/// Contact and wall shadow style: `shadow (reach, strength);`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    /// Wall shadow reach in blocks; also scales the contact shadow size.
    pub reach: f64,
    /// Multiplier for both shadow opacities; the reference is 1.0.
    pub strength: f64,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            reach: 0.4,
            strength: 1.0,
        }
    }
}

/// Screen-space bloom style: `halo (radius, strength);`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Halo {
    /// Blur radius in pixels.
    pub radius: f64,
    /// Bloom strength; the reference is 1.6.
    pub strength: f64,
}

impl Default for Halo {
    fn default() -> Self {
        Self {
            radius: 6.0,
            strength: 1.6,
        }
    }
}

/// An `animation name (v) frames N duration D [once];` directive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneAnimation {
    pub name: String,
    pub frames: u32,
    /// Milliseconds per frame.
    pub duration: u32,
    pub looped: bool,
}

impl SceneAnimation {
    /// The progress value of frame `index`: `index / (frames - 1)`, or 0 for
    /// a single frame.
    #[must_use]
    pub fn progress(&self, index: u32) -> f64 {
        if self.frames <= 1 {
            0.0
        } else {
            f64::from(index) / f64::from(self.frames - 1)
        }
    }
}

/// A compiled model library, used for model previews.
#[derive(Clone, Debug)]
pub struct CompiledModel {
    pub materials: BTreeMap<String, PathBuf>,
    pub objects: BTreeMap<String, Arc<CompiledObject>>,
    pub bounds: Bounds,
}

/// Axis-aligned bounds in blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Bounds {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }

    #[must_use]
    pub const fn from_min_max(min: [f64; 3], max: [f64; 3]) -> Self {
        Self { min, max }
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.min[0] > self.max[0]
    }

    pub fn include(&mut self, point: [f64; 3]) {
        for ((min, max), value) in self.min.iter_mut().zip(self.max.iter_mut()).zip(point) {
            *min = (*min).min(value);
            *max = (*max).max(value);
        }
    }

    #[must_use]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let mut result = self;
        result.include(other.min);
        result.include(other.max);
        result
    }

    #[must_use]
    pub fn or_zero(self) -> Self {
        if self.is_empty() {
            Self::from_min_max([0.0; 3], [0.0; 3])
        } else {
            self
        }
    }

    #[must_use]
    pub fn size(self) -> [f64; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }
}

fn add(at: [f64; 3], size: [f64; 3]) -> [f64; 3] {
    [at[0] + size[0], at[1] + size[1], at[2] + size[2]]
}

fn mirror_at(at: [f64; 3], size: [f64; 3], axis: Axis, width: f64, depth: f64) -> [f64; 3] {
    match axis {
        Axis::X => [width - (at[0] + size[0]), at[1], at[2]],
        Axis::Y => [at[0], depth - (at[1] + size[1]), at[2]],
    }
}

fn mirror_center(at: [f64; 3], axis: Axis, width: f64, depth: f64) -> [f64; 3] {
    match axis {
        Axis::X => [width - at[0], at[1], at[2]],
        Axis::Y => [at[0], depth - at[1], at[2]],
    }
}

fn mirror_offset(offset: [f64; 2], axis: Axis) -> [f64; 2] {
    match axis {
        Axis::X => [-offset[0], offset[1]],
        Axis::Y => [offset[0], -offset[1]],
    }
}

fn mirror_point(point: [f64; 3], axis: Axis, width: f64, depth: f64) -> [f64; 3] {
    match axis {
        Axis::X => [width - point[0], point[1], point[2]],
        Axis::Y => [point[0], depth - point[1], point[2]],
    }
}

fn corners(bounds: Bounds) -> [[f64; 3]; 8] {
    [
        [bounds.min[0], bounds.min[1], bounds.min[2]],
        [bounds.max[0], bounds.min[1], bounds.min[2]],
        [bounds.min[0], bounds.max[1], bounds.min[2]],
        [bounds.max[0], bounds.max[1], bounds.min[2]],
        [bounds.min[0], bounds.min[1], bounds.max[2]],
        [bounds.max[0], bounds.min[1], bounds.max[2]],
        [bounds.min[0], bounds.max[1], bounds.max[2]],
        [bounds.max[0], bounds.max[1], bounds.max[2]],
    ]
}

#[must_use]
pub fn rotate_xy(x: f64, y: f64, width: f64, depth: f64, rotation: u16) -> (f64, f64) {
    match rotation {
        90 => (depth - y, x),
        180 => (width - x, depth - y),
        270 => (y, width - x),
        _ => (x, y),
    }
}
