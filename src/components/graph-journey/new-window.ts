/**
 * New window (journey E02 S4; E02-REQ-32, E02-REQ-35, RJ/AD-8): a node of the river map opens in its
 * own place at its `keeper://view/journey?focus=<node link>` link. Native, the shell resolves the
 * link through `link.resolve` and opens (or focuses) the node's own keeper window
 * (`journey_open_window`, given by the desktop binding as `open`: this module imports no shell
 * command, so the extension page bundles none). In the Web UI — the extension page, where `chrome.tabs.create` and
 * `chrome.runtime.getURL` exist — a new tab of the extension page carries the link as `?link=`, and
 * no shell command is invoked (the page that reads it is the extension's, daemon E04 S2).
 *
 * The view link is built from the node link the frame answered (`GraphRiverNodeVm.link`), never
 * parsed here. A refusal is logged and opens nothing; no log line names the link or the title.
 */

import { logFailure } from "@/lib/failure";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { viewLink } from "@/lib/links/keeper-link";
import type { RiverFocus } from "./use-river";

/** The journey view's id: `keeper://view/journey`. */
export const JOURNEY_VIEW_ID = "journey";

/** The extension page a Web UI tab opens at, relative to the extension's root. */
export const EXTENSION_PAGE = "index.html";

/** What New window needs of the browser extension API. */
export interface ExtensionApi {
  tabs: { create(properties: { url: string }): unknown };
  runtime: { getURL(path: string): string };
}

/** The node New window opens: its link and its title, as the frame answered them. */
export interface WindowNode {
  link: string;
  title: string;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

/**
 * The extension API of `scope` (the page's global object), when it offers both `tabs.create` and
 * `runtime.getURL`; `null` in keeper's own window, which has neither.
 */
export function extensionApi(scope: unknown = globalThis): ExtensionApi | null {
  if (!isRecord(scope)) return null;
  const chrome = scope.chrome;
  if (!isRecord(chrome) || !isRecord(chrome.tabs) || !isRecord(chrome.runtime)) return null;
  const { tabs, runtime } = chrome;
  if (typeof tabs.create !== "function" || typeof runtime.getURL !== "function") return null;
  return chrome as unknown as ExtensionApi;
}

/** `keeper://view/journey?focus=<node link>`. */
export function journeyViewLink(nodeLink: string): string {
  return viewLink(JOURNEY_VIEW_ID, nodeLink);
}

/** The extension page's URL for a Web UI tab at `link`. */
export function extensionTabUrl(api: ExtensionApi, link: string): string {
  return `${api.runtime.getURL(EXTENSION_PAGE)}?link=${encodeURIComponent(link)}`;
}

/** The shell's window opener, given by the desktop binding; `null` on the web. */
export type OpenWindow =
  | ((link: string, title: string, mode?: "river" | "file") => Promise<unknown>)
  | null;

/** Whether New window can open anything here: a tab of the extension page, or the shell's window. */
export function canOpenWindow(open: OpenWindow, scope: unknown = globalThis): boolean {
  return extensionApi(scope) !== null || open !== null;
}

const logged = logFailure("journey.newWindow");

/**
 * Open `node` in its own place: a new tab of the extension page in the Web UI, else its own keeper
 * window. Settles once the request was made or refused; a refusal is logged, never thrown.
 */
export async function openNodeWindow(
  node: WindowNode,
  open: OpenWindow,
  scope: unknown = globalThis,
): Promise<void> {
  const link = journeyViewLink(node.link);
  const api = extensionApi(scope);
  try {
    if (api !== null) {
      await api.tabs.create({ url: extensionTabUrl(api, link) });
      return;
    }
    if (open !== null) await open(link, node.title);
  } catch (error: unknown) {
    logged(error);
  }
}

/**
 * Open `node` in its own standalone OS file viewer window (0.14.2 E04-REQ-01, review H1): desktop
 * shell only (`mode: "file"`). Never opens a web-extension tab without `mode=file`, which would
 * focus a leaf as a river stone (INV-13). Settles once the request was made or refused; a refusal
 * is logged, never thrown.
 */
export async function openFileWindow(node: WindowNode, open: OpenWindow): Promise<void> {
  if (open === null) return;
  const link = journeyViewLink(node.link);
  try {
    await open(link, node.title, "file");
  } catch (error: unknown) {
    logged(error);
  }
}

/** The journey node a resolved link focuses: the journey view with a node focus, else `null`. */
export function journeyFocusOf(target: LinkTargetVm | null): RiverFocus | null {
  if (target === null || target.kind !== "view" || target.view !== "journey") return null;
  const focus = target.focus;
  if (focus === undefined || focus.kind !== "node") return null;
  if (focus.domain === undefined || focus.node === undefined) return null;
  return { domain: focus.domain, server: focus.server ?? null, node: focus.node };
}
