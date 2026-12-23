/**
 * What a drive leaves out of the search (D-60), for the two that show it: the section of Settings,
 * over every drive, and the dialog of a stone's menu, over the folder it is. Every count and every
 * sentence is Rust's (`SearchLeftOutVm`); this reads, sends one change at a time and reads again
 * while one is on its way.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { SearchLeaves } from "@/lib/ipc/gen/SearchLeaves";
import type { SearchLeftOutChange } from "@/lib/ipc/gen/SearchLeftOutChange";
import type { SearchLeftOutVm } from "@/lib/ipc/gen/SearchLeftOutVm";

/** Where it is read and changed: keeper's shell, handed in so that the map's chunk holds none of it. */
export interface LeftOutPort {
  /** Every drive's, or `domain`'s alone; with `node` how the folder of its map stands. */
  read(domain: string | null, node: string | null): Promise<SearchLeftOutVm[]>;
  change(
    domain: string,
    change: SearchLeftOutChange,
    node: string | null,
  ): Promise<SearchLeftOutVm | null>;
}

/** What each leaves, as a choice. */
export const LEAVES_LABEL: Record<SearchLeaves, string> = {
  all: "Searched in full",
  words: "Found by its words, not its meaning",
  name: "Found by its name only",
  nothing: "Never searched",
};

/** `null` is a folder the drive does not have. */
export function filesLabel(files: number | null): string {
  if (files === null) return "no such folder now";
  return `${files.toLocaleString("en-US")} ${files === 1 ? "file" : "files"}`;
}

const logLeftOut = logFailure("search.leftOut");

/** How long after a change it is asked what became of it, and how often at most. */
const AGAIN_MS = 1_000;
const AGAIN = 10;

const sentenceOf = (raw: unknown, otherwise: string): string =>
  typeof raw === "object" &&
  raw !== null &&
  "message" in raw &&
  typeof raw.message === "string" &&
  raw.message.trim() !== ""
    ? raw.message
    : otherwise;

export interface LeftOut {
  /** `null` until it was read. */
  drives: readonly SearchLeftOutVm[] | null;
  /** Why it could not be read or changed. */
  failed: string | null;
  busy: boolean;
  /** How the drive stands after `change`; `null` when that could not be told. */
  change(domain: string, change: SearchLeftOutChange): Promise<SearchLeftOutVm | null>;
}

/** Read while `open`, of every drive or of `domain` alone, with how its map's `node` stands. */
export function useLeftOut(
  port: LeftOutPort,
  open: boolean,
  domain: string | null = null,
  node: string | null = null,
): LeftOut {
  const [drives, setDrives] = useState<readonly SearchLeftOutVm[] | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const asked = useRef(0);

  useEffect(() => {
    asked.current += 1;
    if (!open) return;
    const mine = asked.current;
    setDrives(null);
    setFailed(null);
    port.read(domain, node).then(
      (read) => {
        if (asked.current === mine) setDrives(read);
      },
      (raw: unknown) => {
        logLeftOut(raw);
        if (asked.current !== mine) return;
        setFailed(sentenceOf(raw, "What the search leaves out could not be read."));
      },
    );
    return () => {
      asked.current += 1;
    };
  }, [port, open, domain, node]);

  const change = useCallback<LeftOut["change"]>(
    async (of, one) => {
      const mine = asked.current;
      const here = () => asked.current === mine;
      const show = (vm: SearchLeftOutVm) =>
        setDrives((all) => all?.map((each) => (each.domain === of ? vm : each)) ?? null);
      setBusy(true);
      setFailed(null);
      try {
        let vm = await port.change(of, one, node);
        // The server's word on it comes a moment later.
        for (let times = 0; vm?.saving && here() && times < AGAIN; times += 1) {
          show(vm);
          await new Promise((resolve) => setTimeout(resolve, AGAIN_MS));
          vm = (await port.read(of, node))[0] ?? null;
        }
        if (here() && vm !== null) show(vm);
        return vm;
      } catch (raw) {
        logLeftOut(raw);
        if (here()) setFailed(sentenceOf(raw, "The change could not be saved."));
        return null;
      } finally {
        if (here()) setBusy(false);
      }
    },
    [port, node],
  );
  return { drives, failed, busy, change };
}
