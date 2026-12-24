/**
 * Places without keeper's shell (epic-journey-places): what each feature publishes, over the
 * fixture drives of `river-fixture.ts`, and a {@link PlacesPort} that keeps its doc in memory. The
 * tests and `dev/places-study.html` read it; the contract is `places/contract.ts`.
 */
import {
  NO_DOC,
  type PlacesChange,
  type PlacesDoc,
  type PlacesPort,
  type PlaceVm,
} from "@/components/graph-journey/places/contract";
import { NO_QUESTION } from "@/components/graph-journey/search-question";

const HQ = "https://hq.example";
const done = () => null;
const nowhere = { to: "elsewhere" as const, run: () => {} };

/** `now` is when the fixture's clocks are read: pass a fixed one in a test. */
export function placesFixture(now = Date.now()): PlaceVm[] {
  const drive = (domain: string) => ({ domain, server: HQ });
  return [
    {
      id: "recordings",
      title: "Recordings",
      icon: "mic",
      cloth: "red",
      folders: [],
      reading: {
        tone: "live",
        text: "Recording, 12 minutes 41 seconds",
        clock: { baseMs: 721_000, sinceMs: now - 40_000 },
        act: { id: "pause", label: "Pause recording", icon: "pause", run: done },
      },
      face: {
        lead: "Harbor call, into tgdrive › 40-media › recordings",
        acts: [
          { id: "finish", label: "Finish and save", icon: "stop", main: true, run: done },
          { id: "pause", label: "Pause", icon: "pause", run: done },
        ],
        rows: [
          {
            id: "r1",
            title: "Tuesday call",
            detail: "48 min",
            icon: "play",
            drive: drive("neuradrive"),
            target: nowhere,
          },
          {
            id: "r2",
            title: "Ferry office",
            detail: "On the server · 31 min",
            icon: "drive",
            drive: drive("tgdrive"),
          },
        ],
        empty: "Nothing recorded yet.",
        links: [
          {
            id: "into",
            verb: "Records into",
            title: "recordings",
            detail: "tgdrive › 40-media",
            icon: "folder",
            drive: drive("tgdrive"),
            target: nowhere,
          },
        ],
      },
      ties: [],
    },
    {
      id: "messages",
      title: "Messages",
      icon: "mail",
      cloth: "blue",
      folders: [],
      reading: { tone: "fresh", text: "3 unread", icon: "mail", onlyFresh: true },
      face: {
        acts: [{ id: "all", label: "Open Chats", icon: "arrow", run: done }],
        rows: [
          {
            id: "m1",
            title: "Nixi",
            detail: "Needs your answer: may I edit the brief?",
            icon: "agent",
            tone: "warn",
            fresh: true,
            atMs: now - 120_000,
            target: nowhere,
          },
          {
            id: "m2",
            title: "Ada",
            detail: "The dates are in the brief.",
            icon: "person",
            fresh: true,
            atMs: now - 3_600_000,
            target: nowhere,
          },
          {
            id: "m3",
            title: "Harbor pilots",
            detail: "I changed the pilot station note.",
            icon: "person",
            fresh: true,
            atMs: now - 7_200_000,
            target: nowhere,
          },
          {
            id: "m4",
            title: "Ferry office",
            detail: "Thank you.",
            icon: "person",
            atMs: now - 90_000_000,
            target: nowhere,
          },
        ],
        empty: "No messages yet.",
        links: [
          {
            id: "alerts",
            verb: "Raises",
            title: "Notifications",
            detail: "2 new",
            icon: "bell",
            target: { to: "place", id: "notifications" },
          },
        ],
      },
      ties: [],
    },
    {
      id: "settings",
      title: "Settings",
      icon: "gear",
      cloth: "green",
      folders: [],
      reading: { tone: "quiet", text: "This device", icon: "gear" },
      face: {
        acts: [],
        rows: [
          { id: "notifications", title: "Notifications", icon: "bell", target: nowhere },
          { id: "drives", title: "Drives", icon: "drive", target: nowhere },
          { id: "recording", title: "Recording", icon: "mic", target: nowhere },
        ],
        empty: "",
        links: [],
      },
      ties: [],
    },
    {
      id: "notifications",
      title: "Notifications",
      icon: "bell",
      cloth: "amber",
      folders: [],
      reading: { tone: "fresh", text: "2 new", icon: "bell", onlyFresh: true },
      face: {
        acts: [{ id: "see-all", label: "Mark all seen", icon: "check", run: done }],
        rows: [
          {
            id: "sync:conflict",
            title: "Two versions of Harbor project brief",
            detail: "Changed here and on another device.",
            icon: "conflict",
            tone: "warn",
            drive: drive("neuradrive"),
            fresh: true,
            atMs: now - 300_000,
            target: { to: "place", id: "sync" },
            acts: [{ id: "see", label: "Mark seen", icon: "check", run: done }],
          },
          {
            id: "recording:saved",
            title: "Tuesday call was saved",
            icon: "mic",
            drive: drive("neuradrive"),
            fresh: true,
            atMs: now - 900_000,
            target: { to: "place", id: "recordings" },
            acts: [{ id: "see", label: "Mark seen", icon: "check", run: done }],
          },
          {
            id: "update",
            title: "keeper 0.14.5 is ready",
            icon: "download",
            atMs: now - 86_400_000,
            target: nowhere,
          },
        ],
        empty: "Nothing needs you.",
        links: [
          {
            id: "sync",
            verb: "Reported by",
            inward: true,
            title: "Sync",
            detail: "2 conflicts",
            icon: "sync",
            target: { to: "place", id: "sync" },
          },
        ],
        note: "Seen is about you. A conflict stays open until its versions are resolved.",
      },
      ties: [],
    },
    {
      id: "sync",
      title: "Sync",
      icon: "sync",
      cloth: "jade",
      folders: [],
      reading: { tone: "warn", text: "2 conflicts", icon: "warning" },
      face: {
        lead: "Connected to hq.example",
        acts: [{ id: "now", label: "Sync now", icon: "sync", main: true, run: done }],
        rows: [
          {
            id: "tgdrive",
            title: "tgdrive",
            detail: "Up to date",
            icon: "check",
            drive: drive("tgdrive"),
            target: nowhere,
          },
          {
            id: "neuradrive",
            title: "neuradrive",
            detail: "2 conflicts",
            icon: "conflict",
            tone: "warn",
            drive: drive("neuradrive"),
            target: nowhere,
          },
          {
            id: "makidrive",
            title: "makidrive",
            detail: "Sending 3 files",
            icon: "upload",
            tone: "live",
            drive: drive("makidrive"),
            target: nowhere,
          },
        ],
        empty: "No drive is on this device.",
        links: [],
      },
      ties: [],
    },
    {
      id: "devices",
      title: "Devices",
      icon: "computer",
      cloth: "blue",
      folders: [],
      reading: { tone: "quiet", text: "Processor 34%", icon: "computer" },
      face: {
        lead: "Your devices, and what this one uses now. Only you see it, here.",
        acts: [],
        rows: [
          { id: "device:this", title: "laptop", detail: "This device", icon: "computer" },
          {
            id: "device:cpu",
            title: "Processor",
            detail: "34% in use",
            icon: "pulse",
            inset: true,
          },
          {
            id: "device:memory",
            title: "Memory",
            detail: "6.2 of 16 GB in use",
            icon: "memory",
            inset: true,
          },
          { id: "device:of:p", title: "phone", detail: "Shares no figures", icon: "computer" },
          { id: "device:of:o", title: "old laptop", detail: "Removed", icon: "computer" },
        ],
        empty: "",
        links: [],
        note: "Read 4 seconds ago.",
      },
      ties: [],
    },
    {
      id: "activity",
      title: "Activity",
      icon: "pulse",
      cloth: "plum",
      folders: [],
      reading: { tone: "live", text: "1 agent working", icon: "agent" },
      face: {
        acts: [],
        rows: [
          {
            id: "a1",
            title: "Nixi",
            detail: "Working on Harbor plan",
            icon: "agent",
            tone: "live",
            atMs: now - 30_000,
            target: nowhere,
          },
          { id: "cpu", title: "Processor", detail: "34%", icon: "pulse" },
          { id: "memory", title: "Memory", detail: "6.2 of 16 GB", icon: "memory" },
        ],
        empty: "Nothing runs now.",
        links: [],
        note: "Read 4 seconds ago.",
      },
      ties: [],
    },
  ];
}

