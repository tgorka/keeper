import { createContext } from "react";
import { logFailure } from "@/lib/failure";
import type { PageModel } from "@/lib/keeperbook/types";
import type { LooseElement } from "./selection-ops";

/** What the surface needs to carry a copy from one page to another. Without it a copy stays on its page. */
export interface PageClipboard {
  /** Account, server and domain in one word: a copy goes nowhere else (INV-2). */
  readonly scope: string;
  /** The file behind a picture of this page, `null` where this device has none. */
  picture(src: string): Promise<Blob | null>;
  /** Stores a picture beside this page (KB/AD-6); answers its new address. */
  addPicture(file: Blob): Promise<string>;
}

export const PageClipboardContext = createContext<PageClipboard | null>(null);

const TYPE = "application/x-keeperbook-clip";

interface Clip {
  readonly token: string;
  readonly page: PageModel;
  readonly scope: string | null;
  readonly loose: readonly LooseElement[];
  /** The files of its pictures, read while their page is still open. */
  readonly pictures: ReadonlyMap<string, Promise<Blob | null>>;
  /** How often it was pasted beside itself. */
  pasted: number;
}

/**
 * What was copied last. The system's clipboard gets only a token: any page can write to it, and what it holds never
 * becomes part of a page.
 */
let clip: Clip | null = null;

const mayTake = (kept: Clip, page: PageModel, clipboard: PageClipboard | null) =>
  kept.page === page || (kept.scope !== null && kept.scope === clipboard?.scope);

/** A page is shown: what was copied under another account or in another domain is forgotten, not kept for later. */
export function forgetForeignClip(page: PageModel, clipboard: PageClipboard | null): void {
  if (clip !== null && !mayTake(clip, page, clipboard)) {
    clip = null;
  }
}

export function copyClip(
  data: DataTransfer,
  page: PageModel,
  clipboard: PageClipboard | null,
  loose: readonly LooseElement[],
): void {
  const pictures = new Map<string, Promise<Blob | null>>();
  for (const { element } of loose) {
    if (element.type === "image" && clipboard !== null && !pictures.has(element.src)) {
      pictures.set(
        element.src,
        clipboard.picture(element.src).catch((error: unknown) => {
          logFailure("keeperbook.clipboard")(error);
          return null;
        }),
      );
    }
  }
  const token = crypto.randomUUID();
  clip = { token, page, scope: clipboard?.scope ?? null, loose, pictures, pasted: 0 };
  data.setData(TYPE, token);
}

/** What a paste brings: nothing of ours, something this page may not have, or elements. */
export type Pasted =
  | { readonly kind: "other" }
  | { readonly kind: "refused" }
  /** On its own page: beside the original, once more each time. */
  | { readonly kind: "beside"; readonly loose: readonly LooseElement[]; readonly times: number }
  /** From another page of the same domain, its pictures stored beside this one. */
  | {
      readonly kind: "foreign";
      readonly bring: () => Promise<{ loose: readonly LooseElement[]; missing: number }>;
    };

export function readClip(
  data: DataTransfer | null,
  page: PageModel,
  clipboard: PageClipboard | null,
): Pasted {
  const token = data?.getData(TYPE) ?? "";
  if (token === "") {
    return { kind: "other" };
  }
  const kept = clip;
  if (kept === null || kept.token !== token || !mayTake(kept, page, clipboard)) {
    return { kind: "refused" };
  }
  if (kept.page === page) {
    kept.pasted += 1;
    return { kind: "beside", loose: kept.loose, times: kept.pasted };
  }
  return { kind: "foreign", bring: () => bring(kept, clipboard) };
}

async function bring(kept: Clip, clipboard: PageClipboard | null) {
  const now = new Map<string, string | null>();
  for (const [src, file] of kept.pictures) {
    const blob = await file;
    const stored =
      blob === null || clipboard === null
        ? null
        : await clipboard.addPicture(blob).catch((error: unknown) => {
            logFailure("keeperbook.clipboard")(error);
            return null;
          });
    now.set(src, stored);
  }
  let missing = 0;
  const loose = kept.loose.flatMap((one): LooseElement[] => {
    if (one.element.type !== "image") {
      return [one];
    }
    const src = now.get(one.element.src) ?? null;
    if (src === null) {
      missing += 1;
      return [];
    }
    return [{ ...one, element: { ...one.element, src } }];
  });
  return { loose, missing };
}
