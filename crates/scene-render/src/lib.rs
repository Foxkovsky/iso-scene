//! Shared rendering primitives: rasterizer, image, materials and meshes.

pub mod bloom;
pub mod gbuffer;
pub mod image;
pub mod material;
pub mod mesh;
pub mod raster;
pub mod silhouette;
pub mod surface;

pub use gbuffer::{ChannelMask, ChannelView, Gbuffer, GbufferFilter, MaterialMeta, material_flags};
pub use image::{Image, Rect, composite_over, read_png, write_png};
pub use material::{
    BuiltinMaterialInfo, Palette, Texture, TextureSpace, builtin, builtin_catalog, is_core_builtin,
    is_preset_builtin, quantize_center,
};
pub use mesh::{MeshFace, primitive_faces};
pub use raster::{Framebuffer, ImageMap, ShadeMap, Shape, region_of};
pub use surface::{
    PaletteSurfaceProvider, SurfaceCondition, SurfaceFace, SurfaceProvider, SurfaceQuery,
    SurfaceSample, detail_keep, eval_texture_albedo,
};
