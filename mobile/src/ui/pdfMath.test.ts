import { describe, expect, it } from "vitest";
import { MAX_PIXELS, clampZoom, pageAt, pixelRatio, turned } from "./pdfMath";

describe("PDF pages", () => {
  it("finds the page at a height", () => {
    const at = (y: number) => pageAt([1, 2, 1], 100, 10, y);
    expect([0, 119, 120, 329, 330, 9999].map(at)).toEqual([1, 1, 2, 2, 3, 3]);
  });
  it("stays on the spot when the phone turns", () => {
    const ratios = Array<number>(600).fill(1.4);
    const top = (width: number, page: number) => page * 8 + (page - 1) * 1.4 * width;
    expect(turned(ratios, 374, 828, 8, top(374, 300) + 100)).toBeCloseTo(top(828, 300) + (100 * 828) / 374, 5);
    expect(turned(ratios, 374, 828, 8, 0)).toBe(0);
  });
  it("caps zoom and canvas size", () => {
    expect([0.2, 2, 50].map(clampZoom)).toEqual([1, 2, 5]);
    expect(pixelRatio(390, 550, 3)).toBe(3);
    const r = pixelRatio(1950, 2750, 3);
    expect(1950 * r * 2750 * r).toBeCloseTo(MAX_PIXELS, -1);
  });
});
