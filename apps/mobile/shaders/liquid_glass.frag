#version 460 core

// BotSeat Liquid Glass backdrop-filter shader (ImageFilter.shader).
//
// Contract: specs/014 design.md §3.2.2 and docs/screen-and-ffi-contract.md §3.1.
// Used as `ImageFilter.compose(outer: ImageFilter.shader(this), inner: blur)`
// on a BackdropFilter, so uBackgroundTex is the REAL blurred backdrop bound by
// the engine and uSize is that backdrop texture size. Everything is computed in
// PHYSICAL pixels in screen space; the glass rect is described by
// uRectOrigin / uRectSize (resolved from the surface's render geometry).
//
// Layers: convex lens edge refraction with per-channel dispersion, luminance
// preserving saturation + brightness, tint, crisp Fresnel specular rim and a
// soft inner glow. Output is premultiplied and anti-aliased against the SDF.
//
// NOTE: no early returns (impellerc rejects multiple returns with samplers).

#include <flutter/runtime_effect.glsl>

precision highp float;

uniform vec2 uSize;                 // engine-bound: backdrop texture size (physical px)
uniform float uDpr;                 // device pixel ratio
uniform vec2 uRectOrigin;           // glass surface origin (physical px, screen space)
uniform vec2 uRectSize;             // glass surface size (physical px)
uniform float uRadius;              // physical corner radius
uniform float uRimWidth;            // physical refraction rim band (> 0)
uniform float uRefractionStrength;  // lens displacement as a fraction of min half-size
uniform float uChromaticAberration; // relative per-channel displacement spread
uniform float uSpecularAngle;       // radians, -0.7854 = light from top-left
uniform float uRimHighlightAlpha;   // specular rim intensity
uniform vec4 uTintColor;            // straight (non-premultiplied) tint
uniform float uSaturation;          // luminance-preserving saturation
uniform float uBrightness;          // brightness scale
uniform float uIsDark;              // 0.0 light / 1.0 dark
uniform float uPressBoost;          // 0.0 .. 1.0 transient press highlight
uniform sampler2D uBackgroundTex;   // engine-bound: blurred backdrop

out vec4 fragColor;

// Signed distance to a rounded box centred at the origin (negative inside).
float roundedBoxSdf(vec2 p, vec2 halfSize, float r) {
  vec2 q = abs(p) - halfSize + vec2(r);
  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

vec4 sampleBackdrop(vec2 px) {
  vec2 uv = clamp(px / max(uSize, vec2(1.0)), vec2(0.0), vec2(1.0));
#ifdef IMPELLER_TARGET_OPENGLES
  uv.y = 1.0 - uv.y;
#endif
  return texture(uBackgroundTex, uv);
}

void main() {
  vec2 frag = FlutterFragCoord().xy;
  vec2 halfSize = max(uRectSize * 0.5, vec2(0.5));
  float minHalf = min(halfSize.x, halfSize.y);
  float radius = min(uRadius, minHalf);
  vec2 center = uRectOrigin + uRectSize * 0.5;
  vec2 local = frag - center;
  float sdf = roundedBoxSdf(local, halfSize, radius);

  // Strictly ascending smoothstep bounds (edge0 < edge1): 1.0 at the rim,
  // fading to 0.0 once we are uRimWidth pixels inside the glass.
  // Small controls (circular buttons): never let the rim band swallow most of the glass, otherwise the whole
  // button reads as a heavy grey bevel.
  float rimWidth = max(min(uRimWidth, minHalf * 0.4), 0.0001);
  float edgeFactor = 1.0 - smoothstep(0.0, rimWidth, -sdf);

  // Outward normal from the SDF gradient (central differences, 1 physical px).
  vec2 dx = vec2(1.0, 0.0);
  vec2 dy = vec2(0.0, 1.0);
  vec2 grad = vec2(
    roundedBoxSdf(local + dx, halfSize, radius) - roundedBoxSdf(local - dx, halfSize, radius),
    roundedBoxSdf(local + dy, halfSize, radius) - roundedBoxSdf(local - dy, halfSize, radius)
  );
  float gradLen = length(grad);
  vec2 normal = gradLen > 0.00001 ? grad / gradLen : vec2(0.0);

  // Convex lens: a circular bevel profile; displacement grows steeply towards
  // the rim and pulls the sample inward along the normal (magnifying edge).
  float e = clamp(edgeFactor, 0.0, 1.0);
  float bevel = 1.0 - sqrt(max(0.0, 1.0 - e * e));
  vec2 disp = normal * (uRefractionStrength * minHalf * bevel);
  float ca = uChromaticAberration;
  vec4 bgG = sampleBackdrop(frag - disp);
  float bgR = sampleBackdrop(frag - disp * (1.0 + ca)).r;
  float bgB = sampleBackdrop(frag - disp * (1.0 - ca)).b;
  vec3 rgb = vec3(bgR, bgG.g, bgB);
  // Un-premultiply for colour grading; the backdrop is normally opaque.
  float bgA = max(bgG.a, 0.0001);
  rgb = rgb / bgA;

  // Luminance-preserving saturation + brightness.
  float luma = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
  rgb = mix(vec3(luma), rgb, uSaturation) * uBrightness;

  // Tint veil.
  rgb = mix(rgb, uTintColor.rgb, uTintColor.a);

  // Crisp ~1.25 dp Fresnel specular rim + soft inner glow.
  vec2 toLight = normalize(vec2(-cos(uSpecularAngle), sin(uSpecularAngle)));
  float facing = dot(normal, toLight);
  float boost = 1.0 + 0.8 * clamp(uPressBoost, 0.0, 1.0);
  float rimLine = 1.0 - smoothstep(0.0, 1.25 * uDpr, -sdf);
  float glow = pow(e, 3.0);
  float key = max(facing, 0.0);
  float bounce = max(-facing, 0.0) * mix(0.45, 0.32, uIsDark);
  float light = (0.18 + 0.82 * key + bounce);
  float highlight = (rimLine * 0.9 + glow * mix(0.12, 0.08, uIsDark)) * light * uRimHighlightAlpha * boost;
  highlight = clamp(highlight, 0.0, 1.0);
  rgb = mix(rgb, vec3(1.0), highlight);

  // Whisper-thin inner depth just inside the rim.
  float shade = e * (1.0 - e) * mix(0.05, 0.08, uIsDark);
  rgb *= (1.0 - shade);

  // Anti-aliased coverage, premultiplied output.
  float coverage = clamp(0.5 - sdf, 0.0, 1.0);
  rgb = clamp(rgb, vec3(0.0), vec3(1.0));
  fragColor = vec4(rgb * coverage, coverage);
}
