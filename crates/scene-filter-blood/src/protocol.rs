//! Framed binary protocol (`ISBF` v1) between Rust host and Blood filter workers.

use std::io::{Read, Write};

use scene_render::Image;
use scene_render::gbuffer::{ChannelMask, Gbuffer};

pub const MAGIC: [u8; 4] = *b"ISBF";
pub const PROTOCOL_VERSION: u16 = 1;
pub const FILTER_API_VERSION: u32 = 1;

pub const MSG_HELLO_REQ: u16 = 1;
pub const MSG_HELLO_RESP: u16 = 2;
pub const MSG_FRAME_REQ: u16 = 3;
pub const MSG_FRAME_RESP: u16 = 4;
pub const MSG_ERROR_RESP: u16 = 5;
pub const MSG_SHUTDOWN: u16 = 6;

const HEADER_LEN: usize = 12;

/// Write one framed protocol message.
pub(crate) fn write_message(
    out: &mut impl Write,
    msg_type: u16,
    payload: &[u8],
) -> Result<(), String> {
    let len = u32::try_from(payload.len())
        .map_err(|_| "filter message payload exceeds 4 GiB".to_owned())?;
    let mut header = [0_u8; HEADER_LEN];
    header[0..4].copy_from_slice(&MAGIC);
    header[4..6].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    header[6..8].copy_from_slice(&msg_type.to_le_bytes());
    header[8..12].copy_from_slice(&len.to_le_bytes());
    out.write_all(&header)
        .map_err(|e| format!("failed to write filter message header: {e}"))?;
    if !payload.is_empty() {
        out.write_all(payload)
            .map_err(|e| format!("failed to write filter message payload: {e}"))?;
    }
    out.flush()
        .map_err(|e| format!("failed to flush filter pipe: {e}"))
}

/// Read one framed protocol message, validating `max_payload_bytes` before
/// allocating the payload buffer.
pub(crate) fn read_message(
    input: &mut impl Read,
    max_payload_bytes: usize,
) -> Result<(u16, Vec<u8>), String> {
    let mut header = [0_u8; HEADER_LEN];
    input
        .read_exact(&mut header)
        .map_err(|e| format!("failed to read filter response header: {e}"))?;
    if header[0..4] != MAGIC {
        return Err("malformed filter response: bad protocol magic".to_owned());
    }
    let version = u16::from_le_bytes([header[4], header[5]]);
    if version != PROTOCOL_VERSION {
        return Err(format!(
            "unsupported filter protocol version {version} (expected {PROTOCOL_VERSION})"
        ));
    }
    let msg_type = u16::from_le_bytes([header[6], header[7]]);
    let payload_len = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if payload_len > max_payload_bytes {
        return Err(format!(
            "filter response payload ({payload_len} bytes) exceeds limit ({max_payload_bytes} bytes)"
        ));
    }
    let mut payload = vec![0_u8; payload_len];
    if payload_len > 0 {
        input
            .read_exact(&mut payload)
            .map_err(|e| format!("failed to read filter response payload: {e}"))?;
    }
    Ok((msg_type, payload))
}

/// Decode `HELLO_RESP` into `(api_version, required_channels)`.
pub(crate) fn decode_hello(payload: &[u8]) -> Result<(u32, ChannelMask), String> {
    if payload.len() != 8 {
        return Err(format!(
            "malformed filter HELLO response: expected 8 bytes, got {}",
            payload.len()
        ));
    }
    let api_version = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let channels = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    if api_version != FILTER_API_VERSION {
        return Err(format!(
            "filter API version {api_version} is incompatible with engine API version {FILTER_API_VERSION}"
        ));
    }
    Ok((api_version, ChannelMask::from_bits_truncate(channels)))
}

