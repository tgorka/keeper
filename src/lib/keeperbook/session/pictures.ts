/**
 * The pictures of a page (KB/AD-6): made small enough, named by their content, stored in `assets/`
 * beside the page and shown from this device's copy. One whose file is not known to be there waits beside
 * the page's journal and is shown from there: its bytes go only once the file of its name holds the same (K1-REQ-06).
 */
import { logFailure } from "@/lib/failure";
import { readOnlyFileUrl } from "@/lib/viewers/file-asset-url";
import { foldName } from "../page-naming";
import type { JournalPicture, JournalStore } from "./journal-store";
import { type DomainTarget, type PageFiles, PUT_MAX_BYTES, refusalOf } from "./page-files";

/** The longest side of a stored picture, in pixels. */
export const PICTURE_MAX_SIDE = 2400;
/** A picture no larger than this, in a format every browser shows, is stored as it came. */
const KEEP_BYTES = 1024 * 1024;
const KEEP = new Map([
  ["image/png", "png"],
  ["image/jpeg", "jpg"],
  ["image/webp", "webp"],
  ["image/gif", "gif"],
]);
export const PICTURE_FAILED_SENTENCE = "Couldn’t open this picture.";
export const PICTURE_NOT_KEPT_SENTENCE = "Couldn’t keep this picture.";

const logPicture = logFailure("keeperbook.picture");

/** What turns a picture into another size and format; a test gives its own. */
export interface PictureTools {
  size(blob: Blob): Promise<{ width: number; height: number; transparent: boolean }>;
  encode(
    blob: Blob,
    to: { width: number; height: number; type: string; quality: number },
  ): Promise<Blob>;
}

async function drawn(blob: Blob, width: number, height: number): Promise<HTMLCanvasElement> {
  const bitmap = await createImageBitmap(blob);
  try {
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext("2d");
    if (context === null) throw new Error("no canvas for this picture");
    context.imageSmoothingQuality = "high";
    context.drawImage(bitmap, 0, 0, width, height);
    return canvas;
  } finally {
    bitmap.close();
  }
}

const CANVAS_TOOLS: PictureTools = {
  async size(blob) {
    const bitmap = await createImageBitmap(blob);
    const { width, height } = bitmap;
    bitmap.close();
    let transparent = false;
    if (blob.type !== "image/jpeg") {
      // A small copy tells it: a see-through part of any size leaves a trace there.
      const small = (await drawn(blob, 64, 64)).getContext("2d")?.getImageData(0, 0, 64, 64).data;
      for (let at = 3; small !== undefined && at < small.length; at += 4) {
        if (small[at] < 250) {
          transparent = true;
          break;
        }
      }
    }
    return { width, height, transparent };
  },
  async encode(blob, { width, height, type, quality }) {
    const canvas = await drawn(blob, width, height);
    return new Promise((resolve, reject) =>
      canvas.toBlob(
        (made) => (made === null ? reject(new Error("not encoded")) : resolve(made)),
        type,
        quality,
      ),
    );
  },
};

/** `blob` as it is stored: at most {@link PICTURE_MAX_SIDE} a side, and small enough for one put. */
export async function storedPicture(blob: Blob, tools: PictureTools = CANVAS_TOOLS): Promise<Blob> {
  let size: Awaited<ReturnType<PictureTools["size"]>>;
  try {
    size = await tools.size(blob);
  } catch (error: unknown) {
    logPicture(error);
    throw new Error(PICTURE_FAILED_SENTENCE);
  }
  const longest = Math.max(size.width, size.height);
  if (longest <= PICTURE_MAX_SIDE && blob.size <= KEEP_BYTES && KEEP.has(blob.type)) return blob;
  let scale = Math.min(1, PICTURE_MAX_SIDE / longest);
  for (const quality of [0.86, 0.75, 0.6, 0.6, 0.6, 0.6]) {
    const to = {
      width: Math.max(1, Math.round(size.width * scale)),
      height: Math.max(1, Math.round(size.height * scale)),
      quality,
    };
    // A webview that cannot write WebP answers with a PNG, which a photo is too large for.
    let made = await tools.encode(blob, {
      ...to,
      type: size.transparent ? "image/png" : "image/webp",
    });
    if (!size.transparent && made.type !== "image/webp") {
      made = await tools.encode(blob, { ...to, type: "image/jpeg" });
    }
    if (made.size <= PUT_MAX_BYTES) return made;
    if (size.transparent || quality === 0.6) scale *= 0.7;
  }
  throw new Error(PICTURE_FAILED_SENTENCE);
}

