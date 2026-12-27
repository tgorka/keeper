/**
 * Lean drag-and-drop and paste hook for the River map (Story 4.1: C4-REQ-01..05).
 * Resolution, address classification, and dialog UI load lazily with `inbox-drop-dialog.tsx`.
 */
import { type DragEvent, type RefObject, useCallback, useEffect, useRef, useState } from "react";
import type { DomainVm, GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { oneAddress } from "@/lib/sources/program";
import type { Atlas } from "./atlas";
import { buildDropRequest, hitDropTarget } from "./inbox-drop-resolve";
import { isTyping } from "./layout";
import type { OpenFileState } from "./open-file/use-open-file";
import type { PlaceVm } from "./places/contract";
import type { JourneyFilesShell } from "./shell-port";

const logDrop = logFailure("journey.inboxDrop");
const DROP_SEL =
  '[data-place-stone="inbox"],[data-place-strip="inbox"],[data-place-pin="inbox"],[data-stone]:not([data-stone="journey-search"]):not([data-stone="journey-came-from"])';

export interface InboxDropPlace {
  drive: DomainVm;
  id: string | null;
}

export type InboxDropRequest = {
  targetTitle: string | null;
  places: readonly InboxDropPlace[];
} & (
  | { kind: "paths"; sources: string[] }
  | { kind: "files"; files: File[] }
  | { kind: "address"; address: string; defaultTitle: string }
);

export interface UseInboxDropArgs {
  viewRef: RefObject<HTMLElement | null>;
  atlas: Atlas | null;
  hiddenDrives: readonly string[];
  stones: readonly GraphRiverStoneVm[];
  current: GraphRiverStoneVm | null;
  standing: boolean;
  placeHere: PlaceVm | null;
  inFolder: PlaceVm | null;
  inboxPlace: PlaceVm | undefined;
  modalOpen: boolean;
  /** The open file: what is pasted or dropped on it is not the map's. */
  file?: OpenFileState;
  filesShell?: JourneyFilesShell;
  onRefuse(sentence: string): void;
  onPasteStoneAddress(node: GraphRiverNodeVm, address: string): void;
}

type RawPayload =
  | { kind: "paths"; sources: string[] }
  | { kind: "files"; files: File[] }
  | { kind: "text"; uriList: string; plainText: string };

const hoverElOf = (el: Element | null, a: UseInboxDropArgs) =>
  el?.closest(DROP_SEL) ??
  (a.placeHere?.id === "inbox" && el && a.viewRef.current?.contains(el)
    ? (a.viewRef.current.querySelector('[data-place-stone="inbox"]') ?? a.viewRef.current)
    : null);

const STILL_ADDING =
  "keeper is still adding what came before. Finish that first, then drop or paste this again.";

export function useInboxDrop(args: UseInboxDropArgs) {
  const [request, setRequest] = useState<InboxDropRequest | null>(null);
  const asked = useRef<InboxDropRequest | null>(null);
  const put = useCallback((next: InboxDropRequest | null) => {
    asked.current = next;
    setRequest(next);
  }, []);
  const ref = useRef(args);
  ref.current = args;
  const hover = useRef<Element | null>(null);
  const mark = useCallback((el: Element | null) => {
    if (hover.current === el) return;
    hover.current?.removeAttribute("data-drop-over");
    hover.current = el;
    el?.setAttribute("data-drop-over", "");
  }, []);
  useEffect(() => () => mark(null), [mark]);

  const send = useCallback(
    (el: Element | null, payload: RawPayload) => {
      const a = ref.current;
      // One question at a time: another would take the place of this one, and its answer.
      if (asked.current !== null) return a.onRefuse(STILL_ADDING);
      const hit = hitDropTarget(el, {
        stones: a.stones,
        placeHereId: a.placeHere?.id ?? null,
        inFolderId: a.inFolder?.id ?? null,
        viewEl: a.viewRef.current,
      });
      const res = buildDropRequest(hit, payload, a);
      if (res.kind === "request") put(res.request);
      else if (res.kind === "refuse") a.onRefuse(res.sentence);
    },
    [put],
  );

  const onFileDrop = args.filesShell?.onFileDrop;
  useEffect(() => {
    if (!onFileDrop) return;
    let dead = false;
    let off: (() => void) | null = null;
    onFileDrop((ev) => {
      const a = ref.current;
      if (a.modalOpen || ev.type === "leave") return mark(null);
      const s = window.devicePixelRatio || 1;
      const el = document.elementFromPoint(ev.position.x / s, ev.position.y / s);
      if (a.file?.door.current?.holds(el)) return mark(null);
      if (ev.type !== "drop") return mark(hoverElOf(el, a));
      mark(null);
      if (ev.paths.length > 0) send(el, { kind: "paths", sources: ev.paths });
    })
      .then((fn) => {
        if (dead) fn();
        else off = fn;
      })
      .catch(logDrop);
    return () => {
      dead = true;
      off?.();
      mark(null);
    };
  }, [onFileDrop, send, mark]);

  useEffect(() => {
    const hear = (ev: ClipboardEvent) => {
      const a = ref.current;
      const t = ev.target;
      if (a.modalOpen || a.file?.owns(ev) || isTyping(t) || !(t instanceof Element)) return;
      if (t !== document.body && !a.viewRef.current?.contains(t)) return;
      if (document.querySelector('[role="dialog"], [aria-modal="true"]')) return;
      const inbox = a.placeHere?.id === "inbox";
      if (!inbox && (!a.current || a.standing || a.placeHere)) return;
      const on = t.closest<HTMLElement>("[data-stone]")?.dataset.stone;
      const stone = a.stones.find(({ node }) => node.id === on) ?? a.current;
      const anchor = inbox
        ? (a.viewRef.current?.querySelector('[data-place-stone="inbox"]') ?? a.viewRef.current)
        : (t.closest("[data-stone]") ??
          a.viewRef.current?.querySelector(`[data-stone="${CSS.escape(stone?.node.id ?? "")}"]`) ??
          a.viewRef.current);
      const files = [...(ev.clipboardData?.files ?? [])];
      if (files.length > 0) {
        ev.preventDefault();
        return send(anchor, { kind: "files", files });
      }
      const raw = ev.clipboardData?.getData("text/plain") ?? "";
      const addr = oneAddress(raw);
      if (!addr) return;
      ev.preventDefault();
      if (inbox || stone?.node.module === "inbox" || a.inFolder?.id === "inbox") {
        send(anchor, { kind: "text", uriList: "", plainText: raw });
      } else if (stone) {
        a.onPasteStoneAddress(stone.node, addr);
      }
    };
    window.addEventListener("paste", hear);
    return () => window.removeEventListener("paste", hear);
  }, [send]);

  return {
    request,
    clear: useCallback(() => put(null), [put]),
    dragProps: {
      onDragOver(ev: DragEvent<HTMLElement>) {
        const a = ref.current;
        if (a.modalOpen || !ev.dataTransfer) return;
        const t = ev.dataTransfer.types;
        if (
          !t.includes("text/uri-list") &&
          !t.includes("text/plain") &&
          (!t.includes("Files") || a.filesShell?.onFileDrop)
        ) {
          return;
        }
        const el = hoverElOf(ev.target instanceof Element ? ev.target : null, a);
        mark(el);
        if (!el) return;
        ev.preventDefault();
        ev.dataTransfer.dropEffect = "copy";
      },
      onDragLeave(ev: DragEvent<HTMLElement>) {
        if (
          !(
            ev.relatedTarget instanceof Node &&
            ref.current.viewRef.current?.contains(ev.relatedTarget)
          )
        ) {
          mark(null);
        }
      },
      onDrop(ev: DragEvent<HTMLElement>) {
        mark(null);
        const a = ref.current;
        const dt = ev.dataTransfer;
        const el = ev.target instanceof Element ? ev.target : null;
        if (a.modalOpen || !dt || !hoverElOf(el, a)) return;
        const uriList = dt.getData("text/uri-list") ?? "";
        const plainText = dt.getData("text/plain") ?? "";
        if (uriList.trim() || plainText.trim()) {
          ev.preventDefault();
          send(el, { kind: "text", uriList, plainText });
        } else if (!a.filesShell?.onFileDrop && dt.files.length > 0) {
          ev.preventDefault();
          send(el, { kind: "files", files: [...dt.files] });
        }
      },
    },
  };
}
