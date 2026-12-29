import { describe, expect, it } from "vitest";
import { parseRoute } from "../routes";
import { codeTarget, fileRoute, fileTarget, fixDestinations, isPdf } from "./fileLinks";

describe("file links", () => {
  const at = (href: string) => fileTarget(href, "/d/a.md");
  it("resolves like the desktop's viewer", () => {
    for (const web of ["https://a.dev/x.pdf", "mailto:a@b.c", "#top", "//a.dev/x.pdf", "winfer://thread/1"]) expect(at(web)).toBeNull();
    expect(at("b%20c.pdf#page=2")).toBe("/d/b c.pdf");
    expect(at("../out/x.pdf")).toBe("/out/x.pdf");
    expect(at("src/x.rs:12")).toBe("/d/src/x.rs");
    expect(at("Makefile:12")).toBe("/d/Makefile");
    expect(at("/e/x.rs#L3-L9")).toBe("/e/x.rs");
    expect(at("file:///e/x.pdf")).toBe("/e/x.pdf");
    expect(at("file:///C:/a/b.pdf")).toBe("C:/a/b.pdf");
    expect(at("C:\\a\\b.pdf")).toBe("C:\\a\\b.pdf");
    expect(at("~/x.pdf")).toBe("~/x.pdf");
  });
  it("needs a folder for relative links", () => {
    expect(fileTarget("x.pdf", null)).toBeNull();
    expect(fileTarget("/x.pdf", null)).toBe("/x.pdf");
  });
  it("links PDFs named in inline code only", () => {
    const code = (t: string) => codeTarget(t, "/d/_");
    expect(code("out/report.pdf")).toBe("/d/out/report.pdf");
    expect(code("/My Files/a.PDF")).toBe("/My Files/a.PDF");
    for (const no of ["*.pdf", ".pdf", "open report.pdf", "src/main.rs", "https://a.dev/x.pdf", "a.pdf\n"]) expect(code(no)).toBeNull();
    expect(isPdf("/a/.pdf")).toBe(false);
  });
  it("lets destinations hold spaces", () => {
    expect(fixDestinations("[a](/My Files (X)/a.pdf) and [b](b.pdf)")).toBe("[a](</My Files (X)/a.pdf>) and [b](b.pdf)");
    expect(fixDestinations('[a](a.pdf "The title")')).toBe('[a](a.pdf "The title")');
    expect(fixDestinations("```\n[a](a b.pdf)\n```")).toBe("```\n[a](a b.pdf)\n```");
  });
  it("round-trips through the route", () => {
    const path = "/a b/50% (x)/r#1.pdf";
    expect(parseRoute(`#${fileRoute("m:w", path)}`)).toEqual({ name: "files", workspaceId: "m:w", path });
  });
});