export const FIRST_PINS: PlacesDoc["pins"] = [
  { kind: "place", id: "recordings" },
  { kind: "place", id: "messages" },
  { kind: "place", id: "settings" },
  { kind: "place", id: "notifications" },
  { kind: "search", id: "harbor" },
];

export function docFixture(now = Date.now()): PlacesDoc {
  return {
    ...NO_DOC,
    pins: [...FIRST_PINS],
    searches: [
      {
        id: "harbor",
        name: "harbor",
        question: { ...NO_QUESTION, text: "harbor" },
        savedAtMs: now - 86_400_000,
        known: [],
      },
    ],
  };
}

/** Apply `change` as `journey_places_change` does. */
export function changed(doc: PlacesDoc, change: PlacesChange): PlacesDoc {
  const pins = [...doc.pins];
  switch (change.kind) {
    case "pin":
      pins[change.slot] = change.pin;
      return { ...doc, pins };
    case "unpin":
      pins[change.slot] = null;
      return { ...doc, pins };
    case "keepSearch": {
      const others = doc.searches.filter(({ id }) => id !== change.search.id);
      return { ...doc, searches: [...others, change.search] };
    }
    case "forgetSearch":
      return {
        ...doc,
        pins: pins.map((pin) => (pin?.kind === "search" && pin.id === change.id ? null : pin)),
        searches: doc.searches.filter(({ id }) => id !== change.id),
      };
    case "see":
      return {
        ...doc,
        seen: {
          ...doc.seen,
          ...Object.fromEntries(change.notices.map((id) => [id, change.atMs])),
        },
      };
  }
}

/** A port over memory: `places` as given, the doc changed as keeper would change it. */
export function placesPort(
  places: readonly PlaceVm[] = placesFixture(),
  doc: PlacesDoc | null = docFixture(),
): PlacesPort & { changes: PlacesChange[]; publish(next: readonly PlaceVm[]): void } {
  let feeds = places;
  let kept = doc;
  const heard = new Set<() => void>();
  const say = () => {
    for (const one of heard) one();
  };
  const subscribe = (changed: () => void) => {
    heard.add(changed);
    return () => heard.delete(changed);
  };
  const changes: PlacesChange[] = [];
  return {
    changes,
    publish(next) {
      feeds = next;
      say();
    },
    doc: { get: () => kept, subscribe },
    feeds: { get: () => feeds, subscribe },
    async change(change) {
      changes.push(change);
      if (kept !== null) kept = changed(kept, change);
      say();
    },
  };
}
