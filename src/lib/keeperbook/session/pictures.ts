/**
 * The pictures of a page (KB/AD-6): made small enough, named by their content, stored in `assets/`
 * beside the page and shown from this device's copy. One that cannot be sent yet waits in the drafts
 * and is shown from there.
 */
import { logFailure } from "@/lib/failure";
import { readOnlyFileUrl } from "@/lib/viewers/file-asset-url";
import type { DraftPicture, PageDrafts } from "./drafts";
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
  /** Sends what waits; whether nothing waits any more. */
  send(): Promise<boolean>;
  /** The page has another key now: a page made here got its entry. */
  rekey(page: string): Promise<void>;
  close(): void;
}

export interface PicturesOf {
  readonly target: DomainTarget;
  readonly files: PageFiles;
  readonly drafts: PageDrafts;
  readonly page: string;
  readonly tools?: PictureTools;
  /** The folder the page lies in; rejects while nobody knows it. */
  folder(): Promise<{ drive: string; path: string }>;
}

/** How long an answer that a picture is not there stands. */
const ABSENT_MS = 5_000;

export function pagePictures(of: PicturesOf): PagePictures {
  const { files, drafts, target } = of;
  let page = of.page;
  const local = new Map<string, string>();
  const entries = new Map<string, string>();
  let listed: { at: number; done: Promise<void> } | null = null;

  const assets = async () => {
    const { drive, path } = await of.folder();
    return { drive, path: path === "" ? "assets" : `${path}/assets` };
  };
  const list = (): Promise<void> => {
    if (listed !== null && Date.now() - listed.at < ABSENT_MS) return listed.done;
    const done = assets()
      .then((at) => files.list(at))
      .then((found) => {
        for (const one of found ?? []) if (!one.dir) entries.set(one.name, one.id);
      });
    listed = { at: Date.now(), done };
    return done;
  };
  const show = (src: string, blob: Blob): string => {
    const known = local.get(src);
    if (known !== undefined) return known;
    const url = URL.createObjectURL(blob);
    local.set(src, url);
    return url;
  };
  const store = async (name: string, blob: Blob): Promise<void> => {
    await list().catch(logPicture);
    if (entries.has(name)) return;
    const at = await assets();
    await files.folder(at.drive, at.path);
    const bytes = new Uint8Array(await blob.arrayBuffer());
    const put = await files.put({ drive: at.drive, path: `${at.path}/${name}` }, bytes);
    if (put.kind !== "copy") entries.set(name, put.entryId);
  };

  return {
    async add(file) {
      const blob = await storedPicture(file, of.tools);
      const name = await pictureName(blob);
      const src = `assets/${name}`;
      show(src, blob);
      // On this device first: the page names it from now on.
      const kept = await drafts.putPicture({ page, src, blob }).then(
        () => true,
        (error: unknown) => {
          logPicture(error);
          return false;
        },
      );
      const sent = store(name, blob).then(() =>
        kept ? drafts.removePicture(page, src) : undefined,
      );
      if (kept) sent.catch(logPicture);
      else await sent;
      return src;
    },
    async url(src) {
      const name = pictureFile(src);
      if (name === null) return null;
      const here = local.get(src);
      if (here !== undefined) return here;
      try {
        const waiting = (await drafts.pictures(page)).find((one) => one.src === src);
        if (waiting !== undefined) return show(src, waiting.blob);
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
        const waiting = (await drafts.pictures(page)).find((one) => one.src === src);
        if (waiting !== undefined) return waiting.blob;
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
    async send() {
      let waiting: readonly DraftPicture[];
      try {
        waiting = await drafts.pictures(page);
      } catch (error: unknown) {
        logPicture(error);
        return true;
      }
      for (const { src, blob } of waiting) {
        const name = pictureFile(src);
        if (name === null) continue;
        try {
          await store(name, blob);
        } catch (error: unknown) {
          logPicture(refusalOf(error));
          return false;
        }
        await drafts.removePicture(page, src).catch(logPicture);
      }
      return true;
    },
    async rekey(next) {
      for (const one of await drafts.pictures(page)) {
        await drafts.putPicture({ ...one, page: next });
        await drafts.removePicture(page, one.src);
      }
      page = next;
    },
    close() {
      for (const url of local.values()) URL.revokeObjectURL(url);
      local.clear();
    },
  };
}
