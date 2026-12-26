/**
 * Small images derived from a ScreenBot screenshot: a blurred, saturated "glass" texture the
 * card and goo sample from, and a compact JPEG thumbnail. Built with `createImageBitmap` and
 * `OffscreenCanvas` so the same code runs inside a worker, off the animation's main thread.
 *
 * The glass look is applied to pixels directly: WebKit has no `filter` on `OffscreenCanvas`.
 */

export const THUMB_PIXELS = 312;
/** Gaussian blur radius (CSS `blur(2.2px)`) applied to the glass texture. */
export const GLASS_BLUR = 2.2;
/** CSS `saturate(1.7)` applied to the glass texture after blurring. */
export const GLASS_SATURATE = 1.7;

export interface ShotDerivativeBlobs {
  texture: Blob | null;
  thumb: Blob | null;
}

export const canDeriveShot = () =>
  typeof createImageBitmap === "function" && typeof OffscreenCanvas === "function";

/** Decodes a base64 `data:` URL without `fetch`, which the app's CSP does not allow for data:. */
export function dataUrlToBlob(dataUrl: string): Blob {
  const comma = dataUrl.indexOf(",");
  const header = dataUrl.slice(5, comma);
  const type = header.split(";")[0] || "application/octet-stream";
  const body = dataUrl.slice(comma + 1);
  if (!header.endsWith(";base64")) return new Blob([decodeURIComponent(body)], { type });
  const binary = atob(body);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return new Blob([bytes], { type });
}

function gaussianKernel(sigma: number): Float32Array {
  const radius = Math.max(1, Math.ceil(sigma * 3));
  const kernel = new Float32Array(radius * 2 + 1);
  let sum = 0;
  for (let offset = -radius; offset <= radius; offset += 1) {
    const weight = Math.exp(-(offset * offset) / (2 * sigma * sigma));
    kernel[offset + radius] = weight;
    sum += weight;
  }
  for (let index = 0; index < kernel.length; index += 1) kernel[index]! /= sum;
  return kernel;
}

/**
 * Applies CSS `blur(blur px) saturate(saturate)` to opaque RGBA pixels in place. Edges sample
 * the nearest pixel, like drawing the source slightly larger than the canvas.
 */
export function applyGlassFilter(
  data: Uint8ClampedArray,
  width: number,
  height: number,
  blur = GLASS_BLUR,
  saturate = GLASS_SATURATE,
): void {
  if (width <= 0 || height <= 0) return;
  const kernel = gaussianKernel(blur);
  const radius = (kernel.length - 1) / 2;
  const scratch = new Float32Array(width * height * 4);

  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      let r = 0;
      let g = 0;
      let b = 0;
      for (let k = -radius; k <= radius; k += 1) {
        const sx = Math.min(width - 1, Math.max(0, x + k));
        const source = (y * width + sx) * 4;
        const weight = kernel[k + radius]!;
        r += data[source]! * weight;
        g += data[source + 1]! * weight;
        b += data[source + 2]! * weight;
      }
      const target = (y * width + x) * 4;
      scratch[target] = r;
      scratch[target + 1] = g;
      scratch[target + 2] = b;
    }
  }

  // Filter Effects saturate matrix, applied after the vertical blur pass.
  const s = saturate;
  const m = [
    0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s,
    0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s,
    0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s,
  ] as const;
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      let r = 0;
      let g = 0;
      let b = 0;
      for (let k = -radius; k <= radius; k += 1) {
        const sy = Math.min(height - 1, Math.max(0, y + k));
        const source = (sy * width + x) * 4;
        const weight = kernel[k + radius]!;
        r += scratch[source]! * weight;
        g += scratch[source + 1]! * weight;
        b += scratch[source + 2]! * weight;
      }
      const target = (y * width + x) * 4;
      data[target] = m[0] * r + m[1] * g + m[2] * b;
      data[target + 1] = m[3] * r + m[4] * g + m[5] * b;
      data[target + 2] = m[6] * r + m[7] * g + m[8] * b;
      data[target + 3] = 255;
    }
  }
}

/** Builds the glass texture (PNG) and thumbnail (JPEG) for a screenshot `data:` URL. */
export async function deriveShot(dataUrl: string, pixelWidth: number): Promise<ShotDerivativeBlobs> {
  // Decode the full-size JPEG once (into thumbnail size); the even smaller, blurred texture is
  // scaled from that bitmap instead of decoding the screenshot a second time.
  const glassWidth = Math.max(8, Math.round(pixelWidth / 18));
  const small = await createImageBitmap(dataUrlToBlob(dataUrl), {
    resizeWidth: Math.max(THUMB_PIXELS, glassWidth),
    resizeQuality: "high",
  });
  let tiny: ImageBitmap;
  try {
    tiny = await createImageBitmap(small, { resizeWidth: glassWidth, resizeQuality: "medium" });
  } catch (error) {
    small.close();
    throw error;
  }
  try {
    const glass = new OffscreenCanvas(tiny.width, tiny.height);
    const glassContext = glass.getContext("2d");
    let texture: Blob | null = null;
    if (glassContext) {
      glassContext.drawImage(tiny, -6, -6, glass.width + 12, glass.height + 12);
      const pixels = glassContext.getImageData(0, 0, glass.width, glass.height);
      applyGlassFilter(pixels.data, glass.width, glass.height);
      glassContext.putImageData(pixels, 0, 0);
      texture = await glass.convertToBlob({ type: "image/png" });
    }
    const thumbWidth = Math.min(THUMB_PIXELS, small.width);
    const thumbHeight = Math.max(1, Math.round((small.height * thumbWidth) / small.width));
    const thumbCanvas = new OffscreenCanvas(thumbWidth, thumbHeight);
    const thumbContext = thumbCanvas.getContext("2d");
    let thumb: Blob | null = null;
    if (thumbContext) {
      thumbContext.drawImage(small, 0, 0, thumbWidth, thumbHeight);
      thumb = await thumbCanvas.convertToBlob({ type: "image/jpeg", quality: 0.92 });
    }
    return { texture, thumb };
  } finally {
    tiny.close();
    small.close();
  }
}
