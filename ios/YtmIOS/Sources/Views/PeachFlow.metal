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

/// Domain-warped fractal Brownian motion silk overlay blended ON TOP of the Spotify-style gradient.
/// Adds visible, organic liquid light/shadow ribbons tinted harmoniously to the current song.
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

    float t = time * 0.14;
    float2 q = float2(
        pf_fbm(p + float2(t * 0.32, t * 0.20)),
        pf_fbm(p + float2(5.2, 1.3) - float2(t * 0.27, t * 0.16))
    );
    float f = pf_fbm(p + 2.55 * q + t * 0.11);
    float k = smoothstep(0.24, 0.80, f);
    float ridge = smoothstep(0.42, 0.88, q.x) * smoothstep(0.22, 0.76, k);

    float3 a = clamp(accent, 0.0, 1.0);
    // Warm/cool harmonic companion colour so silk bands shimmer subtly without turning muddy
    float3 harmonic = clamp(float3(
        a.b * 0.35 + a.r * 0.72 + 0.06,
        a.r * 0.20 + a.g * 0.82 + 0.05,
        a.g * 0.30 + a.b * 0.75 + 0.08
    ), 0.0, 1.0);
    float3 crest = clamp(mix(a, float3(1.0, 0.98, 0.96), 0.38), 0.0, 1.0);

    // Modulate the underlying Spotify gradient with visible flowing silk bands & soft luminous crests
    float3 under = float3(currentColor.rgb);
    float3 deepened = under * mix(0.68, 1.18, k);
    float3 tinted = mix(deepened, harmonic * 0.92, smoothstep(0.45, 0.95, k) * 0.42);
    tinted = mix(tinted, crest, ridge * 0.34);

    // Gentle vertical weighting so Now Playing flows edge-to-edge while list pages stay calm near the bottom
    float vWeight = mix(1.0, 0.58, smoothstep(0.25, 0.95, uv.y));
    float3 outCol = mix(under, tinted, clamp(strength * vWeight, 0.0, 0.85));

    // Subtle film dither so smooth gradients never band on OLED
    outCol += (pf_hash(position + fract(time)) - 0.5) / 255.0;
    return half4(half3(clamp(outCol, 0.0, 1.0)), currentColor.a);
}
