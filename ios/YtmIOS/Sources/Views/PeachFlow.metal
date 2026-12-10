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

/// Domain-warped fractal Brownian motion flow field tinted smoothly to the playing track's colour.
[[ stitchable ]] half4 peachFlowField(
    float2 position,
    half4 currentColor,
    float2 size,
    float time,
    float3 accent,
    float intensity
) {
    float2 safeSize = max(size, float2(1.0, 1.0));
    float2 uv = position / safeSize;
    float aspect = safeSize.x / safeSize.y;
    float2 p = float2(uv.x * aspect, uv.y) * 1.45;

    float t = time * 0.11;
    float2 q = float2(
        pf_fbm(p + float2(t * 0.30, t * 0.18)),
        pf_fbm(p + float2(5.2, 1.3) - float2(t * 0.25, t * 0.14))
    );
    float f = pf_fbm(p + 2.35 * q + t * 0.09);
    float k = smoothstep(0.28, 0.82, f);

    float3 a = clamp(accent, 0.0, 1.0);
    float3 shift = float3(
        a.b * 0.42 + a.r * 0.58,
        a.r * 0.22 + a.g * 0.78,
        a.g * 0.32 + a.b * 0.68
    );

    float3 base = mix(float3(0.032, 0.030, 0.042), a, 0.14);
    float3 mid  = mix(float3(0.055, 0.050, 0.072), a, 0.44);
    float3 hot  = mix(float3(0.080, 0.072, 0.100), shift, 0.68);
    float3 sun  = mix(float3(0.140, 0.125, 0.160), a * 1.15, 0.78);

    float3 c = mix(base, mid, smoothstep(0.0, 0.55, k));
    c = mix(c, hot, smoothstep(0.55, 1.0, k) * 0.80);
    c = mix(c, sun, smoothstep(0.45, 0.90, q.x) * smoothstep(0.20, 0.72, k) * 0.48);

    // Soft vertical falloff so the top breathes with liquid silk while lower content stays calm & legible
    float verticalMask = mix(1.0, 0.26, smoothstep(0.05, 0.92, uv.y));
    float3 deepBottom = float3(0.024, 0.023, 0.032);
    float3 finalCol = mix(deepBottom, c, clamp(intensity * 1.65 * verticalMask, 0.0, 1.0));

    // Tiny film dither to prevent gradient banding on OLED displays
    finalCol += (pf_hash(position + fract(time)) - 0.5) / 255.0;
    return half4(half3(clamp(finalCol, 0.0, 1.0)), 1.0h);
}
