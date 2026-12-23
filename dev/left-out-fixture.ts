/**
 * What the fixture's drives leave out of the search (D-60), for `bun run dev`: `search_left_out` and
 * `search_leave_out` over the river's fixture. A viewing aid; the rules, the counts and the sentences
 * are Rust's (`keeper_settings::left_out`).
 *
 * `tgdrive` has a list of its own, `neuradrive` goes by the organisation's, and `makidrive`'s is
 * nobody's to change here. `?leftout=refused` has the server refuse a change in the group's drive as
 * somebody else's; `?leftout=offline` keeps every change waiting.
 */
import type { SearchLeaves } from "@/lib/ipc/gen/SearchLeaves";
import type { SearchLeftOutChange } from "@/lib/ipc/gen/SearchLeftOutChange";
import type { SearchLeftOutLineVm } from "@/lib/ipc/gen/SearchLeftOutLineVm";
import type { SearchLeftOutVm } from "@/lib/ipc/gen/SearchLeftOutVm";
import type { SearchPlaceVm } from "@/lib/ipc/gen/SearchPlaceVm";
import { RIVER_DRIVES, viewNode } from "./river-fixture";

const leftOutParam = new URLSearchParams(window.location.search).get("leftout");

/** How many files the fixture says a line leaves out: made up, and the same at every look. */
const FILES: Record<string, number | null> = {
  temp: 18_204,
  "files/code": 34_112,
  "files/scans": 1_240,
  "tag:life/health": 86,
  "wiki/old": null,
};
const filesOf = (line: string): number | null => (line in FILES ? FILES[line] : 12);

const line = (named: string, leaves: SearchLeaves): SearchLeftOutLineVm => ({
  line: named,
  leaves,
  files: filesOf(named),
});

const GENERAL = [line("files/code", "words")];
const drive = (domain: string, displayName: string, more: Partial<SearchLeftOutVm>) => ({
  domain,
  displayName,
  from: "drive" as const,
  lines: [line("temp", "nothing")],
  maxMb: 16,
  fixed: null,
  said: null,
  saving: false,
  place: null,
  ...more,
});
const DRIVES: SearchLeftOutVm[] = [
  drive("tgdrive", "My drive", {
    lines: [
      line("temp", "nothing"),
      line("files/scans", "name"),
      line("wiki/old", "name"),
      line("files/code", "words"),
      line("tag:life/health", "words"),
    ],
  }),
  drive("neuradrive", "Makispace Board", {
    from: "general",
    lines: [line("temp", "nothing"), ...GENERAL],
  }),
  drive("makidrive", "Makispace", {
    lines: [line("temp", "nothing"), ...GENERAL],
    fixed:
      "Only the operator of your keeper server changes this list. It holds for every drive that has none of its own.",
  }),
];

const inside = (folder: string, of: string) => folder === of || folder.startsWith(`${of}/`);
const MUCH: Record<SearchLeaves, number> = { nothing: 0, name: 1, words: 2, all: 3 };
const least = (lines: SearchLeftOutLineVm[]) =>
  lines.reduce<SearchLeftOutLineVm | null>(
    (least, one) => (least === null || MUCH[one.leaves] < MUCH[least.leaves] ? one : least),
    null,
  );

/** The folder of a node of the map, from its titles down from its drive's root. */
function placeOf(vm: SearchLeftOutVm, node: string): SearchPlaceVm | null {
  const target = RIVER_DRIVES.find(({ domain }) => domain === vm.domain);
  if (target === undefined) return null;
  const names: string[] = [];
  for (let at: string | null = node; at !== null; ) {
    const view = viewNode({ target, node: at });
    if (view.parent != null) names.unshift(view.node.title.toLowerCase());
    at = view.parent?.id ?? null;
  }
  const folder = names.join("/");
  const over = vm.lines.filter((one) => inside(folder, one.line));
  return {
    folder,
    leaves: least(over)?.leaves ?? "all",
    above: least(over.filter((one) => one.line !== folder)),
    files: 128,
  };
}

const answer = (vm: SearchLeftOutVm, node: unknown): SearchLeftOutVm => ({
  ...vm,
  place: typeof node === "string" ? placeOf(vm, node) : null,
});

function changed(vm: SearchLeftOutVm, change: SearchLeftOutChange): void {
  vm.said = null;
  if (vm.fixed !== null) {
    vm.said = vm.fixed;
    return;
  }
  if (leftOutParam === "refused" && vm.domain === "neuradrive") {
    vm.said = "Not saved. Only the owner of this drive can change what it leaves out.";
    return;
  }
  if (change.kind === "maxMb") {
    if (change.maxMb < 1 || change.maxMb > 1024) {
      vm.said = "Not saved. The size must be a whole number of megabytes, 1 to 1024.";
      return;
    }
    vm.maxMb = change.maxMb;
  } else if (/^(99-)?temp(\/|$)/i.test(change.line)) {
    vm.said = "temp is never searched, and no setting changes that.";
    return;
  } else if (change.line.startsWith("/") || change.line.trim() === "") {
    vm.said = "Not saved. Name a folder of the drive, as files/code, or a tag, as tag:life/health.";
    return;
  } else {
    const rest = vm.lines.filter((one) => one.line !== change.line);
    vm.lines = change.leaves === "all" ? rest : [...rest, line(change.line, change.leaves)];
  }
  vm.from = "drive";
  if (leftOutParam === "offline") {
    vm.said = "Waiting. It is saved when this device is online.";
    return;
  }
  // The server's word comes a moment later.
  vm.said = "Saving…";
  vm.saving = true;
  setTimeout(() => {
    vm.said = null;
    vm.saving = false;
  }, 600);
}

export const leftOutMockHandlers: Record<string, (payload: Record<string, unknown>) => unknown> = {
  search_left_out: ({ domain, node }) =>
    DRIVES.filter((vm) => domain == null || vm.domain === domain).map((vm) => answer(vm, node)),
  search_leave_out: ({ domain, change, node }) => {
    const vm = DRIVES.find((one) => one.domain === domain);
    if (vm === undefined) return null;
    changed(vm, change as SearchLeftOutChange);
    return answer(vm, node);
  },
};
