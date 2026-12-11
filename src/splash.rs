//! The splash's and the welcome's drawing: a peach flow field (fractal noise warped by
//! itself, shaded from cream or deep plum through peach to coral and gold) and the app
//! icon's mark in 3D, raymarched: the ring and the play button as glossy tubes, red to
//! yellow, turned as asked. One fragment shader does both, written twice like the
//! album-art background's (`shader.rs`): GLSL for OpenGL, WGSL for wgpu. Made the first
//! time it's drawn, inside the paint callback where the GPU context is current, so the
//! app's start does no extra work; nothing runs once nothing asks for it. Should it fail,
//! [`failed`] says so and the caller draws the flat gradient and the icon instead.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use eframe::glow::{self, HasContext};

const FRAGMENT: &str = r#"
precision highp float;
uniform vec2 u_res;
uniform float u_time;
uniform float u_mode;
uniform vec2 u_turn;
uniform float u_dark;
uniform float u_alpha;
uniform float u_calm;
uniform vec3 u_tint;
IN vec2 v_uv;
#if NEW_SHADER_INTERFACE
out vec4 frag_color;
#define FRAG frag_color
#else
#define FRAG gl_FragColor
#endif

float h(vec2 p) { p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
float vn(vec2 p) {
  vec2 i = floor(p), f = fract(p);
  f = f * f * (3.0 - 2.0 * f);
  return mix(mix(h(i), h(i + vec2(1.0, 0.0)), f.x), mix(h(i + vec2(0.0, 1.0)), h(i + vec2(1.0, 1.0)), f.x), f.y);
}
float fbm(vec2 p) {
  float a = 0.5, s = 0.0;
  for (int i = 0; i < 4; i++) { s += a * vn(p); p = p * 2.02 + vec2(17.0, 9.0); a *= 0.5; }
  return s;
}

vec3 hue_shift(vec3 c, float a) {
  vec3 k = vec3(0.57735027);
  float cs = cos(a);
  return clamp(c * cs + cross(k, c) * sin(a) + k * dot(k, c) * (1.0 - cs), 0.0, 1.0);
}

vec3 field(vec2 uv) {
  bool tinted = dot(u_tint, u_tint) > 0.0001;
  vec2 p = vec2(uv.x * u_res.x / max(u_res.y, 1.0), uv.y) * (tinted ? 1.45 : 1.6);
  float t = u_time * (tinted ? 0.24 : 0.14);
  vec2 q = vec2(fbm(p + vec2(t * 0.34, t * 0.16)), fbm(p + vec2(5.2, 1.3) - vec2(t * 0.28, t * 0.14)));
  float f = fbm(p + (tinted ? 2.65 : 2.4) * q + t * 0.14);
  float k = smoothstep(tinted ? 0.24 : 0.30, tinted ? 0.78 : 0.80, f);
  vec3 base = mix(vec3(0.988, 0.957, 0.918), vec3(0.110, 0.051, 0.098), u_dark);
  vec3 mid = mix(vec3(1.0, 0.835, 0.725), vec3(0.330, 0.100, 0.180), u_dark);
  vec3 hot = mix(vec3(0.980, 0.580, 0.440), vec3(0.700, 0.230, 0.190), u_dark);
  vec3 sun = mix(vec3(1.0, 0.850, 0.470), vec3(0.850, 0.480, 0.170), u_dark);
  if (tinted) {
    vec3 raw = clamp(u_tint, 0.0, 1.0);
    float mx = max(raw.r, max(raw.g, raw.b));
    float mn = min(raw.r, min(raw.g, raw.b));
    vec3 vivid = raw / max(mx, 0.001);
    float lum = dot(vivid, vec3(0.299, 0.587, 0.114));
    vivid = clamp(mix(vec3(lum), vivid, (mx - mn) < 0.08 ? 1.0 : 1.28), 0.0, 1.0);
    vec3 deep = hue_shift(vivid, -0.42);
    vec3 warm = hue_shift(vivid, 0.55);
    vec3 crest = hue_shift(vivid, 1.05);
    base = mix(mix(vec3(0.988, 0.978, 0.968), deep, 0.08), mix(vec3(0.055, 0.042, 0.070), deep * 0.20, 0.72), u_dark);
    mid  = mix(mix(vec3(0.985, 0.970, 0.958), vivid, 0.30), mix(vec3(0.090, 0.070, 0.110), vivid * 0.44, 0.86), u_dark);
    hot  = mix(mix(vec3(0.992, 0.968, 0.955), warm, 0.58), mix(vec3(0.130, 0.095, 0.145), warm * 0.78, 0.94), u_dark);
    sun  = mix(mix(vec3(1.000, 0.990, 0.975), crest, 0.52), mix(crest * 0.92, vec3(1.0, 0.96, 0.90), 0.16), u_dark);
  }
  vec3 c = mix(base, mid, smoothstep(0.0, 0.52, k));
  c = mix(c, hot, smoothstep(0.50, 0.96, k) * 0.90);
  c = mix(c, sun, smoothstep(0.42, 0.88, q.x) * smoothstep(0.18, 0.70, k) * (tinted ? 0.72 : 0.55));
  c = mix(c, base, u_calm);
  vec2 d = uv - 0.5;
  c *= 1.0 - dot(d, d) * mix(0.10, tinted ? 0.38 : 0.60, u_dark);
  c += (h(uv * u_res + fract(u_time)) - 0.5) / 255.0;
  return c;
}

float sd_triangle(vec2 p, vec2 p0, vec2 p1, vec2 p2) {
  vec2 e0 = p1 - p0, e1 = p2 - p1, e2 = p0 - p2;
  vec2 v0 = p - p0, v1 = p - p1, v2 = p - p2;
  vec2 pq0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
  vec2 pq1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
  vec2 pq2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
  float s = sign(e0.x * e2.y - e0.y * e2.x);
  vec2 d = min(min(vec2(dot(pq0, pq0), s * (v0.x * e0.y - v0.y * e0.x)), vec2(dot(pq1, pq1), s * (v1.x * e1.y - v1.y * e1.x))), vec2(dot(pq2, pq2), s * (v2.x * e2.y - v2.y * e2.x)));
  return -sqrt(d.x) * sign(d.y);
}

vec3 turn(vec3 p) {
  float cy = cos(u_turn.x), sy = sin(u_turn.x), cx = cos(u_turn.y), sx = sin(u_turn.y);
  p = vec3(cy * p.x + sy * p.z, p.y, -sy * p.x + cy * p.z);
  return vec3(p.x, cx * p.y - sx * p.z, sx * p.y + cx * p.z);
}

float scene(vec3 p) {
  p = turn(p);
  float ring = length(vec2(length(p.xy) - 0.80, p.z)) - 0.112;
  float s = sd_triangle(p.xy, vec2(-0.20, 0.27), vec2(-0.20, -0.27), vec2(0.28, 0.0)) - 0.08;
  float play = length(vec2(abs(s), p.z)) - 0.088;
  return min(ring, play);
}

vec3 normal_at(vec3 p) {
  vec2 e = vec2(0.0015, -0.0015);
  return normalize(e.xyy * scene(p + e.xyy) + e.yyx * scene(p + e.yyx) + e.yxy * scene(p + e.yxy) + e.xxx * scene(p + e.xxx));
}

vec3 tube(vec3 p, vec3 rd) {
  vec3 n = normal_at(p);
  vec3 o = turn(p);
  float g = clamp(0.5 - o.y * 0.56, 0.0, 1.0);
  vec3 base = mix(vec3(0.890, 0.200, 0.200), vec3(0.975, 0.470, 0.150), smoothstep(0.0, 0.5, g));
  base = mix(base, vec3(1.0, 0.790, 0.230), smoothstep(0.5, 1.0, g));
  vec3 l = normalize(vec3(-0.5, 0.75, 0.8));
  float diff = max(dot(n, l), 0.0);
  float fres = pow(1.0 - max(dot(n, -rd), 0.0), 3.0);
  float spec = pow(max(dot(n, normalize(l - rd)), 0.0), 90.0);
  vec3 r = reflect(rd, n);
  float strip = smoothstep(0.35, 0.6, r.y) * (1.0 - smoothstep(0.75, 0.95, r.y));
  vec3 c = base * (0.55 + 0.5 * diff);
  c += base * 0.3 * fres;
  c *= mix(0.82, 1.0, smoothstep(-0.6, 0.4, n.y));
  c += vec3(1.0, 0.96, 0.9) * (spec * 1.1 + strip * 0.3);
  return clamp(c, 0.0, 1.0);
}

vec4 logo(vec2 uv) {
  vec2 xy = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
  vec3 ro = vec3(0.0, 0.0, 3.0);
  vec3 rd = normalize(vec3(xy * 1.05, -2.8));
  // Only rays that pass near the mark are marched.
  float b = dot(ro, rd);
  float disc = b * b - dot(ro, ro) + 1.0;
  if (disc < 0.0) return vec4(0.0);
  float t = max(-b - sqrt(disc), 0.0);
  float far = -b + sqrt(disc);
  float pix = 2.6 / max(u_res.y, 1.0);
  float best = 1e3, best_t = t;
  for (int i = 0; i < 80; i++) {
    float d = scene(ro + rd * t);
    float edge = d / (pix * t * 0.37);
    if (edge < best) { best = edge; best_t = t; }
    if (d < 0.0004 || t > far) break;
    t += d * 0.9;
  }
  // Coverage from how near the ray came, for edges without extra rays.
  float a = clamp(1.0 - best, 0.0, 1.0);
  if (a <= 0.0) return vec4(0.0);
  return vec4(tube(ro + rd * best_t, rd) * a, a);
}

void main() {
  vec4 c = u_mode < 0.5 ? vec4(field(v_uv), 1.0) : logo(v_uv);
  // Premultiplied, as egui blends.
  FRAG = c * u_alpha;
}
"#;

const VERTEX: &str = r#"
OUT vec2 v_uv;
void main() {
  vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
  v_uv = vec2(p.x, 1.0 - p.y);
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

/// [`VERTEX`] and [`FRAGMENT`] in WGSL; keep the two in step.
const WGSL: &str = r#"
struct U {
  res: vec2<f32>,
  time: f32,
  mode: f32,
  turn: vec2<f32>,
  dark: f32,
  alpha: f32,
  calm: f32,
  tint_r: f32,
  tint_g: f32,
  tint_b: f32,
};
@group(0) @binding(0) var<uniform> u: U;

struct VOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VOut {
  let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
  var o: VOut;
  o.uv = vec2<f32>(p.x, 1.0 - p.y);
  o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
  return o;
}

fn h(q: vec2<f32>) -> f32 {
  var p = fract(q * vec2<f32>(123.34, 456.21));
  p = p + dot(p, p + 45.32);
  return fract(p.x * p.y);
}
fn vn(p: vec2<f32>) -> f32 {
  let i = floor(p);
  var f = fract(p);
  f = f * f * (3.0 - 2.0 * f);
  return mix(mix(h(i), h(i + vec2<f32>(1.0, 0.0)), f.x), mix(h(i + vec2<f32>(0.0, 1.0)), h(i + vec2<f32>(1.0, 1.0)), f.x), f.y);
}
fn fbm(q: vec2<f32>) -> f32 {
  var p = q;
  var a = 0.5;
  var s = 0.0;
  for (var i = 0; i < 4; i = i + 1) {
    s = s + a * vn(p);
    p = p * 2.02 + vec2<f32>(17.0, 9.0);
    a = a * 0.5;
  }
  return s;
}

fn hue_shift(c: vec3<f32>, a: f32) -> vec3<f32> {
  let k = vec3<f32>(0.57735027);
  let cs = cos(a);
  return clamp(c * cs + cross(k, c) * sin(a) + k * dot(k, c) * (1.0 - cs), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn field(uv: vec2<f32>) -> vec3<f32> {
  let utint = vec3<f32>(u.tint_r, u.tint_g, u.tint_b);
  let tinted = dot(utint, utint) > 0.0001;
  let scale = select(1.6, 1.45, tinted);
  let p = vec2<f32>(uv.x * u.res.x / max(u.res.y, 1.0), uv.y) * scale;
  let t = u.time * select(0.14, 0.24, tinted);
  let q = vec2<f32>(fbm(p + vec2<f32>(t * 0.34, t * 0.16)), fbm(p + vec2<f32>(5.2, 1.3) - vec2<f32>(t * 0.28, t * 0.14)));
  let f = fbm(p + select(2.4, 2.65, tinted) * q + t * 0.14);
  let k = smoothstep(select(0.30, 0.24, tinted), select(0.80, 0.78, tinted), f);
  var base = mix(vec3<f32>(0.988, 0.957, 0.918), vec3<f32>(0.110, 0.051, 0.098), u.dark);
  var mid = mix(vec3<f32>(1.0, 0.835, 0.725), vec3<f32>(0.330, 0.100, 0.180), u.dark);
  var hot = mix(vec3<f32>(0.980, 0.580, 0.440), vec3<f32>(0.700, 0.230, 0.190), u.dark);
  var sun = mix(vec3<f32>(1.0, 0.850, 0.470), vec3<f32>(0.850, 0.480, 0.170), u.dark);
  if (tinted) {
    let raw = clamp(utint, vec3<f32>(0.0), vec3<f32>(1.0));
    let mx = max(raw.r, max(raw.g, raw.b));
    let mn = min(raw.r, min(raw.g, raw.b));
    var vivid = raw / max(mx, 0.001);
    let lum = dot(vivid, vec3<f32>(0.299, 0.587, 0.114));
    vivid = clamp(mix(vec3<f32>(lum), vivid, select(1.28, 1.0, (mx - mn) < 0.08)), vec3<f32>(0.0), vec3<f32>(1.0));
    let deep = hue_shift(vivid, -0.42);
    let warm = hue_shift(vivid, 0.55);
    let crest = hue_shift(vivid, 1.05);
    base = mix(mix(vec3<f32>(0.988, 0.978, 0.968), deep, 0.08), mix(vec3<f32>(0.055, 0.042, 0.070), deep * 0.20, 0.72), u.dark);
    mid  = mix(mix(vec3<f32>(0.985, 0.970, 0.958), vivid, 0.30), mix(vec3<f32>(0.090, 0.070, 0.110), vivid * 0.44, 0.86), u.dark);
    hot  = mix(mix(vec3<f32>(0.992, 0.968, 0.955), warm, 0.58), mix(vec3<f32>(0.130, 0.095, 0.145), warm * 0.78, 0.94), u.dark);
    sun  = mix(mix(vec3<f32>(1.000, 0.990, 0.975), crest, 0.52), mix(crest * 0.92, vec3<f32>(1.0, 0.96, 0.90), 0.16), u.dark);
  }
  var c = mix(base, mid, smoothstep(0.0, 0.52, k));
  c = mix(c, hot, smoothstep(0.50, 0.96, k) * 0.90);
  c = mix(c, sun, smoothstep(0.42, 0.88, q.x) * smoothstep(0.18, 0.70, k) * select(0.55, 0.72, tinted));
  c = mix(c, base, u.calm);
  let d = uv - 0.5;
  c = c * (1.0 - dot(d, d) * mix(0.10, select(0.60, 0.38, tinted), u.dark));
  c = c + (h(uv * u.res + fract(u.time)) - 0.5) / 255.0;
  return c;
}

fn sd_triangle(p: vec2<f32>, p0: vec2<f32>, p1: vec2<f32>, p2: vec2<f32>) -> f32 {
  let e0 = p1 - p0;
  let e1 = p2 - p1;
  let e2 = p0 - p2;
  let v0 = p - p0;
  let v1 = p - p1;
  let v2 = p - p2;
  let pq0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
  let pq1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
  let pq2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
  let s = sign(e0.x * e2.y - e0.y * e2.x);
  let d = min(min(vec2<f32>(dot(pq0, pq0), s * (v0.x * e0.y - v0.y * e0.x)), vec2<f32>(dot(pq1, pq1), s * (v1.x * e1.y - v1.y * e1.x))), vec2<f32>(dot(pq2, pq2), s * (v2.x * e2.y - v2.y * e2.x)));
  return -sqrt(d.x) * sign(d.y);
}

fn turn(q: vec3<f32>) -> vec3<f32> {
  let cy = cos(u.turn.x);
  let sy = sin(u.turn.x);
  let cx = cos(u.turn.y);
  let sx = sin(u.turn.y);
  let p = vec3<f32>(cy * q.x + sy * q.z, q.y, -sy * q.x + cy * q.z);
  return vec3<f32>(p.x, cx * p.y - sx * p.z, sx * p.y + cx * p.z);
}

fn scene(q: vec3<f32>) -> f32 {
  let p = turn(q);
  let ring = length(vec2<f32>(length(p.xy) - 0.80, p.z)) - 0.112;
  let s = sd_triangle(p.xy, vec2<f32>(-0.20, 0.27), vec2<f32>(-0.20, -0.27), vec2<f32>(0.28, 0.0)) - 0.08;
  let play = length(vec2<f32>(abs(s), p.z)) - 0.088;
  return min(ring, play);
}

fn normal_at(p: vec3<f32>) -> vec3<f32> {
  let e = vec2<f32>(0.0015, -0.0015);
  return normalize(e.xyy * scene(p + e.xyy) + e.yyx * scene(p + e.yyx) + e.yxy * scene(p + e.yxy) + e.xxx * scene(p + e.xxx));
}

fn tube(p: vec3<f32>, rd: vec3<f32>) -> vec3<f32> {
  let n = normal_at(p);
  let o = turn(p);
  let g = clamp(0.5 - o.y * 0.56, 0.0, 1.0);
  var base = mix(vec3<f32>(0.890, 0.200, 0.200), vec3<f32>(0.975, 0.470, 0.150), smoothstep(0.0, 0.5, g));
  base = mix(base, vec3<f32>(1.0, 0.790, 0.230), smoothstep(0.5, 1.0, g));
  let l = normalize(vec3<f32>(-0.5, 0.75, 0.8));
  let diff = max(dot(n, l), 0.0);
  let fres = pow(1.0 - max(dot(n, -rd), 0.0), 3.0);
  let spec = pow(max(dot(n, normalize(l - rd)), 0.0), 90.0);
  let r = reflect(rd, n);
  let strip = smoothstep(0.35, 0.6, r.y) * (1.0 - smoothstep(0.75, 0.95, r.y));
  var c = base * (0.55 + 0.5 * diff);
  c = c + base * 0.3 * fres;
  c = c * mix(0.82, 1.0, smoothstep(-0.6, 0.4, n.y));
  c = c + vec3<f32>(1.0, 0.96, 0.9) * (spec * 1.1 + strip * 0.3);
  return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn logo(uv: vec2<f32>) -> vec4<f32> {
  let xy = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
  let ro = vec3<f32>(0.0, 0.0, 3.0);
  let rd = normalize(vec3<f32>(xy * 1.05, -2.8));
  let b = dot(ro, rd);
  let disc = b * b - dot(ro, ro) + 1.0;
  if (disc < 0.0) { return vec4<f32>(0.0); }
  var t = max(-b - sqrt(disc), 0.0);
  let far = -b + sqrt(disc);
  let pix = 2.6 / max(u.res.y, 1.0);
  var best = 1e3;
  var best_t = t;
  for (var i = 0; i < 80; i = i + 1) {
    let d = scene(ro + rd * t);
    let edge = d / (pix * t * 0.37);
    if (edge < best) { best = edge; best_t = t; }
    if (d < 0.0004 || t > far) { break; }
    t = t + d * 0.9;
  }
  let a = clamp(1.0 - best, 0.0, 1.0);
  if (a <= 0.0) { return vec4<f32>(0.0); }
  return vec4<f32>(tube(ro + rd * best_t, rd) * a, a);
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
  var c: vec4<f32>;
  if (u.mode < 0.5) {
    c = vec4<f32>(field(in.uv), 1.0);
  } else {
    c = logo(in.uv);
  }
  return c * u.alpha;
}
"#;

const UNIFORMS: [&str; 8] = ["u_res", "u_time", "u_mode", "u_turn", "u_dark", "u_alpha", "u_calm", "u_tint"];

/// How the field and the mark are drawn this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    /// Seconds: the field drifts with it.
    pub time: f32,
    pub dark: bool,
    /// 0 to 1: how far the field settles toward its plain base, behind text.
    pub calm: f32,
    /// 0 to 1, over what was drawn before.
    pub alpha: f32,
    /// Optional song-derived RGB tint (0..1); [0, 0, 0] keeps the signature peach splash palette.
    pub tint: [f32; 3],
}

/// Which GPU the window draws with, from eframe's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gpu {
    Gl,
    Wgpu(wgpu::TextureFormat),
}

impl Gpu {
    /// The window's, unless shaders are off (`YTM_NO_SHADER`, as for the background).
    pub fn of(frame: &eframe::Frame) -> Option<Self> {
        if std::env::var_os("YTM_NO_SHADER").is_some() || failed() {
            return None;
        }
        match (frame.wgpu_render_state(), frame.gl()) {
            (Some(rs), _) => Some(Self::Wgpu(rs.target_format)),
            (None, Some(_)) => Some(Self::Gl),
            _ => None,
        }
    }
}

static FAILED: AtomicBool = AtomicBool::new(false);

/// The shader couldn't be made here: the caller draws the flat gradient and the icon.
pub fn failed() -> bool {
    FAILED.load(Ordering::Relaxed)
}

struct Gl {
    program: glow::Program,
    vao: glow::VertexArray,
    loc: [Option<glow::UniformLocation>; 8],
}

static GL: Mutex<Option<Gl>> = Mutex::new(None);

/// The flow field over `rect`.
pub fn field(painter: &egui::Painter, gpu: Gpu, rect: egui::Rect, look: Look) {
    paint(painter, gpu, rect, 0.0, [0.0, 0.0], look);
}

/// The mark, filling the square `rect`, turned `[about its upright, toward the viewer]`
/// in radians.
pub fn mark(painter: &egui::Painter, gpu: Gpu, rect: egui::Rect, turn: [f32; 2], look: Look) {
    paint(painter, gpu, rect, 1.0, turn, look);
}

fn paint(painter: &egui::Painter, gpu: Gpu, rect: egui::Rect, mode: f32, turn: [f32; 2], look: Look) {
    let u = Uniforms { mode, turn, look };
    match gpu {
        Gpu::Wgpu(format) => {
            painter.add(eframe::egui_wgpu::Callback::new_paint_callback(rect, WgpuPaint { u, rect, format, draw: AtomicUsize::new(0) }));
        }
        Gpu::Gl => {
            let cb = eframe::egui_glow::CallbackFn::new(move |info, painter| {
                let gl = painter.gl();
                let mut guard = GL.lock().unwrap();
                if guard.is_none() && !failed() {
                    match make_gl(gl) {
                        Ok(s) => *guard = Some(s),
                        Err(e) => {
                            log::warn!("splash shader unavailable: {e:#}");
                            FAILED.store(true, Ordering::Relaxed);
                        }
                    }
                }
                let Some(s) = guard.as_ref() else { return };
                let vp = info.viewport_in_pixels();
                let [res, time, mode, turn, dark, alpha, calm, tint] = s.loc.each_ref();
                // SAFETY: the program and vertex array were made on this context.
                unsafe {
                    gl.use_program(Some(s.program));
                    gl.bind_vertex_array(Some(s.vao));
                    gl.uniform_2_f32(res.as_ref(), vp.width_px as f32, vp.height_px as f32);
                    gl.uniform_1_f32(time.as_ref(), u.look.time);
                    gl.uniform_1_f32(mode.as_ref(), u.mode);
                    gl.uniform_2_f32(turn.as_ref(), u.turn[0], u.turn[1]);
                    gl.uniform_1_f32(dark.as_ref(), if u.look.dark { 1.0 } else { 0.0 });
                    gl.uniform_1_f32(alpha.as_ref(), u.look.alpha.clamp(0.0, 1.0));
                    gl.uniform_1_f32(calm.as_ref(), u.look.calm);
                    gl.uniform_3_f32(tint.as_ref(), u.look.tint[0], u.look.tint[1], u.look.tint[2]);
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                }
            });
            painter.add(egui::PaintCallback { rect, callback: Arc::new(cb) });
        }
    }
}

fn make_gl(gl: &glow::Context) -> anyhow::Result<Gl> {
    let version = eframe::egui_glow::ShaderVersion::get(gl);
    let header = format!(
        "{}\n#define NEW_SHADER_INTERFACE {}\n{}\n",
        version.version_declaration(),
        version.is_new_shader_interface() as i32,
        if version.is_new_shader_interface() { "#define IN in\n#define OUT out" } else { "#define IN varying\n#define OUT varying" }
    );
    // SAFETY: plain object creation on the current context; everything made is either kept
    // or deleted before returning.
    unsafe {
        let program = gl.create_program().map_err(anyhow::Error::msg)?;
        let mut shaders = Vec::new();
        for (kind, src) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
            let s = gl.create_shader(kind).map_err(anyhow::Error::msg)?;
            gl.shader_source(s, &format!("{header}{src}"));
            gl.compile_shader(s);
            if !gl.get_shader_compile_status(s) {
                let log = gl.get_shader_info_log(s);
                gl.delete_shader(s);
                gl.delete_program(program);
                anyhow::bail!("shader: {log}");
            }
            gl.attach_shader(program, s);
            shaders.push(s);
        }
        gl.link_program(program);
        let linked = gl.get_program_link_status(program);
        for s in shaders {
            gl.detach_shader(program, s);
            gl.delete_shader(s);
        }
        if !linked {
            let log = gl.get_program_info_log(program);
            gl.delete_program(program);
            anyhow::bail!("link: {log}");
        }
        let vao = gl.create_vertex_array().map_err(anyhow::Error::msg)?;
        let loc = UNIFORMS.map(|n| gl.get_uniform_location(program, n));
        Ok(Gl { program, vao, loc })
    }
}

#[derive(Clone, Copy)]
struct Uniforms {
    mode: f32,
    turn: [f32; 2],
    look: Look,
}

/// The wgpu side, kept in egui-wgpu's callback resources once made.
struct Wgpu {
    pipeline: wgpu::RenderPipeline,
    /// One for each draw in a frame (the field and a mark or two): every draw's uniforms
    /// are written before any is painted.
    draws: Vec<(wgpu::Buffer, wgpu::BindGroup)>,
    next: usize,
}

const WGPU_DRAWS: usize = 6;

struct WgpuPaint {
    u: Uniforms,
    rect: egui::Rect,
    format: wgpu::TextureFormat,
    draw: AtomicUsize,
}

fn make_wgpu(device: &wgpu::Device, format: wgpu::TextureFormat) -> Wgpu {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("splash"), source: wgpu::ShaderSource::Wgsl(WGSL.into()) });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splash"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        }],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("splash"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("splash"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_main"), buffers: &[], compilation_options: Default::default() },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    });
    let draws = (0..WGPU_DRAWS)
        .map(|_| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("splash uniforms"),
                size: 48,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("splash"),
                layout: &layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
            });
            (buffer, group)
        })
        .collect();
    Wgpu { pipeline, draws, next: 0 }
}

