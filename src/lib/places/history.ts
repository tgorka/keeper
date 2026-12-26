/**
 * Where the person was on the river map, as this window holds it (MW/AD-5): how Rust's document reads
 * here, and what a change makes of it. When it is read and sent is `keep.ts`'s.
 */
import type {
  HistoryChange,
  HistoryDoc,
  HistoryVisit,
} from "@/components/graph-journey/places/contract";
import { journeyHistoryChange, journeyHistoryGet, journeyHistoryWatch } from "@/lib/ipc/client";
import type { JourneyHistoryVm } from "@/lib/ipc/gen/JourneyHistoryVm";
import { type Kept, keep } from "./keep";
import { isQuestion } from "./kept";

/** `vm` as the map's document; a visit to a question that cannot be asked is left out of it. */
function historyDoc(vm: JourneyHistoryVm): HistoryDoc {
  if (!Array.isArray(vm?.visits)) throw new Error("the history of the map does not read");
  return {
    off: vm.off,
    visits: vm.visits.flatMap(({ what, title, atMs }): HistoryVisit[] => {
      if (what.kind !== "search") return [{ what, title, atMs }];
      const { question } = what;
      return isQuestion(question) ? [{ what: { kind: "search", question }, title, atMs }] : [];
    }),
  };
}

/** `doc` after `change`, as `keeper_settings::journey_history` makes it, without its bounds. */
export function walked(doc: HistoryDoc, change: HistoryChange): HistoryDoc {
  switch (change.kind) {
    case "visit": {
      if (doc.off) return doc;
      const [last, ...before] = doc.visits;
      const again =
        last !== undefined && JSON.stringify(last.what) === JSON.stringify(change.visit.what);
      return { ...doc, visits: [change.visit, ...(again ? before : doc.visits)] };
    }
    case "remove":
      return { ...doc, visits: doc.visits.filter(({ atMs }) => atMs !== change.atMs) };
    case "empty":
      return { ...doc, visits: [] };
    case "turn":
      return { off: change.off, visits: change.off ? [] : doc.visits };
  }
}

/** One window's hold of it; keeper has one, a test makes its own. */
export const keepHistory = (): Kept<HistoryDoc, HistoryChange> =>
  keep({
    scope: "journey.history",
    get: () => journeyHistoryGet(),
    send: (change: HistoryChange) => journeyHistoryChange(change),
    watch: (changed) => journeyHistoryWatch(changed),
    read: historyDoc,
    applied: walked,
  });

export const keptHistory = keepHistory();
