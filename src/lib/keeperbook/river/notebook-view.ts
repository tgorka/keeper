/** Whether a notebook was left as a list or as a shelf, kept on this device for each. A list unless somebody said so. */
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import type { Notebook } from "../shelf";

export type NotebookView = "list" | "shelf";

const COOKIE = "keeper_keeperbook_shelves";
const YEAR = 60 * 60 * 24 * 365;
/** A cookie holds 4 KB; whoever has more notebooks on the shelf loses the one that was chosen first. */
const MOST = 40;

type Named = Pick<Notebook, "domain" | "id">;
const nameOf = ({ domain, id }: Named) => `${domain}/${id}`;

function shelves(): string[] {
  const pair = readCookies()
    .split("; ")
    .find((one) => one.startsWith(`${COOKIE}=`));
  try {
    const kept: unknown = JSON.parse(decodeURIComponent(pair?.slice(COOKIE.length + 1) ?? "[]"));
    return Array.isArray(kept) ? kept.filter((one) => typeof one === "string") : [];
  } catch {
    return [];
  }
}

export const notebookView = (notebook: Named): NotebookView =>
  shelves().includes(nameOf(notebook)) ? "shelf" : "list";

export function rememberView(notebook: Named, view: NotebookView): void {
  const name = nameOf(notebook);
  const others = shelves().filter((one) => one !== name);
  const next = view === "shelf" ? [...others, name].slice(-MOST) : others;
  const value = encodeURIComponent(JSON.stringify(next));
  writeCookie(`${COOKIE}=${value}; path=/; max-age=${YEAR}; samesite=lax`);
}