impl eframe::egui_wgpu::CallbackTrait for WgpuPaint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &eframe::egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut eframe::egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if resources.get::<Wgpu>().is_none() {
            resources.insert(make_wgpu(device, self.format));
        }
        let Some(s) = resources.get_mut::<Wgpu>() else {
            return Vec::new();
        };
        let draw = s.next;
        s.next = (s.next + 1) % s.draws.len();
        self.draw.store(draw, Ordering::Relaxed);
        let u = &self.u;
        let px = self.rect.size() * screen.pixels_per_point;
        let values = [px.x, px.y, u.look.time, u.mode, u.turn[0], u.turn[1], if u.look.dark { 1.0 } else { 0.0 }, u.look.alpha.clamp(0.0, 1.0), u.look.calm, u.look.tint[0], u.look.tint[1], u.look.tint[2]];
        queue.write_buffer(&s.draws[draw].0, 0, &values.iter().flat_map(|f| f.to_ne_bytes()).collect::<Vec<u8>>());
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &eframe::egui_wgpu::CallbackResources) {
        let Some(s) = resources.get::<Wgpu>() else {
            return;
        };
        pass.set_pipeline(&s.pipeline);
        pass.set_bind_group(0, &s.draws[self.draw.load(Ordering::Relaxed)].1, &[]);
        pass.draw(0..3, 0..1);
    }
}
