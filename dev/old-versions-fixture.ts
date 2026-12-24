/**
 * A server that knows of old versions (graph-modules E09 S4, S5), for the browser rig and the tests:
 * `files.old_versions` and `files.start_removal` as keeper-hq answers them, and the two commands
 * `old_versions_setting` and `old_versions_keep` over the documents they go by. Which version is due is
 * the server's rule; here a version says its own days, so this holds the shapes, the order, the pages and
 * when a start ends, and nothing else of it.
 *
 * In the rig `tgdrive` has a setting of its own, `neuradrive` the organisation's and, with `?old=none`,
 * nobody's. `?old=started` was started and swept before, `?old=member` is a group whose owner is somebody else,
 * `?old=older` has servers from before the question, `?old=away` none that can be reached, `?old=moved`
 * another device that changes the days between the question and the start, `?old=broken` a setting that
 * cannot be followed. A few seconds after a start the sweep comes, and what was due is gone.
 */
import type {
  OldFileVersion,
  OldVersionsAnswer,
  OldVersionsSetting,
} from "@/lib/core/gen/operations";
import type { OldVersionsKeepVm } from "@/lib/ipc/gen/OldVersionsKeepVm";
import type { OldVersionsSettingVm } from "@/lib/ipc/gen/OldVersionsSettingVm";

export const DAY_MS = 86_400_000;
const CHOICES = [0, 30, 90, 180, 365];
const OFFERED: OldVersionsKeepVm = { keepDays: 90, scope: "media" };
const NOT_HERE = "This drive's settings are not on this device yet. They come with its next sync.";
const NOT_OWNER = "Only an owner of this drive changes this, and the server says you are none.";
const OPERATOR =
  "Only the operator of your keeper server changes this. It holds for every drive that has no setting of its own.";
const ELSEWHERE =
  "Not saved. The setting was changed elsewhere first. This is how it stands; make your change again.";

/** A version, and whether its file is of audio or video. */
export type Old = Pick<OldFileVersion, "entry_id" | "revision" | "size" | "replaced_at_ms"> & {
  path?: string;
  drive?: string;
  /** Its content; versions of one content are counted once. */
  content?: string;
  media?: boolean;
  removed_at_ms?: number;
};

export interface FakeDrive {
  domain: string;
  displayName: string;
  own: OldVersionsKeepVm | null;
  versions: Old[];
  folders?: NonNullable<OldVersionsSetting["folders"]>;
  /** The setting somebody started. */
  started?: OldVersionsSetting | null;
  /** Whether the server takes this person for an owner; `null`: the drive is the organisation's. */
  owner?: boolean | null;
  /** The server knows the question. */
  known?: boolean;
  /** There is a document that nobody can follow. */
  broken?: boolean;
  /** The server refused a change of theirs. */
  refused?: boolean;
  /** A change of theirs that is not with the server yet. */
  onItsWay?: OldVersionsKeepVm | null;
  /** Its documents are not all on this device. */
  notHere?: boolean;
}

const failure = (code: string, reason: string) => ({
  code,
  reason,
  message: reason,
  retryable: code === "UNAVAILABLE",
});

const settingOf = (
  { keepDays, scope }: OldVersionsKeepVm,
  folders: FakeDrive["folders"] = [],
): OldVersionsSetting => ({
  keep_days: keepDays,
  scope,
  // Left out where there is none, as the server leaves it out.
  ...(folders.length === 0 ? {} : { folders }),
});

/** What is left of a start: it ends with fewer days, a wider scope and other folders. */
function stillStarted(started: OldVersionsSetting | null, now: OldVersionsSetting | null): boolean {
  if (started === null || now === null || now.keep_days === 0) return false;
  return (
    now.keep_days >= started.keep_days &&
    (now.scope === "media" || started.scope === "all") &&
    JSON.stringify(now.folders) === JSON.stringify(started.folders)
  );
}