/** The name of a stored picture: its content's digest, so one picture is stored once. */
export async function pictureName(blob: Blob): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", await blob.arrayBuffer());
  const hex = [...new Uint8Array(digest)]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("");
  return `${hex.slice(0, 20)}.${KEEP.get(blob.type) ?? "png"}`;
}

/** The file a picture's `src` names beside the page; `null` for anything but `assets/<name>`. */
export function pictureFile(src: string): string | null {
  const name = /^assets\/([^/\\?#]+)$/.exec(src)?.[1];
  return name === undefined || name === "." || name === ".." ? null : name;
}

export interface PagePictures {
  add(file: Blob): Promise<string>;
  url(src: string): Promise<string | null>;
  /** The stored file itself, from this device. */
  blob(src: string): Promise<Blob | null>;
  /** Sends what waits, and lets go what has arrived; whether it is known that nothing waits any more. */
  send(): Promise<boolean>;
  /** The page is thrown away: what waits of it goes nowhere. */
  forget(): Promise<void>;
  close(): void;
}

export interface PicturesOf {
  readonly target: DomainTarget;
  readonly files: PageFiles;
  readonly store: JournalStore;
  /** Under whose name the page's pictures wait: first where a new one goes, then where some may still be. */
  owners(): readonly string[];
  readonly tools?: PictureTools;
  /** The folder the page lies in; rejects while nobody knows it. `now`: as its drive says, not as it was last. */
  folder(now?: boolean): Promise<{ drive: string; path: string }>;
}

/** How often a page is followed that is moved while its picture is on the way. */
const MOVES = 3;
/** How long an answer that a picture is not there stands. */
const ABSENT_MS = 5_000;

export function pagePictures(of: PicturesOf): PagePictures {
  const { files, store, target } = of;
  const local = new Map<string, string>();
  const entries = new Map<string, string>();
  let listed: { at: number; done: Promise<void> } | null = null;
  let folder = "";
  let sending: Promise<boolean> = Promise.resolve(true);

  const assets = async (asked?: boolean) => {
    const { drive, path } = await of.folder(asked);
    const at = { drive, path: path === "" ? "assets" : `${path}/assets` };
    const now = `${at.drive}\n${at.path}`;
    if (now !== folder) {
      // The page lies in another folder: what stood beside it says nothing any more.
      folder = now;
      entries.clear();
      listed = null;
    }
    return at;
  };
  const list = async (): Promise<void> => {
    const at = await assets();
    if (listed === null || Date.now() - listed.at >= ABSENT_MS) {
      const done = files.list(at).then((found) => {
        for (const one of found ?? []) if (!one.dir) entries.set(one.name, one.id);
      });
      listed = { at: Date.now(), done };
    }
    return listed.done;
  };
  const waiting = async (): Promise<JournalPicture[]> => {
    const found = await Promise.all(of.owners().map((owner) => store.pictures(owner)));
    return found.flat();
  };
  /** What waits here of `src`; where this cannot be read, the drive may still have it. */
  const waitingBlob = async (src: string): Promise<Blob | undefined> => {
    const all = await waiting().catch((error: unknown): JournalPicture[] => {
      logPicture(error);
      return [];
    });
    return all.find((one) => one.src === src)?.blob;
  };
  const show = (src: string, blob: Blob): string => {
    const known = local.get(src);
    if (known !== undefined) return known;
    const url = URL.createObjectURL(blob);
    local.set(src, url);
    return url;
  };
  const holds = async (entryId: string, bytes: Uint8Array): Promise<boolean> => {
    await files.bring(entryId);
    const there = new Uint8Array(await files.bytes(entryId));
    return there.length === bytes.length && there.every((byte, at) => byte === bytes[at]);
  };
  /** Has the picture's file made in `at`; whether the file of its name holds these very bytes now. */
  const placeIn = async (
    at: { drive: string; path: string },
    name: string,
    bytes: Uint8Array,
  ): Promise<boolean> => {
    const beside = await files.list(at);
    const there = beside?.find((one) => !one.dir && foldName(one.name) === foldName(name));
    if (there !== undefined) {
      entries.set(name, there.id);
      return holds(there.id, bytes);
    }
    if (beside === null) await files.folder(at.drive, at.path);
    try {
      const put = await files.put({ drive: at.drive, path: `${at.path}/${name}` }, bytes);
      if (put.kind !== "saved") return false;
      entries.set(name, put.entryId);
      return put.revision !== null || (await holds(put.entryId, bytes));
    } catch (error: unknown) {
      // An earlier put of it waits in this device's queue, or its file came just now: the next look tells.
      if (refusalOf(error).kind === "exists") return false;
      throw error;
    }
  };
  /** Whether the bytes are proven to lie beside the page, where it lies once they are there. */
  const place = async (name: string, blob: Blob): Promise<boolean> => {
    const bytes = new Uint8Array(await blob.arrayBuffer());
    let at = await assets();
    for (let round = 0; round < MOVES; round += 1) {
      if (!(await placeIn(at, name, bytes))) return false;
      const lies = await assets(true);
      if (lies.drive === at.drive && lies.path === at.path) return true;
      at = lies;
    }
    return false;
  };
  const sendAll = async (): Promise<boolean> => {
    let all: readonly JournalPicture[];
    try {
      all = await waiting();
    } catch (error: unknown) {
      // Whether anything waits is not known, and that is not "nothing".
      logPicture(error);
      return false;
    }
    let left = 0;
    for (const { owner, src, blob } of all) {
      const name = pictureFile(src);
      if (name === null) continue;
      try {
        if (await place(name, blob)) await store.write({ picturesGone: [{ owner, src }] });
        else left += 1;
      } catch (error: unknown) {
        logPicture(refusalOf(error));
        return false;
      }
    }
    return left === 0;
  };

  return {
    async add(file) {
      const blob = await storedPicture(file, of.tools);
      const name = await pictureName(blob);
      const src = `assets/${name}`;
      // On this device first: the page names it from now on.
      try {
        await store.write({ pictures: [{ owner: of.owners()[0], src, blob }] });
      } catch (error: unknown) {
        logPicture(error);
        // Then proven on the drive, or the page does not name it.
        const there = await place(name, blob).catch((refused: unknown) => {
          logPicture(refusalOf(refused));
          return false;
        });
        if (!there) throw new Error(PICTURE_NOT_KEPT_SENTENCE);
      }
      show(src, blob);
      return src;
    },
    async url(src) {
      const name = pictureFile(src);
      if (name === null) return null;
      const here = local.get(src);
      if (here !== undefined) return here;
      try {
        const kept = await waitingBlob(src);
        if (kept !== undefined) return show(src, kept);
        await assets();
        if (!entries.has(name)) await list();
        const entry = entries.get(name);
        if (entry === undefined) return null;
        await files.bring(entry);
        return readOnlyFileUrl(target.domain, entry);
      } catch (error: unknown) {
        // Offline, or not here yet: the page shows that, and asks again.
        logPicture(error);
        return null;
      }
    },
    async blob(src) {
      const name = pictureFile(src);
      if (name === null) return null;
      try {
        const kept = await waitingBlob(src);
        if (kept !== undefined) return kept;
        await assets();
        if (!entries.has(name)) await list();
        const entry = entries.get(name);
        if (entry === undefined) return null;
        await files.bring(entry);
        const kind = name.slice(name.lastIndexOf(".") + 1);
        const type = [...KEEP].find(([, ending]) => ending === kind)?.[0] ?? "image/png";
        return new Blob([await files.bytes(entry)], { type });
      } catch (error: unknown) {
        logPicture(error);
        return null;
      }
    },
    send() {
      // One round after another: two at once would each make the file.
      sending = sending.then(sendAll, sendAll);
      return sending;
    },
    async forget() {
      const picturesGone = (await waiting()).map(({ owner, src }) => ({ owner, src }));
      if (picturesGone.length > 0) await store.write({ picturesGone });
    },
    close() {
      for (const url of local.values()) URL.revokeObjectURL(url);
      local.clear();
    },
  };
}
