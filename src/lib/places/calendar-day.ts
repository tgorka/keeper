/**
 * A day's journal on the calendar's stone (D-69, E10-REQ-12): while one day is shown, each drive's
 * page of it leads there, and a drive that has none offers to write it. A drive is asked by itself;
 * which note is the page, where a new one goes and what it says is Rust's (`keeper-calendar`).
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { PlaceRow } from "@/components/graph-journey/places/contract";
import { coreClient } from "@/lib/core";
import type { CalendarPageVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { nodeLink, pathLink } from "@/lib/links/keeper-link";
import type { DriveAt } from "@/lib/meetings";
import { syncErrorMessage } from "@/lib/stores/sync";

export interface DrivePage {
  at: DriveAt;
  /** `null` while it was not read. */
  day: CalendarPageVm | null;
  /** Why it was not read, or not written. */
  failed: string | null;
  writing: boolean;
}

export interface PageGo {
  /** Open what the map does not draw: a file no node stands for yet. */
  follow(link: string): void;
  write(at: DriveAt): void;
}

const log = logFailure("places.calendar.day");

/** The journal's rows, before the day's events. */
export function pageRows(pages: readonly DrivePage[], go: PageGo): PlaceRow[] {
  const rows = pages.flatMap(({ at, day, failed, writing }): PlaceRow[] => {
    const { page = null, closed = null, date } = day ?? {};
    if (page !== null) {
      const { title, node, path } = page;
      const link = node == null && path != null ? pathLink(at.domain, path) : null;
      return [
        {
          id: `page:${at.domain}`,
          title: "Journal",
          detail: title === date ? "The page of this day" : title,
          icon: "file",
          drive: at,
          target:
            node != null
              ? { to: "node", link: nodeLink(at.domain, node) }
              : link === null
                ? undefined
                : { to: "elsewhere", run: () => go.follow(link) },
        },
      ];
    }
    if (day === null || closed !== null) {
      return failed === null
        ? []
        : [
            {
              id: `page:${at.domain}`,
              title: "Journal",
              detail: failed,
              icon: "warning",
              tone: "warn",
              drive: at,
            },
          ];
    }
    return [
      {
        id: `write:${at.domain}`,
        title: "Write this day",
        detail: writing ? "Writing its page" : (failed ?? "The journal has no page of it yet"),
        icon: failed === null ? "plus" : "warning",
        ...(failed === null ? {} : { tone: "warn" as const }),
        drive: at,
        target: writing ? undefined : { to: "elsewhere", run: () => go.write(at) },
      },
    ];
  });
  const closed = pages.find(({ day }) => day?.closed != null);
  // Why there is no journal is said where no drive has one; beside another's it would be noise.
  if (rows.length > 0 || closed === undefined) return rows;
  return [
    {
      id: "page:none",
      title: "Journal",
      detail: closed.day?.closed,
      icon: "file",
      drive: closed.at,
    },
  ];
}

const same = (a: DriveAt, b: DriveAt) => a.domain === b.domain && a.server === b.server;

/** The page of `date` in each of `drives`, read again whenever `read` moves; none without a date. */
export function usePages(
  date: string | null,
  drives: readonly DriveAt[],
  read: number,
): { pages: readonly DrivePage[]; write(at: DriveAt): void } {
  const [said, setSaid] = useState<{ date: string; pages: readonly DrivePage[] } | null>(null);
  const asked = drives.map(({ domain, server }) => `${domain}\n${server}`).join("\n\n");
  const now = useRef(drives);
  now.current = drives;

  // biome-ignore lint/correctness/useExhaustiveDependencies: `asked` is the drives, `read` the moment to read again.
  useEffect(() => {
    if (date === null) return;
    let here = true;
    const reads = now.current.map(async (at): Promise<DrivePage> => {
      try {
        const day = await coreClient().call("calendar.page", { target: at, date });
        return { at, day, failed: null, writing: false };
      } catch (raw) {
        log(raw);
        const failed = syncErrorMessage(raw, "It could not be read.");
        return { at, day: null, failed, writing: false };
      }
    });
    void Promise.all(reads).then((pages) => {
      if (!here) return;
      setSaid((before) => ({
        date,
        // One that is being written says so until that is done.
        pages: pages.map((page) => {
          const held =
            before?.date === date ? before.pages.find(({ at }) => same(at, page.at)) : undefined;
          return held?.writing ? held : page;
        }),
      }));
    });
    return () => {
      here = false;
    };
  }, [date, asked, read]);

  const write = useCallback(
    (at: DriveAt) => {
      if (date === null) return;
      const change = (part: Partial<DrivePage>) =>
        setSaid(
          (before) =>
            before && {
              ...before,
              pages: before.pages.map((page) =>
                before.date === date && same(page.at, at) ? { ...page, ...part } : page,
              ),
            },
        );
      change({ writing: true, failed: null });
      coreClient()
        .call("calendar.write_day", { target: at, date })
        .then(
          (day) => change({ day, writing: false }),
          (raw: unknown) => {
            log(raw);
            change({
              writing: false,
              failed: syncErrorMessage(raw, "keeper could not write the page."),
            });
          },
        );
    },
    [date],
  );
  return { pages: said !== null && said.date === date ? said.pages : [], write };
}
