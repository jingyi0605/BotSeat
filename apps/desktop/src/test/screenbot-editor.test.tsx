import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  clampCropRect,
  DEFAULT_MOSAIC_BLOCK_RATIO,
  DEFAULT_MOSAIC_BRUSH_RATIO,
  DEFAULT_STROKE_RATIO,
  EMPTY_EDIT_STATE,
  exportEditedScreenshot,
  hasEffectiveEdits,
  isFullImageCrop,
  normalizeRectFromPoints,
  renderAnnotatedScene,
} from "../surfaces/screenbot/image-editor-engine";
import { ScreenBotOverlay } from "../surfaces/screenbot/ScreenBotOverlay";

function makeMockCtx() {
  return {
    clearRect: vi.fn(),
    drawImage: vi.fn(),
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    arc: vi.fn(),
    rect: vi.fn(),
    roundRect: vi.fn(),
    ellipse: vi.fn(),
    stroke: vi.fn(),
    fill: vi.fn(),
    imageSmoothingEnabled: true,
    strokeStyle: "",
    fillStyle: "",
    lineWidth: 1,
    lineJoin: "round",
    lineCap: "round",
    shadowColor: "",
    shadowBlur: 0,
    globalCompositeOperation: "source-over",
  } as unknown as CanvasRenderingContext2D;
}

describe("ScreenBot image editor engine", () => {
  it("normalizes drag coordinates, clamps crop bounds, and detects effective edits", () => {
    const rect = normalizeRectFromPoints({ x: 0.8, y: 0.7 }, { x: 0.2, y: 0.1 });
    expect(rect.x).toBeCloseTo(0.2);
    expect(rect.y).toBeCloseTo(0.1);
    expect(rect.width).toBeCloseTo(0.6);
    expect(rect.height).toBeCloseTo(0.6);

    const clamped = clampCropRect({ x: 0.99, y: 0.99, width: 0.001, height: 0.001 });
    expect(clamped.width).toBeGreaterThanOrEqual(0.02);
    expect(clamped.height).toBeGreaterThanOrEqual(0.02);
    expect(clamped.x + clamped.width).toBeLessThanOrEqual(1.0001);
    expect(clamped.y + clamped.height).toBeLessThanOrEqual(1.0001);

    expect(isFullImageCrop(null)).toBe(true);
    expect(isFullImageCrop({ x: 0, y: 0, width: 1, height: 1 })).toBe(true);
    expect(isFullImageCrop(rect)).toBe(false);

    expect(hasEffectiveEdits(EMPTY_EDIT_STATE)).toBe(false);
    expect(hasEffectiveEdits({ crop: rect, annotations: [] })).toBe(true);
  });

  it("renders rectangle, ellipse, and mosaic annotations and exports cropped PNG", () => {
    const ctx = makeMockCtx();
    const origGetContext = HTMLCanvasElement.prototype.getContext;
    const origToDataURL = HTMLCanvasElement.prototype.toDataURL;

    HTMLCanvasElement.prototype.getContext = vi.fn(() => ctx) as unknown as typeof origGetContext;
    HTMLCanvasElement.prototype.toDataURL = vi.fn(() => "data:image/png;base64,iVBORw0KGgo=");

    try {
      const source = document.createElement("img");
      Object.defineProperty(source, "naturalWidth", { value: 2000, configurable: true });
      Object.defineProperty(source, "naturalHeight", { value: 1000, configurable: true });

      const annotations = [
        {
          kind: "mosaic" as const,
          points: [
            { x: 0.1, y: 0.2 },
            { x: 0.25, y: 0.2 },
          ],
          brushRatio: DEFAULT_MOSAIC_BRUSH_RATIO,
          blockRatio: DEFAULT_MOSAIC_BLOCK_RATIO,
        },
        {
          kind: "rect" as const,
          rect: { x: 0.3, y: 0.3, width: 0.2, height: 0.2 },
          color: "#ff3b30",
          strokeRatio: DEFAULT_STROKE_RATIO,
        },
        {
          kind: "ellipse" as const,
          rect: { x: 0.6, y: 0.4, width: 0.15, height: 0.2 },
          color: "#0a84ff",
          strokeRatio: DEFAULT_STROKE_RATIO,
        },
      ];

      renderAnnotatedScene(ctx, source, annotations, 2000, 1000);
      expect(ctx.roundRect).toHaveBeenCalledTimes(1);
      expect(ctx.ellipse).toHaveBeenCalledTimes(1);

      const exported = exportEditedScreenshot(source, {
        crop: { x: 0.1, y: 0.1, width: 0.5, height: 0.5 },
        annotations,
      });
      expect(exported.mimeType).toBe("image/png");
      expect(exported.base64).toBe("iVBORw0KGgo=");
      expect(exported.width).toBe(1000);
      expect(exported.height).toBe(500);
    } finally {
      HTMLCanvasElement.prototype.getContext = origGetContext;
      HTMLCanvasElement.prototype.toDataURL = origToDataURL;
    }
  });
});

describe("ScreenBotOverlay interactive crop & annotation editor", () => {
  it("opens full-screen editor from thumbnail, allows tool switching and returns cleanly", async () => {
    const onSend = vi.fn();

    render(
      <ScreenBotOverlay
        initialShot={{
          shotId: "shot-edit-1",
          accountEpoch: 1,
          previewDataUrl: "data:image/jpeg;base64,/9j/4AAQ",
          width: 1600,
          height: 1000,
          draft: "Check this region",
          selectedBotId: "bot-1",
          locale: "zh-CN",
          appearance: "dark",
          bots: [{ id: "bot-1", name: "雪兔", isPrimary: true }],
        }}
        onSend={onSend}
      />,
    );

    // Clicking the screenshot thumbnail opens the crop & annotation editor
    fireEvent.click(screen.getByRole("button", { name: "裁剪与标注" }));
    const editor = await screen.findByTestId("screenbot-image-editor");
    expect(editor).toBeInTheDocument();

    // All 4 tools (Crop, Rectangle, Circle, Mosaic) are available and selectable
    const editorScope = within(editor);
    fireEvent.click(editorScope.getByRole("button", { name: "矩形" }));
    expect(editor).toHaveAttribute("data-tool", "rect");

    fireEvent.click(editorScope.getByRole("button", { name: "圆圈" }));
    expect(editor).toHaveAttribute("data-tool", "ellipse");

    fireEvent.click(editorScope.getByRole("button", { name: "马赛克" }));
    expect(editor).toHaveAttribute("data-tool", "mosaic");

    fireEvent.click(editorScope.getByRole("button", { name: "裁剪" }));
    expect(editor).toHaveAttribute("data-tool", "crop");

    // Cancel returns to compose mode without altering the draft
    fireEvent.click(editorScope.getByRole("button", { name: "取消" }));
    await waitFor(() => {
      expect(screen.queryByTestId("screenbot-image-editor")).toBeNull();
    });
    expect(screen.getByDisplayValue("Check this region")).toBeInTheDocument();
  });
});