export function oldVersionsFake(options: {
  drives: FakeDrive[];
  /** What the organisation's document says; `null`: there is none. */
  general?: OldVersionsKeepVm | null;
  /** The server's time. */
  now: number;
  server?: string;
}) {
  const { drives, now, server = "https://hq.example" } = options;
  const general = options.general ?? null;
  /** The starts that reached the server, the refused ones too. */
  const starts: { domain: string; setting: OldVersionsSetting }[] = [];
  /** What happens once, right before the next start is judged. */
  let before: (() => void) | null = null;
  let away = false;
  /** What each drive went by, the first since long ago: the server writes down when that changed. */
  const inForce = new Map<string, { from: number; keeps: OldVersionsKeepVm | null }[]>();

  /**
   * Since when a drive's setting covers such a file as far as the present one does (`covered_since` of
   * the contract): a stricter setting begins the days anew.
   */
  function coveredSince(domain: string, media: boolean): number {
    const all = inForce.get(domain) ?? [];
    const now = all[all.length - 1]?.keeps?.keepDays ?? 0;
    let since = 0;
    for (const { from, keeps } of [...all].reverse()) {
      if (keeps === null || keeps.keepDays === 0 || keeps.keepDays > now) break;
      if (!media && keeps.scope !== "all") break;
      since = from;
    }
    return since;
  }

  const at = (domain: string): FakeDrive => {
    const drive = drives.find((one) => one.domain === domain);
    if (drive === undefined) throw failure("NOT_FOUND", "not_held");
    return drive;
  };
  const goesBy = (drive: FakeDrive) => {
    const keeps = drive.own ?? general;
    const known = inForce.get(drive.domain) ?? [];
    if (JSON.stringify(known[known.length - 1]?.keeps) !== JSON.stringify(keeps)) {
      inForce.set(drive.domain, [...known, { from: known.length === 0 ? 0 : now, keeps }]);
    }
    const setting =
      keeps === null || drive.broken === true ? null : settingOf(keeps, drive.folders);
    // A setting that covers more ends the start, and it stays ended when that turns back.
    if (!stillStarted(drive.started ?? null, setting)) drive.started = null;
    const layer = drive.own !== null ? "drive" : general !== null ? "general" : null;
    return { setting, layer } as const;
  };

  const endsAt = ({ domain }: FakeDrive, one: Old, setting: OldVersionsSetting | null): number =>
    Math.max(one.replaced_at_ms, coveredSince(domain, one.media !== false)) +
    (setting?.keep_days ?? 0) * DAY_MS;

  function oldVersions(input: {
    target: { domain: string };
    entry?: string;
    after?: string;
    limit?: number;
  }): OldVersionsAnswer {
    const drive = at(input.target.domain);
    const answered = { at: { server, domain: drive.domain }, flushed: [] };
    const none = { count: 0, bytes: 0 };
    if (drive.known === false) {
      return {
        ...answered,
        known: false,
        setting: null,
        layer: null,
        state: "off",
        now_ms: null,
        due: none,
        waiting: none,
        versions: [],
        next: null,
      };
    }
    const { setting, layer } = goesBy(drive);
    const on = setting !== null && setting.keep_days > 0;
    const rows = drive.versions
      .filter((one) => input.entry === undefined || one.entry_id === input.entry)
      .filter((one) =>
        one.removed_at_ms !== undefined
          ? input.entry !== undefined
          : on && (setting.scope === "all" || one.media !== false),
      )
      .map((one) => {
        const due_at_ms = endsAt(drive, one, setting);
        const due = one.removed_at_ms === undefined && now > due_at_ms;
        const group = one.removed_at_ms !== undefined ? 2 : due ? 0 : 1;
        return { one, due_at_ms, due, group };
      })
      .sort(
        (a, b) =>
          a.group - b.group ||
          b.one.size - a.one.size ||
          (a.one.entry_id < b.one.entry_id ? -1 : 1),
      );
    const sum = (group: number) => {
      const own = rows.filter((row) => row.group === group);
      const once = new Map(
        own.map(({ one }) => [one.content ?? `${one.entry_id}/${one.revision}`, one.size]),
      );
      return { count: own.length, bytes: [...once.values()].reduce((a, b) => a + b, 0) };
    };
    const from = input.after === undefined ? 0 : Number(input.after);
    const end = from + (input.limit ?? 100);
    return {
      ...answered,
      known: true,
      setting,
      layer,
      state: !on ? "off" : drive.started == null ? "listed" : "started",
      now_ms: now,
      due: sum(0),
      waiting: sum(1),
      versions: rows.slice(from, end).map(({ one, due, due_at_ms }) => ({
        entry_id: one.entry_id,
        revision: one.revision,
        size: one.size,
        replaced_at_ms: one.replaced_at_ms,
        due,
        ...(one.removed_at_ms === undefined ? { due_at_ms } : { removed_at_ms: one.removed_at_ms }),
        ...(one.path === undefined ? {} : { drive: one.drive ?? "main", path: one.path }),
      })),
      next: end < rows.length ? String(end) : null,
    };
  }

  function start(input: { target: { domain: string }; setting: OldVersionsSetting }) {
    const drive = at(input.target.domain);
    before?.();
    before = null;
    starts.push({ domain: drive.domain, setting: input.setting });
    if (drive.owner !== true) throw failure("REFUSED", "forbidden");
    const { setting } = goesBy(drive);
    const moved = JSON.stringify(setting) !== JSON.stringify(input.setting);
    if (!moved) drive.started = input.setting;
    return {
      at: { server, domain: drive.domain },
      flushed: [],
      outcome: moved ? "moved" : "started",
    };
  }

  const vmOf = (drive: FakeDrive): OldVersionsSettingVm => {
    const { layer } = goesBy(drive);
    const { notHere = false, onItsWay = null } = drive;
    const refused = drive.refused === true && !notHere;
    return {
      domain: drive.domain,
      displayName: drive.displayName,
      layer: notHere ? null : onItsWay !== null ? "drive" : layer,
      keeps: notHere ? null : (onItsWay ?? drive.own ?? general),
      known: !notHere,
      choices: CHOICES,
      offered: OFFERED,
      fixed: drive.owner === null ? OPERATOR : notHere ? NOT_HERE : refused ? NOT_OWNER : null,
      again: drive.owner !== null && refused,
      said: onItsWay === null ? null : "Saving…",
      waits: onItsWay !== null,
    };
  };

  return {
    starts,
    drive: at,
    /** The sweep: of a drive that was started what is due goes, and says when. */
    sweep(): void {
      for (const drive of drives) {
        const { setting } = goesBy(drive);
        if (drive.started == null || setting === null) continue;
        for (const one of drive.versions) {
          const covered = setting.scope === "all" || one.media !== false;
          if (covered && now > endsAt(drive, one, setting)) one.removed_at_ms ??= now;
        }
      }
    },
    /** Another device does `what` between the question and the start. */
    beforeStart(what: () => void): void {
      before = what;
    },
    setAway(on: boolean): void {
      away = on;
    },
    /** When the version `revision` of `entry` was removed. */
    removedAt: (entry: string, revision: string): number | undefined =>
      drives
        .flatMap(({ versions }) => versions)
        .find((one) => one.entry_id === entry && one.revision === revision)?.removed_at_ms,
    /** One of the two operations; `undefined` for any other. */
    call(operation: string, input: unknown): unknown {
      if (operation !== "files.old_versions" && operation !== "files.start_removal") {
        return undefined;
      }
      if (away) throw failure("UNAVAILABLE", "offline");
      return operation === "files.old_versions"
        ? oldVersions(input as Parameters<typeof oldVersions>[0])
        : start(input as Parameters<typeof start>[0]);
    },
    settings: (domain: string | null): OldVersionsSettingVm[] =>
      drives.filter((one) => domain === null || one.domain === domain).map(vmOf),
    keep(
      domain: string,
      was: OldVersionsKeepVm | null,
      keep: OldVersionsKeepVm,
    ): OldVersionsSettingVm | null {
      const drive = drives.find((one) => one.domain === domain);
      if (drive === undefined) return null;
      if (drive.owner === null) return vmOf(drive);
      if (JSON.stringify(was) !== JSON.stringify(drive.own ?? general)) {
        return { ...vmOf(drive), said: ELSEWHERE };
      }
      // The server judges whose drive it is, and what it refuses is not there any more.
      drive.refused = drive.owner !== true;
      if (drive.owner === true) drive.own = keep;
      return vmOf(drive);
    },
  };
}

