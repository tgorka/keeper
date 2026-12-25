/** A page's pictures (KB/AD-6, K1-REQ-06): small enough, named by content, kept while offline. */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { FakeDrive, TARGET } from "./fake-drive";
import { MemoryDisk } from "./memory-store";
import { pageFiles } from "./page-files";
import {
  PICTURE_MAX_SIDE,
  type PicturesOf,
  type PictureTools,
  pagePictures,
  pictureFile,
  pictureName,
  storedPicture,
} from "./pictures";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const blobOf = (bytes: number, type: string) => new Blob([new Uint8Array(bytes).fill(7)], { type });
const tools = (
  size: { width: number; height: number; transparent: boolean },
  encoded: (to: { width: number; type: string; quality: number }) => Blob,
): PictureTools & { asked: { width: number; height: number; type: string }[] } => {
  const asked: { width: number; height: number; type: string }[] = [];
  return {
    asked,
    size: async () => size,
    encode: async (_blob, to) => {
      asked.push(to);
      return encoded(to);
    },
  };
};

let drive: FakeDrive;
let disk: MemoryDisk;
let lies = "wiki/notebooks/Work";
const pictures = (page = "page", over: Partial<PicturesOf> = {}) =>
  pagePictures({
    target: TARGET,
    files: pageFiles(drive.client, TARGET, drive.reads),
    store: disk,
    owners: () => [page],
    tools: tools({ width: 10, height: 10, transparent: false }, ({ type }) => blobOf(9, type)),
    folder: async () => ({ drive: "main", path: lies }),
    ...over,
  });

beforeEach(() => {
  drive = new FakeDrive();
  disk = new MemoryDisk();
  lies = "wiki/notebooks/Work";
  for (const folder of ["wiki", "wiki/notebooks", "wiki/notebooks/Work"]) drive.folders.add(folder);
  let n = 0;
  URL.createObjectURL = () => {
    n += 1;
    return `blob:${n}`;
  };
  URL.revokeObjectURL = () => {};
});

describe("a stored picture", () => {
  it("keeps a small one as it came", async () => {
    const small = blobOf(100, "image/png");
    const own = tools({ width: 800, height: 600, transparent: true }, () => blobOf(1, "image/png"));
    expect(await storedPicture(small, own)).toBe(small);
  });

  it("scales a photo to 2400 on its long side, and keeps a see-through drawing a PNG", async () => {
    const photo = tools({ width: 6000, height: 4000, transparent: false }, ({ type }) =>
      blobOf(9, type),
    );
    expect((await storedPicture(blobOf(9, "image/jpeg"), photo)).type).toBe("image/webp");
    expect(photo.asked[0]).toMatchObject({ width: PICTURE_MAX_SIDE, height: 1600 });
    const drawing = tools({ width: 3000, height: 3000, transparent: true }, ({ type }) =>
      blobOf(9, type),
    );
    expect((await storedPicture(blobOf(9, "image/png"), drawing)).type).toBe("image/png");
  });

  it("takes JPEG where the webview writes no WebP, and shrinks what is still too large", async () => {
    const own = tools({ width: 2400, height: 2400, transparent: false }, ({ type, width }) =>
      type === "image/webp" ? blobOf(9, "image/png") : blobOf(width > 1700 ? 4_000_000 : 9, type),
    );
    const made = await storedPicture(blobOf(2_000_000, "image/jpeg"), own);
    expect(made.type).toBe("image/jpeg");
    expect(made.size).toBe(9);
  });

  it("says when a file is no picture", async () => {
    const broken: PictureTools = {
      size: async () => {
        throw new Error("undecodable");
      },
      encode: async () => blobOf(1, "image/png"),
    };
    await expect(storedPicture(blobOf(9, "text/plain"), broken)).rejects.toThrow(
      "Couldn’t open this picture.",
    );
  });

  it("names nothing outside assets", () => {
    expect(pictureFile("assets/a.png")).toBe("a.png");
    for (const no of [
      "a.png",
      "assets/../a.png",
      "assets/..",
      "/assets/a.png",
      "https://x/a.png",
    ]) {
      expect(pictureFile(no), no).toBeNull();
    }
  });
});

