import { describe, expect, it } from "vitest";
import type { FileEntry } from "../protocol";
import { baseName, crumbs, entryMeta, fileIcon, formatDate, formatSize, joinPath, parentOf, relativeTo, sortEntries, visibleEntries } from "./filesKit";

const e = (name: string, dir = false, size = 0, modified?: number): FileEntry => ({ name, dir, size, modified });

describe("files browser helpers", () => {
  it("builds a clickable breadcrumb from the workspace's folder", () => {
    expect(crumbs("/code/app", "/code/app", "app")).toEqual([{ label: "app", path: "/code/app" }]);
    expect(crumbs("/code/app/src/ui/", "/code/app/", "My app")).toEqual([
      { label: "My app", path: "/code/app" },
      { label: "src", path: "/code/app/src" },
      { label: "ui", path: "/code/app/src/ui" },
    ]);
    expect(crumbs(String.raw`C:\code\lib\src`, String.raw`C:\code\lib`, "lib")).toEqual([
      { label: "lib", path: String.raw`C:\code\lib` },
      { label: "src", path: String.raw`C:\code\lib\src` },
    ]);
    // Outside the workspace (a worktree): from the top.
    expect(crumbs("/tmp/wt/a", "/code/app", "app").map((c) => c.path)).toEqual(["/", "/tmp", "/tmp/wt", "/tmp/wt/a"]);
  });

  it("handles POSIX and Windows paths", () => {
    expect(joinPath("/a/b", "c.md")).toBe("/a/b/c.md");
    expect(joinPath("/", "etc")).toBe("/etc");
    expect(joinPath(String.raw`C:\a`, "b")).toBe(String.raw`C:\a\b`);
    expect(parentOf("/a/b/c.md")).toBe("/a/b");
    expect(parentOf("/a")).toBe("/");
    expect(parentOf(String.raw`C:\a`)).toBe("C:\\");
    expect(baseName("/a/b/")).toBe("b");
    expect(relativeTo("/code/app/src/x.ts", "/code/app")).toBe("src/x.ts");
    expect(relativeTo("/code/apple/x", "/code/app")).toBe("/code/apple/x");
  });

  it("sorts with folders first", () => {
    const list = [e("b.txt", false, 10, 3), e("src", true, 0, 1), e("a10.txt", false, 300, 1), e("a2.txt", false, 300, 2), e("docs", true, 0, 5)];
    expect(sortEntries(list, "name").map((x) => x.name)).toEqual(["docs", "src", "a2.txt", "a10.txt", "b.txt"]);
    expect(sortEntries(list, "modified").map((x) => x.name)).toEqual(["docs", "src", "b.txt", "a2.txt", "a10.txt"]);
    expect(sortEntries(list, "size").map((x) => x.name)).toEqual(["docs", "src", "a2.txt", "a10.txt", "b.txt"]);
    // Older desktops send no change time: still sorted, by name.
    expect(sortEntries([e("z"), e("a")], "modified").map((x) => x.name)).toEqual(["a", "z"]);
  });

  it("filters by name and hides dotfiles unless asked", () => {
    const list = [e(".env"), e("README.md"), e(".github", true), e("readme.txt"), e("src", true)];
    expect(visibleEntries(list, {}).map((x) => x.name)).toEqual(["src", "README.md", "readme.txt"]);
    expect(visibleEntries(list, { hidden: true }).map((x) => x.name)).toEqual([".github", "src", ".env", "README.md", "readme.txt"]);
    expect(visibleEntries(list, { filter: " READ " }).map((x) => x.name)).toEqual(["README.md", "readme.txt"]);
    expect(visibleEntries(list, { filter: "env" })).toEqual([]);
    expect(visibleEntries(list, { filter: "env", hidden: true }).map((x) => x.name)).toEqual([".env"]);
  });

  it("picks icons, sizes and dates", () => {
    expect(fileIcon("a.PNG")).toBe("fileImage");
    expect(fileIcon("main.rs")).toBe("fileCode");
    expect(fileIcon("x.tar.gz")).toBe("fileArchive");
    expect(fileIcon("Makefile")).toBe("file");
    expect(fileIcon("src", true)).toBe("folder");
    expect(formatSize(512)).toBe("512 B");
    expect(formatSize(1536)).toBe("1.5 KB");
    expect(formatSize(5 * 1024 * 1024)).toBe("5.0 MB");
    expect(formatSize(3 * 1024 ** 3)).toBe("3.00 GB");
    const now = new Date(2026, 11, 6, 15, 0).getTime();
    expect(formatDate(new Date(2026, 11, 6, 9, 5).getTime(), now)).toBe("09:05");
    expect(formatDate(new Date(2026, 2, 3).getTime(), now)).toBe("Mar 3");
    expect(formatDate(new Date(2024, 2, 3).getTime(), now)).toBe("2024-03-03");
    expect(formatDate(null, now)).toBe("");
    expect(entryMeta(e("a", false, 2048, new Date(2026, 2, 3).getTime()), now)).toBe("2.0 KB · Mar 3");
    expect(entryMeta(e("d", true), now)).toBe("");
  });
});
