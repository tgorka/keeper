/**
 * The shell's half of the view inside (AA/AD-7) without a shell: what `companion_inside_*` answers and
 * says, for the tests and for `bun run dev` with `?platform=linux&inside=1`. In the browser a neutral
 * sheet stands where the native view would, over everything of the page's as that one is: what keeper
 * forgets to hide it for is covered by it. It is no picture of T3 Code.
 *
 * `?inside=` also takes `slow` (it starts for some seconds), `failed` and `refused`. In the console,
 * `__keeperInside.say({state: "failed"})` and `.leave({shrink: true})` say what the shell would.
 */
import type {
  CompanionInsideLeaveVm,
  CompanionInsideRect,
  CompanionInsideVm,
  CompanionTarget,
} from "@/lib/ipc/companion-inside";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { companionProject, companionThread } from "./companion-fixture";

export const INSIDE_ENVIRONMENT = "env-fixture";

export interface InsideFake {
  vm(): CompanionInsideVm;
  /** Every call as it came, for a test to read. */
  calls: { command: string; input: unknown }[];
  /** How often the client's page was loaded: going to the map and back adds none. */
  loads(): number;
  place(): CompanionInsideRect | null;
  focused(): boolean;
  say(change: Partial<CompanionInsideVm>): void;
  leave(leave?: Partial<CompanionInsideLeaveVm>): void;
  handlers: Record<string, (input: Record<string, unknown>) => unknown>;
}

const REFUSED = {
  code: "UNAVAILABLE",
  reason: "asleep",
  message: "The machine this conversation is on is asleep. Wake it, then try again.",
  retryable: true,
};

/** `emit` is the page's own event bus; `startsMs` how long the client takes to load. */
export function insideFake(
  emit: (event: string, payload: unknown) => void,
  { scene = "1", startsMs = 0 }: { scene?: string; startsMs?: number } = {},
): InsideFake {
  let vm: CompanionInsideVm = {
    state: "none",
    place: "inside",
    threadId: null,
    environmentId: null,
  };
  let place: CompanionInsideRect | null = null;
  let focused = false;
  let loads = 0;
  const calls: InsideFake["calls"] = [];
  const say = (change: Partial<CompanionInsideVm>) => {
    vm = { ...vm, ...change };
    emit("companion://inside", vm);
  };
  const on =
    (command: string, run: (input: Record<string, unknown>) => unknown) =>
    (input: Record<string, unknown>) => {
      calls.push({ command, input });
      return run(input);
    };
  const loaded = () => say({ state: scene === "failed" && loads === 1 ? "failed" : "ready" });
  return {
    vm: () => vm,
    calls,
    loads: () => loads,
    place: () => place,
    focused: () => focused,
    say,
    leave(leave = {}) {
      focused = false;
      emit("companion://inside-leave", { back: false, shrink: false, ...leave });
    },
    handlers: {
      companion_inside_open: on("open", (input) => {
        if (scene === "refused") return Promise.reject(REFUSED);
        const { threadId, prompt } = input as CompanionTarget;
        const threadIs = threadId ?? (prompt === undefined ? vm.threadId : null);
        const change = {
          place: "inside" as const,
          threadId: threadIs,
          environmentId: INSIDE_ENVIRONMENT,
        };
        if (vm.state === "ready") {
          say(change);
          return true;
        }
        loads += 1;
        say({ ...change, state: "starting" });
        if (startsMs === 0) loaded();
        else setTimeout(loaded, startsMs);
        return true;
      }),
      companion_inside_place: on("place", (input) => {
        place = input as unknown as CompanionInsideRect;
        if (!place.shown) focused = false;
        emit("fixture://placed", null);
        return null;
      }),
      companion_inside_focus: on("focus", () => {
        focused = place?.shown === true;
        emit("fixture://placed", null);
        return null;
      }),
      companion_inside_detach: on("detach", () => {
        say({ place: "window" });
        return true;
      }),
      companion_inside_state: on("state", () => vm),
    },
  };
}