describe("a page's pictures", () => {
  it("stores one picture once, beside the page, by its content", async () => {
    const own = pictures();
    const file = blobOf(50, "image/png");
    const src = await own.add(file);
    expect(src).toBe(`assets/${await pictureName(file)}`);
    expect(await own.url(src)).toMatch(/^blob:/);
    expect(await own.send()).toBe(true);
    expect(await own.add(file)).toBe(src);
    await own.send();
    expect([...drive.files.values()].map((one) => one.path)).toEqual([
      `wiki/notebooks/Work/${src}`,
    ]);
    expect(disk.picturesKept.size).toBe(0);
    // Somebody else's window shows it from its own copy.
    expect(await pictures("other").url(src)).toContain("keeper-hq-file");
    expect(await pictures("other").url("assets/none.png")).toBeNull();
  });

  it("gives the file itself for a copy: from the drive, from what waits, or nothing", async () => {
    const own = pictures();
    const src = await own.add(blobOf(50, "image/png"));
    await own.send();
    const read = await pictures("other").blob(src);
    expect(read).toMatchObject({ type: "image/png" });
    expect(read?.size).toBeGreaterThan(0);
    drive.offline = true;
    const waiting = await own.add(blobOf(60, "image/webp"));
    expect(await own.blob(waiting)).toMatchObject({ size: 60, type: "image/webp" });
    expect(await own.blob("assets/none.png")).toBeNull();
    expect(await own.blob("https://x/a.png")).toBeNull();
  });

  it("keeps one added offline, shows it after a restart, and sends it later", async () => {
    drive.offline = true;
    const src = await pictures().add(blobOf(50, "image/png"));
    expect(drive.files.size).toBe(0);
    const again = pictures();
    expect(await again.url(src)).toMatch(/^blob:/);
    expect(await again.send()).toBe(false);
    drive.back();
    expect(await again.send()).toBe(true);
    expect(drive.files.size).toBe(1);
    expect(disk.picturesKept.size).toBe(0);
  });

  it.each([
    "waiting",
    "copy",
  ] as const)("is not named where neither this device nor the drive has it (%s)", async (kind) => {
    disk.broken = true;
    const files = pageFiles(drive.client, TARGET, drive.reads);
    const put = async () =>
      ({ kind, entryId: "", contentId: null, queued: true, proposed: false }) as const;
    const own = pictures("page", { files: { ...files, put } });
    await expect(own.add(blobOf(50, "image/png"))).rejects.toThrow("Couldn’t keep this picture.");
  });

  it("is named without a place on this device once the drive has its bytes", async () => {
    disk.broken = true;
    const own = pictures();
    const src = await own.add(blobOf(50, "image/png"));
    disk.broken = false;
    expect(await own.send()).toBe(true);
    expect(await pictures("other").url(src)).toContain("keeper-hq-file");
  });

  it("goes where the page lies when it arrives, though that changed on the way", async () => {
    for (const at of ["Work/assets", "Other"]) drive.folders.add(`wiki/notebooks/${at}`);
    const own = pictures();
    const src = await own.add(blobOf(50, "image/png"));
    const letGo = drive.hold("files.ls");
    const sent = own.send();
    await new Promise((resolve) => setTimeout(resolve, 0));
    lies = "wiki/notebooks/Other";
    letGo();
    expect(await sent).toBe(true);
    expect([...drive.files.values()].map(({ path }) => path)).toContain(
      `wiki/notebooks/Other/${src}`,
    );
    expect(disk.picturesKept.size).toBe(0);
  });

  it("keeps the bytes while nobody can say where the page lies now", async () => {
    let known = true;
    const folder = async (now?: boolean) => {
      if (now === true && !known) throw new Error("not reached");
      return { drive: "main", path: lies };
    };
    const own = pictures("page", { folder });
    await own.add(blobOf(50, "image/png"));
    known = false;
    expect(await own.send()).toBe(false);
    expect(disk.picturesKept.size).toBe(1);
  });

  it("calls nothing done that it could not read, and shows the drive's own meanwhile", async () => {
    const own = pictures();
    const src = await own.add(blobOf(50, "image/png"));
    await own.send();
    const read = vi.spyOn(disk, "pictures").mockRejectedValue(new Error("the disk is broken"));
    expect(await own.send()).toBe(false);
    expect(await pictures("other").url(src)).toContain("keeper-hq-file");
    read.mockRestore();
    expect(await own.send()).toBe(true);
  });
});