/// Encode a G-buffer frame request transmitting ONLY `channels`.
pub(crate) fn encode_frame_request(
    gbuffer: &Gbuffer,
    channels: ChannelMask,
    params: &[(String, String)],
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let active = ChannelMask(gbuffer.channels.bits() & channels.bits());
    let pixels = gbuffer.pixel_count();
    let param_bytes: usize = params.iter().map(|(k, v)| 4 + k.len() + v.len()).sum();
    let material_table_bytes = gbuffer.materials.len().saturating_mul(36);
    let channel_bytes = pixels.saturating_mul(active.bytes_per_pixel());
    let total = 40_usize
        .saturating_add(param_bytes)
        .saturating_add(material_table_bytes)
        .saturating_add(channel_bytes);
    if total > max_bytes {
        return Err(format!(
            "filter frame packet ({total} bytes) exceeds memory limit ({max_bytes} bytes)"
        ));
    }

    let mut buf = Vec::with_capacity(total);
    buf.extend_from_slice(&gbuffer.width.to_le_bytes());
    buf.extend_from_slice(&gbuffer.height.to_le_bytes());
    buf.extend_from_slice(&active.bits().to_le_bytes());
    buf.extend_from_slice(&gbuffer.scale.to_le_bytes());
    for axis in gbuffer.sun {
        buf.extend_from_slice(&axis.to_le_bytes());
    }
    buf.extend_from_slice(&gbuffer.background);
    let param_count =
        u32::try_from(params.len()).map_err(|_| "too many filter parameters".to_owned())?;
    let mat_count = u32::try_from(gbuffer.materials.len())
        .map_err(|_| "too many scene materials for filter packet".to_owned())?;
    buf.extend_from_slice(&param_count.to_le_bytes());
    buf.extend_from_slice(&mat_count.to_le_bytes());

    for (key, value) in params {
        let klen = u16::try_from(key.len())
            .map_err(|_| format!("filter parameter key `{key}` is too long"))?;
        let vlen = u16::try_from(value.len())
            .map_err(|_| format!("filter parameter value for `{key}` is too long"))?;
        buf.extend_from_slice(&klen.to_le_bytes());
        buf.extend_from_slice(key.as_bytes());
        buf.extend_from_slice(&vlen.to_le_bytes());
        buf.extend_from_slice(value.as_bytes());
    }

    for mat in &gbuffer.materials {
        buf.extend_from_slice(&mat.id.to_le_bytes());
        buf.extend_from_slice(&mat.base_rgb);
        buf.push(0);
        buf.extend_from_slice(&mat.outline_rgb);
        buf.push(0);
        buf.extend_from_slice(&mat.roughness.to_le_bytes());
        buf.extend_from_slice(&mat.metallic.to_le_bytes());
        buf.extend_from_slice(&mat.specular.to_le_bytes());
        buf.extend_from_slice(&mat.outline_width.to_le_bytes());
        buf.extend_from_slice(&mat.flags.to_le_bytes());
        buf.extend_from_slice(&0_u32.to_le_bytes());
    }

    append_channels(&mut buf, gbuffer, active);
    Ok(buf)
}

fn append_channels(buf: &mut Vec<u8>, gbuffer: &Gbuffer, active: ChannelMask) {
    if active.contains(ChannelMask::ALBEDO) {
        buf.extend_from_slice(&gbuffer.albedo);
    }
    if active.contains(ChannelMask::LIT) {
        buf.extend_from_slice(&gbuffer.lit);
    }
    if active.contains(ChannelMask::NORMAL) {
        append_f32_slice(buf, &gbuffer.normal);
    }
    if active.contains(ChannelMask::DEPTH) {
        append_f32_slice(buf, &gbuffer.depth);
    }
    if active.contains(ChannelMask::LOCAL_POS) {
        append_f32_slice(buf, &gbuffer.local_pos);
    }
    if active.contains(ChannelMask::WORLD_POS) {
        append_f32_slice(buf, &gbuffer.world_pos);
    }
    if active.contains(ChannelMask::MATERIAL_ID) {
        append_u32_slice(buf, &gbuffer.material_id);
        for &v in &gbuffer.material_slot {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    }
    if active.contains(ChannelMask::OBJECT_ID) {
        append_u32_slice(buf, &gbuffer.object_id);
    }
    if active.contains(ChannelMask::PRIMITIVE_ID) {
        append_u32_slice(buf, &gbuffer.primitive_id);
    }
    if active.contains(ChannelMask::ALPHA) {
        buf.extend_from_slice(&gbuffer.alpha);
    }
    if active.contains(ChannelMask::SHADE) {
        append_f32_slice(buf, &gbuffer.shade);
    }
    if active.contains(ChannelMask::AO) {
        append_f32_slice(buf, &gbuffer.ao);
    }
}

fn append_f32_slice(buf: &mut Vec<u8>, data: &[f32]) {
    for &v in data {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

fn append_u32_slice(buf: &mut Vec<u8>, data: &[u32]) {
    for &v in data {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

/// Decode `FRAME_RESP` into a straight RGBA [`Image`].
pub(crate) fn decode_frame_response(
    payload: &[u8],
    expected_width: u32,
    expected_height: u32,
) -> Result<Image, String> {
    if payload.len() < 8 {
        return Err("malformed filter FRAME response: truncated header".to_owned());
    }
    let width = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let height = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    if width != expected_width || height != expected_height {
        return Err(format!(
            "filter returned {width}x{height} image, expected {expected_width}x{expected_height}"
        ));
    }
    let expected_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "filter output dimensions overflow".to_owned())?;
    if payload.len() != 8 + expected_bytes {
        return Err(format!(
            "filter returned {} RGBA bytes, expected {expected_bytes}",
            payload.len() - 8
        ));
    }
    Ok(Image {
        width,
        height,
        rgba: payload[8..].to_vec(),
    })
}