// ── The rig's drives ─────────────────────────────────────────────────────────────────────────

const param =
  typeof window === "undefined" ? null : new URLSearchParams(window.location.search).get("old");
const NOW = Date.UTC(2026, 11, 23, 14, 5);

/** Films that were cut again and again: the last one is that of the map's recording `Harbor walk`. */
function films(count: number, bytes: number): Old[] {
  const names = ["harbor-walk", "pier-at-dawn", "the-storm", "low-water", "jetty-repairs"];
  return Array.from({ length: count }, (_, n) => ({
    entry_id: n === 0 ? "e-mf-walk" : `e-film-${n}`,
    revision: "1",
    path: `media/recordings/2026/${n === 0 ? "Harbor walk" : `${names[n % names.length]}-${n}`}.mp4`,
    size: Math.round(((count - n) / ((count * (count + 1)) / 2)) * bytes),
    replaced_at_ms: NOW - (91 + (n % 240)) * DAY_MS,
  }));
}

const waiting = (count: number): Old[] =>
  Array.from({ length: count }, (_, n) => ({
    entry_id: `e-new-${n}`,
    revision: "3",
    path: `media/recordings/2026/night-crossing-${n + 1}.m4a`,
    size: 140_000_000 - n * 3_000_000,
    replaced_at_ms: NOW - (89 - 3 * n) * DAY_MS,
  }));

