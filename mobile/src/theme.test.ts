import { describe, expect, it } from "vitest";
import { resolveMode } from "./theme";

describe("resolveMode", () => {
  it("follows the setting, else the system", () => {
    expect(resolveMode("dark", true)).toBe("dark");
    expect(resolveMode("light", false)).toBe("light");
    expect(resolveMode("auto", true)).toBe("light");
    expect(resolveMode("auto", false)).toBe("dark");
  });
});
