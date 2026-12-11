#include <metal_stdlib>
#include <SwiftUI/SwiftUI_Metal.h>
using namespace metal;

static inline float pf_hash(float2 p) {
    p = fract(p * float2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

static inline float pf_vn(float2 p) {
    float2 i = floor(p);
    float2 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float a = pf_hash(i);
    float b = pf_hash(i + float2(1.0, 0.0));
    float c = pf_hash(i + float2(0.0, 1.0));
    float d = pf_hash(i + float2(1.0, 1.0));
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

static inline float pf_fbm(float2 p) {
    float a = 0.5;
    float s = 0.0;
    for (int i = 0; i < 4; i++) {
        s += a * pf_vn(p);
        p = p * 2.02 + float2(17.0, 9.0);
        a *= 0.5;
    }
    return s;
}

static inline float3 pf_hue_shift(float3 c, float angle) {
    float3 k = float3(0.57735027);
    float cs = cos(angle);
    return clamp(c * cs + cross(k, c) * sin(angle) + k * dot(k, c) * (1.0 - cs), 0.0, 1.0);
}

/// Opening-splash liquid silk flow field dynamically palette-shifted to the playing track,
/// layered visibly over the Spotify-style ambient gradient.
[[ stitchable ]] half4 peachFlowField(
    float2 position,
    half4 currentColor,
    float2 size,
    float time,
    float3 accent,
    float strength
) {
    float2 safeSize = max(size, float2(1.0, 1.0));
    float2 uv = position / safeSize;
    float aspect = safeSize.x / safeSize.y;
    float2 p = float2(uv.x * aspect, uv.y) * 1.45;

    float t = time * 0.24;
    float2 q = float2(
        pf_fbm(p + float2(t * 0.34, t * 0.16)),
        pf_fbm(p + float2(5.2, 1.3) - float2(t * 0.28, t * 0.14))
    );
    float f = pf_fbm(p + 2.65 * q + t * 0.14);
    float k = smoothstep(0.24, 0.78, f);
    float ridge = smoothstep(0.42, 0.88, q.x) * smoothstep(0.18, 0.70, k);

    float3 raw = clamp(accent, 0.0, 1.0);
    float mx = max(raw.r, max(raw.g, raw.b));
    float mn = min(raw.r, min(raw.g, raw.b));
    float3 vivid = raw / max(mx, 0.001);
    float lum = dot(vivid, float3(0.299, 0.587, 0.114));
    vivid = clamp(mix(float3(lum), vivid, (mx - mn) < 0.08 ? 1.0 : 1.28), 0.0, 1.0);

    float3 deep  = pf_hue_shift(vivid, -0.42);
    float3 warm  = pf_hue_shift(vivid,  0.55);
    float3 crest = pf_hue_shift(vivid,  1.05);

    float3 base = mix(float3(0.055, 0.042, 0.070), deep * 0.20, 0.72);
    float3 mid  = mix(float3(0.090, 0.070, 0.110), vivid * 0.44, 0.86);
    float3 hot  = mix(float3(0.130, 0.095, 0.145), warm * 0.78, 0.94);
    float3 sun  = mix(crest * 0.92, float3(1.0, 0.96, 0.90), 0.16);

    float3 silk = mix(base, mid, smoothstep(0.0, 0.52, k));
    silk = mix(silk, hot, smoothstep(0.50, 0.96, k) * 0.90);
    silk = mix(silk, sun, ridge * 0.72);

    // Blend silk richly over the Spotify gradient, strongest up top & across Now Playing
    float3 under = float3(currentColor.rgb);
    float vWeight = mix(1.0, 0.52, smoothstep(0.20, 0.95, uv.y));
    float3 outCol = mix(under, silk, clamp(strength * vWeight, 0.0, 0.84));

    outCol += (pf_hash(position + fract(time)) - 0.5) / 255.0;
    return half4(half3(clamp(outCol, 0.0, 1.0)), currentColor.a);
}
