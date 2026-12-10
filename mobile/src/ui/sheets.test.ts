import { describe, expect, it } from "vitest";
import { dragCloses, sheetReducer } from "./sheets";

describe("sheetReducer", () => {
  it("opens one at a time, stacks pushes, closes the top", () => {
    let s = sheetReducer<string>([], { t: "open", sheet: "model" });
    expect(s).toEqual(["model"]);
    s = sheetReducer(s, { t: "open", sheet: "mode" });
    expect(s).toEqual(["mode"]);
    s = sheetReducer(s, { t: "push", sheet: "bg" });
    expect(s).toEqual(["mode", "bg"]);
    expect(sheetReducer(s, { t: "push", sheet: "bg" })).toBe(s);
    s = sheetReducer(s, { t: "close" });
    expect(s).toEqual(["mode"]);
    expect(sheetReducer(["a", "b"], { t: "closeAll" })).toEqual([]);
    const empty: string[] = [];
    expect(sheetReducer(empty, { t: "close" })).toBe(empty);
  });
});

describe("dragCloses", () => {
  it("closes on a long or fast drag down only", () => {
    expect(dragCloses(-50, 100, 400)).toBe(false);
    expect(dragCloses(20, 400, 400)).toBe(false);
    expect(dragCloses(130, 600, 400)).toBe(true);
    expect(dragCloses(40, 40, 600)).toBe(true);
  });
});
