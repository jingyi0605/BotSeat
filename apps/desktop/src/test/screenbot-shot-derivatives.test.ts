import { describe, expect, it } from "vitest";
import { applyGlassFilter, dataUrlToBlob } from "../surfaces/screenbot/shot-derivatives";

const solid = (width: number, height: number, rgb: [number, number, number]) => {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let index = 0; index < data.length; index += 4) {
    data[index] = rgb[0];
    data[index + 1] = rgb[1];
    data[index + 2] = rgb[2];
    data[index + 3] = 255;
  }
  return data;
};

describe("ScreenBot glass texture filter", () => {
  it("keeps a uniform grey unchanged (blur and saturation are both no-ops on grey)", () => {
    const data = solid(12, 8, [128, 128, 128]);
    applyGlassFilter(data, 12, 8);
    for (let index = 0; index < data.length; index += 4) {
      expect(Math.abs(data[index]! - 128)).toBeLessThanOrEqual(1);
      expect(Math.abs(data[index + 1]! - 128)).toBeLessThanOrEqual(1);
      expect(Math.abs(data[index + 2]! - 128)).toBeLessThanOrEqual(1);
      expect(data[index + 3]).toBe(255);
    }
  });

  it("blurs a hard black/white edge into a gradient with clamped borders", () => {
    const width = 20;
    const height = 4;
    const data = solid(width, height, [0, 0, 0]);
    for (let y = 0; y < height; y += 1) {
      for (let x = width / 2; x < width; x += 1) data.fill(255, (y * width + x) * 4, (y * width + x) * 4 + 3);
    }
    applyGlassFilter(data, width, height, 2.2, 1);
    const at = (x: number) => data[(1 * width + x) * 4]!;
    expect(at(0)).toBe(0);
    expect(at(width - 1)).toBe(255);
    expect(at(9)).toBeGreaterThan(60);
    expect(at(9)).toBeLessThan(128);
    expect(at(10)).toBeGreaterThan(128);
    expect(at(10)).toBeLessThan(200);
    for (let x = 1; x < width; x += 1) expect(at(x)).toBeGreaterThanOrEqual(at(x - 1));
  });

  it("boosts saturation like CSS saturate(1.7)", () => {
    const data = solid(4, 4, [150, 100, 100]);
    applyGlassFilter(data, 4, 4, 2.2, 1.7);
    // L = 0.213R + 0.715G + 0.072B = 110.65; each channel becomes L + 1.7 * (C - L).
    expect(data[0]).toBe(178);
    expect(data[1]).toBe(93);
    expect(data[2]).toBe(93);
  });
});

// jsdom's Blob has no arrayBuffer()/text(); FileReader works everywhere.
const readBytes = (blob: Blob) =>
  new Promise<Uint8Array>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(new Uint8Array(reader.result as ArrayBuffer));
    reader.onerror = () => reject(reader.error);
    reader.readAsArrayBuffer(blob);
  });

describe("dataUrlToBlob", () => {
  it("decodes base64 data URLs without fetch", async () => {
    const blob = dataUrlToBlob(`data:image/jpeg;base64,${btoa("\u00ff\u00d8hello")}`);
    expect(blob.type).toBe("image/jpeg");
    const bytes = await readBytes(blob);
    expect([...bytes]).toEqual([0xff, 0xd8, ...[..."hello"].map((c) => c.charCodeAt(0))]);
  });

  it("decodes percent-encoded data URLs", async () => {
    const blob = dataUrlToBlob("data:text/plain,a%20b");
    expect(blob.type).toBe("text/plain");
    expect(new TextDecoder().decode(await readBytes(blob))).toBe("a b");
  });
});
