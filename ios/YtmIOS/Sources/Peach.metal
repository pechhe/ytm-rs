// The splash's and the welcome's drawing, as on the Mac (`src/splash.rs`, kept in step):
// a peach flow field, and the app icon's mark in 3D, raymarched (the ring and the play
// button as glossy tubes, red to yellow). SwiftUI color effects: `position` is in points
// from the top left, `size` the view's, `scale` its pixels a point.
#include <metal_stdlib>
#include <SwiftUI/SwiftUI_Metal.h>
using namespace metal;

static float h(float2 p) {
    p = fract(p * float2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

static float vn(float2 p) {
    float2 i = floor(p), f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(mix(h(i), h(i + float2(1, 0)), f.x), mix(h(i + float2(0, 1)), h(i + float2(1, 1)), f.x), f.y);
}

static float fbm(float2 p) {
    float a = 0.5, s = 0.0;
    for (int i = 0; i < 4; i++) { s += a * vn(p); p = p * 2.02 + float2(17, 9); a *= 0.5; }
    return s;
}

[[ stitchable ]] half4 peachField(float2 position, half4 color, float2 size, float time, float dark, float calm) {
    float2 uv = position / max(size, float2(1));
    float2 p = float2(uv.x * size.x / max(size.y, 1.0), uv.y) * 1.6;
    float t = time * 0.14;
    float2 q = float2(fbm(p + t * 0.30), fbm(p + float2(5.2, 1.3) - t * 0.25));
    float f = fbm(p + 2.4 * q + t * 0.10);
    float k = smoothstep(0.30, 0.80, f);
    float3 base = mix(float3(0.988, 0.957, 0.918), float3(0.110, 0.051, 0.098), dark);
    float3 mid = mix(float3(1.0, 0.835, 0.725), float3(0.330, 0.100, 0.180), dark);
    float3 hot = mix(float3(0.980, 0.580, 0.440), float3(0.700, 0.230, 0.190), dark);
    float3 sun = mix(float3(1.0, 0.850, 0.470), float3(0.850, 0.480, 0.170), dark);
    float3 c = mix(base, mid, smoothstep(0.0, 0.55, k));
    c = mix(c, hot, smoothstep(0.55, 1.0, k) * 0.85);
    c = mix(c, sun, smoothstep(0.45, 0.9, q.x) * smoothstep(0.2, 0.7, k) * 0.55);
    c = mix(c, base, calm);
    float2 d = uv - 0.5;
    c *= 1.0 - dot(d, d) * mix(0.12, 0.6, dark);
    c += (h(position + fract(time)) - 0.5) / 255.0;
    return half4(half3(c), 1.0) * color.a;
}

static float sd_triangle(float2 p, float2 p0, float2 p1, float2 p2) {
    float2 e0 = p1 - p0, e1 = p2 - p1, e2 = p0 - p2;
    float2 v0 = p - p0, v1 = p - p1, v2 = p - p2;
    float2 pq0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
    float2 pq1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
    float2 pq2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
    float s = sign(e0.x * e2.y - e0.y * e2.x);
    float2 d = min(min(float2(dot(pq0, pq0), s * (v0.x * e0.y - v0.y * e0.x)), float2(dot(pq1, pq1), s * (v1.x * e1.y - v1.y * e1.x))),
                   float2(dot(pq2, pq2), s * (v2.x * e2.y - v2.y * e2.x)));
    return -sqrt(d.x) * sign(d.y);
}

static float3 turned(float3 p, float2 turn) {
    float cy = cos(turn.x), sy = sin(turn.x), cx = cos(turn.y), sx = sin(turn.y);
    p = float3(cy * p.x + sy * p.z, p.y, -sy * p.x + cy * p.z);
    return float3(p.x, cx * p.y - sx * p.z, sx * p.y + cx * p.z);
}

static float scene(float3 p, float2 turn) {
    p = turned(p, turn);
    float ring = length(float2(length(p.xy) - 0.80, p.z)) - 0.112;
    float s = sd_triangle(p.xy, float2(-0.20, 0.27), float2(-0.20, -0.27), float2(0.28, 0.0)) - 0.08;
    float play = length(float2(abs(s), p.z)) - 0.088;
    return min(ring, play);
}

static float3 normal_at(float3 p, float2 turn) {
    float2 e = float2(0.0015, -0.0015);
    return normalize(e.xyy * scene(p + e.xyy, turn) + e.yyx * scene(p + e.yyx, turn) + e.yxy * scene(p + e.yxy, turn) + e.xxx * scene(p + e.xxx, turn));
}

static float3 tube(float3 p, float3 rd, float2 turn) {
    float3 n = normal_at(p, turn);
    float3 o = turned(p, turn);
    float g = clamp(0.5 - o.y * 0.56, 0.0, 1.0);
    float3 base = mix(float3(0.890, 0.200, 0.200), float3(0.975, 0.470, 0.150), smoothstep(0.0, 0.5, g));
    base = mix(base, float3(1.0, 0.790, 0.230), smoothstep(0.5, 1.0, g));
    float3 l = normalize(float3(-0.5, 0.75, 0.8));
    float diff = max(dot(n, l), 0.0);
    float fres = pow(1.0 - max(dot(n, -rd), 0.0), 3.0);
    float spec = pow(max(dot(n, normalize(l - rd)), 0.0), 90.0);
    float3 r = reflect(rd, n);
    float strip = smoothstep(0.35, 0.6, r.y) * (1.0 - smoothstep(0.75, 0.95, r.y));
    float3 c = base * (0.55 + 0.5 * diff);
    c += base * 0.3 * fres;
    c *= mix(0.82, 1.0, smoothstep(-0.6, 0.4, n.y));
    c += float3(1.0, 0.96, 0.9) * (spec * 1.1 + strip * 0.3);
    return clamp(c, 0.0, 1.0);
}

/// The mark, filling the view, turned `turn` (about its upright, toward the viewer).
[[ stitchable ]] half4 peachMark(float2 position, half4 color, float2 size, float scale, float2 turn) {
    float2 uv = position / max(size, float2(1));
    float2 xy = float2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    float3 ro = float3(0, 0, 3);
    float3 rd = normalize(float3(xy * 1.05, -2.8));
    // Only rays that pass near the mark are marched.
    float b = dot(ro, rd);
    float disc = b * b - dot(ro, ro) + 1.0;
    if (disc < 0.0) return half4(0);
    float t = max(-b - sqrt(disc), 0.0);
    float far = -b + sqrt(disc);
    float pix = 2.6 / max(size.y * scale, 1.0);
    float best = 1e3, best_t = t;
    for (int i = 0; i < 80; i++) {
        float d = scene(ro + rd * t, turn);
        float edge = d / (pix * t * 0.37);
        if (edge < best) { best = edge; best_t = t; }
        if (d < 0.0004 || t > far) break;
        t += d * 0.9;
    }
    // Coverage from how near the ray came, for edges without extra rays.
    float a = clamp(1.0 - best, 0.0, 1.0);
    if (a <= 0.0) return half4(0);
    return half4(half3(tube(ro + rd * best_t, rd, turn) * a), half(a)) * color.a;
}