const own = param === "none" ? null : { keepDays: 90, scope: "media" as const };
const FOLDERS = [
  { path: "files/code", keep_days: 7 },
  { path: "files/google", keep_days: null },
];

export const oldVersionsRig = oldVersionsFake({
  now: NOW,
  server: "https://hq.example",
  general: param === "none" ? null : { keepDays: 180, scope: "media" },
  drives: [
    {
      domain: "tgdrive",
      displayName: "My drive",
      own,
      folders: FOLDERS,
      versions: [
        ...films(214, 38_200_000_000),
        ...waiting(28),
        {
          entry_id: "e-code",
          revision: "8",
          path: "files/code/keeper/docs/river.md",
          size: 84_000,
          replaced_at_ms: NOW - 12 * DAY_MS,
          media: false,
        },
      ],
      started: param === "started" && own !== null ? settingOf(own, FOLDERS) : null,
      owner: true,
      known: param !== "older",
      broken: param === "broken",
    },
    {
      domain: "neuradrive",
      displayName: "Makispace Board",
      own: null,
      versions: waiting(6),
      owner: param !== "member",
      refused: param === "member",
      known: param !== "older",
    },
    {
      domain: "makidrive",
      displayName: "Makispace",
      own: null,
      versions: [],
      owner: null,
      known: param !== "older",
    },
  ],
});
if (param === "started") oldVersionsRig.sweep();
if (param === "away") oldVersionsRig.setAway(true);
if (param === "moved") {
  oldVersionsRig.beforeStart(() => {
    oldVersionsRig.drive("tgdrive").own = { keepDays: 180, scope: "media" };
  });
}

/** The answer to one of the two operations; `undefined` for any other. */
export function oldVersionsCall(operation: string, input: unknown): unknown {
  const answer = oldVersionsRig.call(operation, input);
  if (operation === "files.start_removal") setTimeout(() => oldVersionsRig.sweep(), 4_000);
  return answer;
}

export const oldVersionsMockHandlers: Record<
  string,
  (payload: Record<string, unknown>) => unknown
> = {
  old_versions_setting: ({ domain }) => oldVersionsRig.settings((domain as string | null) ?? null),
  old_versions_keep: ({ domain, was, keep }) =>
    oldVersionsRig.keep(String(domain), was as OldVersionsKeepVm | null, keep as OldVersionsKeepVm),
};
