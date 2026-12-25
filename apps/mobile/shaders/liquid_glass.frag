#version 460 core

// BotSeat Liquid Glass rim refraction + Fresnel specular shader.
//
// Contract: specs/014 design.md §3.2.2 and docs/screen-and-ffi-contract.md §3.1.
// All geometry uniforms are expressed in PHYSICAL pixels. The shader is painted
// as an overlay over a live-blurred backdrop (CustomPaint coordinates are
// logical, so the fragment coordinate is multiplied by uDpr). When a backdrop
// snapshot is bound to uBackgroundTex the rim band refracts it along the edge
// normal; with the transparent 1x1 placeholder the shader contributes only the
// rim shading and specular highlight.

#include <flutter/runtime_effect.glsl>

precision mediump float;

uniform vec2 uSize;                 // physical size (logicalSize * uDpr)
uniform float uDpr;                 // device pixel ratio
uniform float uRadius;              // physical corner radius
uniform float uRimWidth;            // physical refraction rim band (> 0)
uniform float uRefractionStrength;  // 0.018 light / 0.024 dark
uniform float uChromaticAberration; // 0.0020 light / 0.0028 dark
uniform float uSpecularAngle;       // radians, -0.7854 = light from top-left
uniform float uRimHighlightAlpha;   // 0.88 light / 0.26 dark
uniform vec4 uTintColor;            // straight (non-premultiplied) tint
uniform float uIsDark;              // 0.0 light / 1.0 dark
uniform float uPressBoost;          // 0.0 .. 1.0 transient press highlight
uniform sampler2D uBackgroundTex;   // blurred backdrop snapshot or placeholder

out vec4 fragColor;

// Signed distance to a rounded box centred at the origin (negative inside).
float roundedBoxSdf(vec2 p, vec2 halfSize, float r) {
  vec2 q = abs(p) - halfSize + vec2(r);
  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

vec4 sampleBackdrop(vec2 uv) {
  return texture(uBackgroundTex, clamp(uv, vec2(0.0), vec2(1.0)));
}

void main() {
  vec2 p = FlutterFragCoord().xy * uDpr;
  vec2 halfSize = uSize * 0.5;
  float radius = min(uRadius, min(halfSize.x, halfSize.y));
  vec2 local = p - halfSize;
  float sdf = roundedBoxSdf(local, halfSize, radius);

  // Coverage mask instead of an early return (impellerc warns about
  // multiple returns alongside samplers). 1.0 inside, 0.0 outside.
  float inside = 1.0 - step(0.0, sdf);

  // Strictly ascending smoothstep bounds (edge0 < edge1): 1.0 at the rim,
  // fading to 0.0 once we are uRimWidth pixels inside the glass.
  float rimWidth = max(uRimWidth, 0.0001);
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

  // Rim refraction: bend the backdrop inward along the normal, with a very
  // restrained per-channel split so the edge never turns into a rainbow.
  vec2 uv = p / max(uSize, vec2(1.0));
  float bend = edgeFactor * edgeFactor;
  vec2 refracted = uv - normal * bend * uRefractionStrength;
  vec2 split = normal * edgeFactor * uChromaticAberration;
  vec4 bgG = sampleBackdrop(refracted);
  float bgR = sampleBackdrop(refracted + split).r;
  float bgB = sampleBackdrop(refracted - split).b;
  vec4 color = vec4(bgR, bgG.g, bgB, bgG.a);

  // Tint the refraction band slightly so the lens edge reads as material.
  float tintEdge = clamp(uTintColor.a * edgeFactor * mix(0.30, 0.22, uIsDark), 0.0, 1.0);
  color.rgb = color.rgb * (1.0 - tintEdge) + uTintColor.rgb * tintEdge;
  color.a = color.a * (1.0 - tintEdge) + tintEdge;

  // Fresnel specular rim: strongest on the edge facing the light source,
  // softer ambient reflection on the opposite edge.
  vec2 toLight = vec2(-cos(uSpecularAngle), sin(uSpecularAngle));
  float facing = dot(normal, normalize(toLight));
  float fresnel = pow(edgeFactor, 1.6);
  float boost = 1.0 + 0.8 * clamp(uPressBoost, 0.0, 1.0);
  float keyLight = fresnel * (0.35 + 0.65 * max(facing, 0.0)) * uRimHighlightAlpha * boost;
  float bounce = fresnel * max(-facing, 0.0) * uRimHighlightAlpha * mix(0.45, 0.35, uIsDark);
  float highlight = clamp(keyLight + bounce, 0.0, 1.0);
  color.rgb = color.rgb * (1.0 - highlight) + vec3(highlight);
  color.a = color.a * (1.0 - highlight) + highlight;

  // Thin inner shade just inside the rim adds lens thickness in light mode.
  float shade = edgeFactor * (1.0 - edgeFactor) * mix(0.10, 0.04, uIsDark);
  color.rgb *= (1.0 - shade);

  // Output must be premultiplied; the composition above keeps rgb <= a only
  // when the backdrop was premultiplied, so clamp defensively.
  color.rgb = min(color.rgb, vec3(color.a));
  fragColor = color * inside;
}
