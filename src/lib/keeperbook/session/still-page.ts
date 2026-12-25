/** A page nobody writes in: an older version of a file, shown as a page. It has no place to go to. */
import { createPageModel } from "../page-model";
import type { PageSession, PageSessionState } from "../types";
import { watchedModel } from "./watched-model";

export function stillPage(text: string): PageSession {
  const state: PageSessionState = {
    save: "read_only",
    live: false,
    writable: false,
    peers: [],
    bytes: new TextEncoder().encode(text).length,
    notice: null,
    message: null,
  };
  return {
    model: watchedModel(
      createPageModel(text),
      () => {},
      () => false,
    ),
    state,
    subscribe: () => () => {},
    touch: () => {},
    // The pictures beside the file now are not those of an older version for certain.
    imageUrl: async () => null,
    addImage: () => Promise.reject(new Error("this version of the page is not written in")),
    flush: async () => {},
    retry: async () => {},
    close: async () => {},
  };
}
