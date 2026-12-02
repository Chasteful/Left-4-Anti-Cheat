// Parsing of the text payloads that travel over the shared memory ring.
//
// The extension formats every event as `key=value key=value ...` (see
// ext/l4ac_mm/src/l4ac_mm.cpp), so all decoding lives here and the
// individual rules only look at the fields they care about.

use std::collections::HashMap;

use crate::clock::Stamp;

// Button bits from hl2sdk-l4d2/game/shared/in_buttons.h.
pub const IN_ATTACK: i32 = 1 << 0;
#[allow(dead_code)]
pub const IN_DUCK: i32 = 1 << 2;

/// Bit 22 is called IN_BULLRUSH in hl2sdk-l4d2's in_buttons.h, but the live
/// L4D2 client sets it during ordinary play (observed: buttons=0x400000 with no
/// input at all), so it is NOT usable as a cheat signal. Kept only for logs.
#[allow(dead_code)]
pub const IN_BULLRUSH: i32 = 1 << 22;

/// One decoded client command (ext/l4ac_mm/src/usercmd_read.h).
#[derive(Debug, Clone, Copy, Default)]
pub struct UserCmd {
    pub n: i32,
    pub t: i32,
    pub va: [f32; 3],
    pub mv: [f32; 3],
    pub b: i32,
    pub i: i32,
    pub w: i32,
    pub md: [i32; 2],
}

/// Where the server thinks a player was, and what the server-side view angles
/// were, at one 5 Hz sample of the eye sampler.
#[derive(Clone, Copy)]
pub struct EyeSample {
    pub at: Stamp,
    pub eye: [f32; 3],
    /// server-side view angles at sample time
    #[allow(dead_code)]
    pub va: [f32; 3],
}

/// `key=value` pairs of one event payload.
pub fn parse_kv(text: &str) -> HashMap<&str, &str> {
    let mut out = HashMap::new();
    for part in text.split(' ') {
        if let Some((k, v)) = part.split_once('=') {
            out.insert(k, v);
        }
    }
    out
}

fn parse_floats(s: &str, out: &mut [f32]) {
    for (i, part) in s.split(',').enumerate() {
        if i >= out.len() {
            break;
        }
        out[i] = part.parse().unwrap_or(0.0);
    }
}

fn parse_ints(s: &str, out: &mut [i32]) {
    for (i, part) in s.split(',').enumerate() {
        if i >= out.len() {
            break;
        }
        out[i] = part.parse().unwrap_or(0);
    }
}

/// Parses "n=1 t=2 va=0.0,0.0,0.0 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0".
pub fn parse_usercmd(text: &str) -> Option<UserCmd> {
    let kv = parse_kv(text);
    let mut c = UserCmd::default();
    c.n = kv.get("n").and_then(|v| v.parse().ok())?;
    c.t = kv.get("t").and_then(|v| v.parse().ok()).unwrap_or(0);
    if let Some(v) = kv.get("va") {
        parse_floats(v, &mut c.va);
    }
    if let Some(v) = kv.get("mv") {
        parse_floats(v, &mut c.mv);
    }
    c.b = kv.get("b").and_then(|v| v.parse().ok()).unwrap_or(0);
    c.i = kv.get("i").and_then(|v| v.parse().ok()).unwrap_or(0);
    c.w = kv.get("w").and_then(|v| v.parse().ok()).unwrap_or(0);
    if let Some(v) = kv.get("md") {
        parse_ints(v, &mut c.md);
    }
    Some(c)
}

pub fn parse_vec3(s: &str) -> Option<[f32; 3]> {
    let mut out = [0.0f32; 3];
    let mut parts = s.split(',');
    for slot in out.iter_mut() {
        *slot = parts.next()?.trim().parse().ok()?;
    }
    Some(out)
}

pub fn wrap_deg(d: f32) -> f32 {
    let mut x = d % 360.0;
    if x > 180.0 {
        x -= 360.0;
    }
    if x < -180.0 {
        x += 360.0;
    }
    x
}

/// Angle between the direction a player is looking and the direction from the
/// player's eye to a point, in degrees. Source angles: forward is
/// (cos(pitch)cos(yaw), cos(pitch)sin(yaw), -sin(pitch)).
pub fn aim_error(eye: [f32; 3], va: [f32; 3], target: [f32; 3]) -> f32 {
    let dx = target[0] - eye[0];
    let dy = target[1] - eye[1];
    let dz = target[2] - eye[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len < 1.0 {
        return 180.0;
    }
    let pitch = va[0].to_radians();
    let yaw = va[1].to_radians();
    let fx = pitch.cos() * yaw.cos();
    let fy = pitch.cos() * yaw.sin();
    let fz = -pitch.sin();
    let dot = (fx * dx + fy * dy + fz * dz) / len;
    dot.clamp(-1.0, 1.0).acos().to_degrees()
}
