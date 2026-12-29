import { describe, expect, it } from "vitest";
import { limitTone, resetLabel, span, windowName } from "./usage";

describe("usage", () => {
  it("tones limits by what is left", () => {
    expect(limitTone(0)).toBe("bad");
    expect(limitTone(34)).toBe("low");
    expect(limitTone(66)).toBeNull();
  });
  it("labels resets by how far away they are", () => {
    const now = new Date(2026, 11, 10, 9, 0).getTime();
    expect(resetLabel(null, now)).toBe("");
    expect(resetLabel(now + 2 * 3600_000, now)).toMatch(/11.00/);
    expect(resetLabel(now + 3 * 86400_000, now)).not.toMatch(/:/);
  });
  it("shortens stretches of time", () => {
    expect([0, 24 * 60_000, 144 * 60_000, 120 * 60_000, 76 * 3600_000].map(span)).toEqual(["1m", "24m", "2h 24m", "2h", "3d 4h"]);
  });
  it("names windows", () => {
    expect(windowName({ kind: "five_hour", label: "5-hour limit", left: 1, resetsAt: null, runsOutAt: null })).toBe("5h");
    expect(windowName({ kind: "seven_day", label: "Weekly limit", left: 1, resetsAt: null, runsOutAt: null })).toBe("Week");
  });
});