/** The sheet that stands where the native view would: beside the body, for it is none of the page. */
export function drawInside(fake: InsideFake): () => void {
  const sheet = document.createElement("section");
  sheet.setAttribute("aria-label", "Stand-in for the companion's client");
  sheet.style.cssText =
    "position:fixed;z-index:2147483647;box-sizing:border-box;display:none;flex-direction:column;align-items:center;justify-content:center;gap:10px;background:Canvas;color:GrayText;font:13px/1.5 system-ui,sans-serif;outline-offset:-6px;";
  const words = document.createElement("p");
  words.style.margin = "0";
  const draft = document.createElement("textarea");
  draft.setAttribute("aria-label", "Draft in the stand-in");
  draft.placeholder = "A draft that must stay";
  draft.style.cssText = "width:min(420px,70%);height:64px;font:inherit;color:CanvasText;";
  sheet.append(words, draft);
  document.documentElement.append(sheet);
  return () => {
    const place = fake.place();
    const { state, threadId, place: where } = fake.vm();
    const shown = place?.shown === true && state === "ready" && where === "inside";
    sheet.style.display = shown ? "flex" : "none";
    sheet.style.colorScheme = document.documentElement.classList.contains("dark")
      ? "dark"
      : "light";
    if (place === null || !shown) return;
    sheet.style.left = `${place.x}px`;
    sheet.style.top = `${place.y}px`;
    sheet.style.width = `${place.width}px`;
    sheet.style.height = `${place.height}px`;
    sheet.style.outline = fake.focused() ? "2px solid Highlight" : "none";
    words.textContent = `The companion’s client stands here · ${threadId ?? "a new conversation"} · loaded ${fake.loads()}×`;
    if (fake.focused()) draft.focus();
  };
}

const MINUTE = 60_000;
const PROJECTS = [
  companionProject("guide", "Field guide", "field-guide"),
  companionProject("archive", "Archive tools", "archive-tools"),
  companionProject("print", "Print studio", "print-studio"),
  companionProject("ferry", "Ferry timetable", "ferry"),
  companionProject("harbor", "Harbor plan", "harbor-plan"),
  companionProject("weather", "Weather board", "weather"),
];
const GROUPS = [{ id: "reader", name: "Reader" }, { id: "maps", name: "Maps" }, null];
const TITLES = [
  "Index field notes",
  "Offline tiles",
  "Export a route",
  "Keyboard navigation",
  "Check print margins",
  "Sort the winter sailings",
  "Name the north pier signs",
  "Compare two tide tables",
];
const TAGS = [["maps"], ["print", "spring"], [], ["maps", "ferry"]];

/** `count` invented conversations on every shelf, among them the ones on the pictures. */
export function manyThreads(now: number, count = 200): ThreadRowVm[] {
  const reader = GROUPS[0];
  const told: ThreadRowVm[] = [
    companionThread("t-restore", {
      title: "Restore map position",
      project: PROJECTS[0],
      group: reader,
      tags: ["maps"],
      model: "a model",
      updatedAtMs: now - MINUTE,
    }),
    companionThread("t-release", {
      title: "Release checklist",
      project: PROJECTS[2],
      state: "needs_you",
      needs: "approval",
      pinned: true,
      updatedAtMs: now - 8 * MINUTE,
    }),
    companionThread("t-index", {
      title: "Index field notes",
      project: PROJECTS[1],
      state: "working",
      subagents: 2,
      pinned: true,
      updatedAtMs: now - 2 * MINUTE,
    }),
    companionThread("t-tiles", {
      title: "Offline tiles",
      project: PROJECTS[0],
      group: reader,
      state: "working",
      updatedAtMs: now - 2 * MINUTE,
    }),
    companionThread("t-export", {
      title: "Export a route",
      project: PROJECTS[0],
      group: reader,
      state: "needs_you",
      needs: "question",
      updatedAtMs: now - 8 * MINUTE,
    }),
    companionThread("t-keys", {
      title: "Keyboard navigation",
      project: PROJECTS[0],
      state: "snoozed",
      snoozedUntilMs: now + 20 * 60 * MINUTE,
      updatedAtMs: now - 60 * MINUTE,
    }),
    companionThread("t-margins", {
      title: "Check print margins",
      project: PROJECTS[2],
      state: "failed",
      error: "The printer’s profile could not be read.",
      updatedAtMs: now - 25 * MINUTE,
    }),
    // What a title may hold and must not do: turn what stands after it round, or hide in it.
    companionThread("t-hostile", {
      title:
        "Notes \u202Egnp.exe\u202C <b>bold</b>\u0007 and a title far too long for the line it has",
      project: PROJECTS[3],
      updatedAtMs: now - 70 * MINUTE,
    }),
  ];
  const rest = Array.from({ length: Math.max(0, count - told.length) }, (_, at) => {
    const state = at % 9 === 0 ? "settled" : at % 23 === 0 ? "archived" : "idle";
    return companionThread(`t-${at}`, {
      title: `${TITLES[at % TITLES.length]} ${at + 1}`,
      project: PROJECTS[at % PROJECTS.length],
      group: GROUPS[at % GROUPS.length],
      tags: TAGS[at % TAGS.length],
      state,
      saved:
        at % 11 === 0 ? `keeper://d/harbor/path/60-sessions/active/conversations/${at}.md` : null,
      updatedAtMs: now - (90 + at * 47) * MINUTE,
    });
  });
  return [...told, ...rest];
}
