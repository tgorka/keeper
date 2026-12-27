/**
 * keeper's open windows on the river map (epic-journey-places, E06-REQ-19): a row each, which brings
 * it to the front, and an edge to every file or folder that is open in one.
 */
import { useEffect, useMemo } from "react";
import { toast } from "sonner";
import type {
  PlaceIcon,
  PlaceLink,
  PlaceTie,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import { sayFailure } from "@/lib/failure";
import { keeperWindowShow } from "@/lib/ipc/client";
import type { KeeperWindowVm } from "@/lib/ipc/gen/KeeperWindowVm";
import { usePlatformStore } from "@/lib/stores/platform";
import { loadingPlace, WINDOWS_SIGN } from "./later";
import { publishPlace } from "./published";
import { type Heard, type OpenWindow, readWindowsAgain, useSignal, windowsSignal } from "./signals";

const KIND: Record<KeeperWindowVm["kind"], { words: string; icon: PlaceIcon }> = {
  main: { words: "This window", icon: "computer" },
  river: { words: "River map", icon: "folder" },
  file: { words: "File", icon: "file" },
  messages: { words: "Messages", icon: "mail" },
  note: { words: "Note", icon: "file" },
  other: { words: "Window", icon: "window" },
};

/** Bring a window to the front; one that closed meanwhile is said, and leaves the list. */
export async function showWindow(label: string): Promise<void> {
  try {
    if (await keeperWindowShow(label)) return;
    toast("That window is closed.");
    await readWindowsAgain();
  } catch (raw: unknown) {
    sayFailure("places.showWindow", "keeper couldn't bring the window to the front.")(raw);
  }
}

/** Until the windows were read it says so, as while its code was on its way. */
export function windowsVm({ value, failed }: Heard<OpenWindow[]>): PlaceVm {
  if (value === null && failed === null) return loadingPlace(WINDOWS_SIGN);
  const windows = value ?? [];
  // Two windows on one file are one edge, which leads to the first of them.
  const shown = new Map<string, OpenWindow>();
  for (const one of windows)
    if (one.link !== null && !shown.has(one.link)) shown.set(one.link, one);
  return {
    ...WINDOWS_SIGN,
    folders: [],
    reading:
      value === null
        ? { tone: "warn", text: "Not checked", icon: "warning" }
        : windows.length < 2
          ? { tone: "quiet", text: "Only this one", icon: "window" }
          : { tone: "live", text: `${windows.length} open`, icon: "window" },
    face: {
      lead: failed,
      acts: [],
      rows: windows.map(({ label, kind, title }) => ({
        id: label,
        title: title.trim() === "" ? "keeper" : title,
        detail: KIND[kind].words,
        icon: KIND[kind].icon,
        // The map is in this one: it is at the front whenever its row can be pressed.
        target:
          kind === "main"
            ? undefined
            : { to: "elsewhere" as const, run: () => void showWindow(label) },
      })),
      empty: "What was not read is not listed.",
      links: [...shown].map(
        ([link, { kind, title }]): PlaceLink => ({
          id: link,
          verb: "Shows",
          title,
          icon: KIND[kind].icon,
          target: { to: "node", link },
        }),
      ),
    },
    ties: [...shown].map(
      ([link, { label }]): PlaceTie => ({
        link,
        verb: "Open in a window",
        run: () => void showWindow(label),
      }),
    ),
  };
}

/** A phone has one window, and no command that lists it. */
export function WindowsPlace() {
  const desktop = usePlatformStore((state) => state.disclosure === null);
  return desktop ? <WindowsHere /> : null;
}

function WindowsHere() {
  const read = useSignal(windowsSignal);
  const vm = useMemo(() => windowsVm(read), [read]);
  useEffect(() => publishPlace(WINDOWS_SIGN.id, vm), [vm]);
  useEffect(() => () => publishPlace(WINDOWS_SIGN.id, null), []);
  return null;
}
