/**
 * People on the river map (D-53, companion E05 S6): the person notes of a drive, and of the one
 * chosen the note, the rooms its addresses lead to, the sessions that list it and their
 * conversations. Each opens where it is read; nothing is sent from here.
 *
 * A note says who somebody is, and anybody with write access to its drive may have changed it. So a
 * name taken from one never stands without the address it leads to, and people of two drives are
 * never one, whatever their notes say.
 *
 * {@link peopleVm} is the whole of what the place says, over plain values. {@link PeoplePlace} reads
 * the store (`people/store.ts`): once for whether a drive here holds anybody, and after that only
 * while a person can see the place.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceIcon,
  PlaceLink,
  PlaceNodeRef,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import { companionShell } from "@/lib/contributions/journey-shell";
import { type CoreWatch, coreClient } from "@/lib/core";
import { NOTHING_TO_KEEP } from "@/lib/field-marks";
import type { HandleKindVm } from "@/lib/ipc/gen/HandleKindVm";
import { nodeLink } from "@/lib/links/keeper-link";
import { openKeeperLink } from "@/lib/links/open-link";
import { openRoom } from "@/lib/open-room";
import type { HandleRooms, Person, RoomRef } from "@/lib/people/contract";
import {
  isUnusual,
  logCode,
  PEOPLE_MOST,
  plain,
  shortAddress,
  spelling,
} from "@/lib/people/people";
import {
  type About,
  chooseDrive,
  choosePerson,
  type DrivePeople,
  HANDLES_MOST,
  lookForPeople,
  narrowPeople,
  type PeopleState,
  peopleStore,
  readAbout,
  showPeople,
} from "@/lib/people/store";
import { accountStatusStore } from "@/lib/stores/account-status";
import { useAccountsStore } from "@/lib/stores/accounts";
import { useCompanion } from "@/lib/stores/companion";
import { loadingPlace, PEOPLE_SIGN } from "./later";
import { publishedStore, publishPlace } from "./published";
import { useSeen } from "./views-here";

const ID = PEOPLE_SIGN.id;
const MESSAGES = "messages";

export interface PeopleGo {
  drive(domain: string): void;
  person(person: Person | null): void;
  narrow(name: string): void;
  room(room: RoomRef): void;
  /** Open the companion window at a conversation. */
  conversation(threadId: string): void;
  file(link: string): Promise<string | null>;
  copy(address: string): Promise<string | null>;
  /** Read again: the drives, and what is known of the person chosen. */
  again(): Promise<null>;
}

export interface PeoplePlaceState extends PeopleState {
  /** The person's own chat accounts: their id, the address each is, and whether it is up. */
  accounts: readonly { accountId: string; userId: string; up: boolean }[];
  /** What Messages says now; `null` while it is not on the map. */
  messages: string | null;
  go: PeopleGo;
}

const counted = (n: number, one: string, many = `${one}s`) =>
  `${n.toLocaleString()} ${n === 1 ? one : many}`;

/** The longest a name is beside its address: a longer one would leave that no room. */
const NAME_MOST = 48;
function nameOf({ name }: Person): string {
  const letters = [...plain(name).trim()];
  if (letters.length === 0) return "Somebody without a name";
  return letters.length > NAME_MOST
    ? `${letters.slice(0, NAME_MOST - 1).join("")}…`
    : letters.join("");
}

const linkOf = ({ domain, node }: Person) => nodeLink(domain, node);

/** Letters without their case and marks: `Zolw` finds `Żółw` as far as its marks go. */
const bare = (text: string) =>
  text.normalize("NFD").replace(/\p{M}/gu, "").replace(/ł/gi, "l").toLocaleLowerCase();

const hasPeople = ({ people }: DrivePeople) => people.length > 0;
/** Why nobody knows whether there is anybody more: the drives, or each that could not be read. */
const unreadOf = ({ drives, failed }: Pick<PeopleState, "drives" | "failed">): string[] => [
  ...(failed !== null && drives === null ? [failed] : []),
  ...(drives ?? []).flatMap((drive) => (drive.failed === null ? [] : [drive.failed])),
];
/** Whether there is a place: a drive on this device holds a person, or may and was not read. */
const peopleHere = (state: Pick<PeopleState, "drives" | "failed">): boolean =>
  (state.drives?.some(hasPeople) ?? false) || unreadOf(state).length > 0;

/** The drive whose people are listed: the one chosen, else the first that has any. */
function driveShown({ drives, domain, chosen }: PeopleState): DrivePeople | undefined {
  const wanted = chosen?.domain ?? domain;
  return drives?.find((drive) => drive.domain === wanted) ?? drives?.find(hasPeople);
}

// ── The list ─────────────────────────────────────────────────────────────────────────────────

/** How many addresses a row of the list says, of those it counts. */
const SAID = 3;

const personNodeRef = (person: Person, server: string | undefined): PlaceNodeRef | undefined =>
  server === undefined || server === ""
    ? undefined
    : { server, domain: person.domain, nodeId: person.node, title: nameOf(person) };

function listRows({ people, server }: DrivePeople, name: string, go: PeopleGo): PlaceRow[] {
  const words = bare(name).split(/\s+/).filter(Boolean);
  const found = people.filter((person) => {
    const called = bare(person.name);
    return words.every((word) => called.includes(word));
  });
  return found.map((person) => {
    const { handles } = person;
    // How many comes first: at the end it would be the first thing cut.
    const many = handles.length > 1 ? `${handles.length} addresses: ` : "";
    const said = `${many}${handles.slice(0, SAID).map(shortAddress).join(", ")}`;
    return {
      id: `person:${person.domain}/${person.node}`,
      title: nameOf(person),
      detail: said || "No address",
      icon: "person",
      drive: { domain: person.domain, server },
      nodeRef: personNodeRef(person, server),
      target: { to: "elsewhere", run: () => go.person(person) },
    };
  });
}

// ── One person ───────────────────────────────────────────────────────────────────────────────

const KIND: Record<HandleKindVm, string> = {
  matrix: "Matrix",
  mail: "Mail",
  slack: "Slack",
  discord: "Discord",
  unknown: "keeper does not read this address",
};

/** What a handle's row says of the rooms it leads to. */
function handleSays(
  { kind, address, rooms, unread, unproven }: HandleRooms,
  accounts: PeoplePlaceState["accounts"],
): string {
  if (kind === "unknown") return KIND.unknown;
  if (kind === "mail") return "Mail, which keeper does not send";
  const found =
    accounts.length === 0
      ? "no chat account is on this device"
      : rooms.length > 0
        ? counted(rooms.length, "room")
        : accounts.some(({ userId }) => userId === address)
          ? "your own address"
          : unread > 0 || unproven > 0 || accounts.some(({ up }) => !up)
            ? "no room found so far"
            : "no room with this address";
  return `${KIND[kind]}, ${found}`;
}

function handleRows(
  person: Person,
  { rooms }: About,
  { accounts, go }: PeoplePlaceState,
): PlaceRow[] {
  const copy = (address: string): PlaceAct => ({
    id: "copy",
    label: "Copy address",
    run: () => go.copy(address),
  });
  if (rooms.value === null) {
    return person.handles.slice(0, HANDLES_MOST).map((handle, at) => ({
      id: `handle:${at}`,
      title: shortAddress(handle),
      detail: rooms.failed ?? "Looking for rooms",
      icon: rooms.failed === null ? "person" : "warning",
      tone: rooms.failed === null ? undefined : "warn",
      acts: [copy(handle)],
    }));
  }
  return rooms.value.flatMap((read, at): PlaceRow[] => {
    const address = shortAddress(read.address);
    const unusual = isUnusual(read.address);
    const icon: PlaceIcon =
      unusual || read.kind === "unknown" ? "warning" : read.kind === "mail" ? "mail" : "person";
    const lines = spelling(read.address);
    const says = handleSays(read, accounts);
    return [
      {
        id: `handle:${at}`,
        title: address,
        detail: unusual ? `Unusual letters, ${says}` : says,
        icon,
        tone: unusual ? "warn" : undefined,
        acts: [copy(read.address)],
      },
      // The whole of it stands right under what copies it and over the rooms it opens, wherever the
      // row above cannot show it.
      ...(lines.length < 2 && !unusual ? [] : lines).map(
        (line, n): PlaceRow => ({
          id: `spelled:${at}:${n}`,
          title: line,
          detail:
            lines.length < 2 ? "As it is spelled" : `As it is spelled, ${n + 1} of ${lines.length}`,
          inset: true,
        }),
      ),
      ...read.rooms.map((room): PlaceRow => {
        const own = accounts.find(({ accountId }) => accountId === room.accountId);
        const said = [
          room.direct ? `Chat with ${address}` : "Room",
          room.network === null ? null : plain(room.network),
          accounts.length > 1 && own !== undefined ? `as ${own.userId}` : null,
        ];
        return {
          id: `room:${at}:${room.accountId}:${room.roomId}`,
          title: plain(room.name),
          detail: said.filter(Boolean).join(", "),
          icon: "mail",
          inset: true,
          target: {
            to: "elsewhere",
            run: () => go.room({ accountId: room.accountId, roomId: room.roomId }),
          },
        };
      }),
      ...(read.unread === 0
        ? []
        : [
            {
              id: `unread:${at}`,
              title: `${counted(read.unread, "more room")} may have them`,
              detail: "This device does not know enough of them",
              icon: "warning" as const,
              inset: true,
            },
          ]),
      ...(read.unproven === 0
        ? []
        : [
            {
              id: `unproven:${at}`,
              title: `${counted(read.unproven, "room")} with a like name`,
              detail: "Nothing there shows that it is them",
              icon: "warning" as const,
              inset: true,
            },
          ]),
    ];
  });
}

/** The row a part stands under: how many it has, that none is there, or why nobody knows. */
function headRow(
  id: string,
  title: string,
  icon: PlaceIcon,
  { failed, count, none }: { failed: string | null; count: number | null; none: string },
): PlaceRow {
  if (failed !== null) return { id, title, detail: failed, icon: "warning", tone: "warn" };
  const detail = count === null ? "Reading" : count === 0 ? none : count.toLocaleString();
  return { id, title, detail, icon };
}

function sessionRows(
  { sessions: { value, failed } }: About,
  domain: string,
  server: string | undefined,
): PlaceRow[] {
  const none = "No session lists them";
  return [
    headRow("sessions", "Sessions", "folder", { failed, count: value?.length ?? null, none }),
    ...(value ?? []).map((session): PlaceRow => {
      const title = plain(session.title).trim() || "Untitled session";
      return {
        id: `session:${session.domain}/${session.node}`,
        title,
        detail: session.active ? "Active session" : "Archived session",
        icon: "folder",
        inset: true,
        nodeRef:
          server !== undefined && server !== "" && session.domain === domain
            ? { server, domain: session.domain, nodeId: session.node, title }
            : undefined,
        target: { to: "node", link: nodeLink(session.domain, session.node) },
      };
    }),
  ];
}

function conversationRows({ conversations }: About, go: PeopleGo): PlaceRow[] {
  // The companion is off: nothing was asked, and nothing is said of it.
  if (conversations === null) return [];
  const { value, failed } = conversations;
  const none = value?.more ? "None among the newest" : "None that is active or settled";
  const count = value?.rows.length ?? null;
  return [
    headRow("conversations", "Conversations", "agent", { failed, count, none }),
    ...(value?.rows ?? []).map(({ id, title, project, updatedAtMs, saved }): PlaceRow => {
      return {
        id: `thread:${id}`,
        title: title.trim() || "Untitled conversation",
        detail: `Conversation in ${project.title.trim() || project.folder || "a project"}`,
        icon: "agent",
        inset: true,
        atMs: updatedAtMs,
        target: { to: "elsewhere", run: () => go.conversation(id) },
        acts:
          saved === null
            ? []
            : [{ id: "file", label: "Open file", icon: "file", run: () => go.file(saved) }],
      };
    }),
  ];
}

/** The addresses a person's name stands beside: as Rust read them, until then as written. */
const addressesOf = (person: Person, { rooms }: About): string[] =>
  (rooms.value?.map(({ address }) => address) ?? person.handles.slice(0, HANDLES_MOST)).map(
    shortAddress,
  );

function personFace(person: Person, state: PeoplePlaceState) {
  const { about, go } = state;
  const name = nameOf(person);
  const addresses = addressesOf(person, about);
  const from = state.drives?.find(({ domain }) => domain === person.domain);
  const server = from?.server;
  const away = state.accounts.filter(({ up }) => !up).map(({ userId }) => userId);
  const drive = { domain: person.domain, server };
  const nodeRef = personNodeRef(person, server);
  const target = { to: "node" as const, link: linkOf(person) };
  const failed = [about.rooms, about.sessions, about.conversations].some((one) => one?.failed);
  const acts: PlaceAct[] = [
    { id: "people", label: "All people", icon: "person", run: () => void go.person(null) },
  ];
  if (failed || from?.failed) {
    acts.push({ id: "again", label: "Try again", icon: "sync", run: go.again });
  }
  const note = [
    "Rooms of more than 20 people are not listed.",
    about.rooms.value?.some(({ unread }) => unread > 0)
      ? "Some rooms could not be read: more may be theirs."
      : null,
    away.length > 0 ? `Not looked through, as it is not up yet: ${away.join(", ")}.` : null,
    from?.failed ?? null,
    person.handles.length > HANDLES_MOST
      ? `Only the first ${HANDLES_MOST} of ${counted(person.handles.length, "address", "addresses")} are read.`
      : null,
    about.conversations?.value?.more ? "Only the newest conversations were looked through." : null,
  ];
  const link: PlaceLink = {
    id: "note",
    verb: "Shows",
    title: name,
    detail: addresses[0] ?? "No address",
    icon: "file",
    drive,
    nodeRef,
    target,
  };
  return {
    nodeRef,
    lead:
      addresses.length === 0
        ? `${name}, whose note has no address.`
        : `${name}${addresses.length > 1 ? `, ${addresses.length} addresses` : ""}: ${addresses.join(", ")}`,
    acts,
    rows: [
      {
        id: "note",
        title: "Their note",
        detail: about.path === null ? `In ${person.domain}` : plain(about.path),
        icon: "file" as const,
        drive,
        nodeRef,
        target,
      },
      ...handleRows(person, about, state),
      ...sessionRows(about, person.domain, server),
      ...conversationRows(about, go),
    ],
    note: note.filter((part) => part !== null).join(" "),
    link,
  };
}

// ── The place ────────────────────────────────────────────────────────────────────────────────

/** What People is on the map now; `null` while no drive on this device holds a person. */
export function peopleVm(state: PeoplePlaceState): PlaceVm | null {
  const { chosen, name, messages, go } = state;
  if (!peopleHere(state)) return null;

  const drives = state.drives ?? [];
  const shown = driveShown(state);
  const total = drives.reduce((sum, { people }) => sum + people.length, 0);
  const over = drives.some(({ more }) => more);
  const unread = unreadOf(state);
  const tryAgain: PlaceAct = { id: "again", label: "Try again", icon: "sync", run: go.again };
  const place = {
    ...PEOPLE_SIGN,
    folders: [],
    reading: {
      tone: "quiet" as const,
      text: over
        ? `Over ${counted(total, "person", "people")}`
        : counted(total, "person", "people"),
      icon: "person" as const,
    },
  };
  const toMessages: PlaceLink[] =
    messages === null
      ? []
      : [
          {
            id: MESSAGES,
            verb: "Write in",
            title: "Messages",
            detail: messages,
            icon: "mail",
            target: { to: "place", id: MESSAGES },
          },
        ];

  if (chosen !== null) {
    const { link, ...face } = personFace(chosen, state);
    return {
      ...place,
      face: { ...face, empty: "", links: [link, ...toMessages] },
      ties: [{ link: linkOf(chosen), verb: "Shows" }],
    };
  }

  if (shown === undefined || total === 0) {
    // Nobody is known, and it is not known that there is nobody.
    return {
      ...place,
      reading: { tone: "warn", text: "Not checked", icon: "warning" },
      face: { lead: null, acts: [tryAgain], rows: [], empty: unread.join(" "), links: toMessages },
      ties: [],
    };
  }

  const rows = listRows(shown, name, go);
  const offered = drives.filter((drive) => hasPeople(drive) || drive.failed !== null);
  const note = [
    ...unread,
    shown.more
      ? `${shown.domain} has more people than keeper lists: these are of the first ${PEOPLE_MOST.toLocaleString()}.`
      : null,
  ].filter((part) => part !== null);
  return {
    ...place,
    face: {
      lead: null,
      choices:
        offered.length < 2
          ? []
          : [
              {
                id: "drive",
                label: "Drive",
                value: shown.domain,
                options: offered.map(({ domain, server, people, failed }) => ({
                  id: domain,
                  label:
                    people.length === 0 ? domain : `${domain} ${people.length.toLocaleString()}`,
                  drive: { domain, server },
                  off: people.length === 0 ? failed : null,
                })),
                choose: go.drive,
              },
            ],
      fields: [
        {
          id: "name",
          label: "Name",
          value: name,
          placeholder: "Find by name",
          change: go.narrow,
          typed: NOTHING_TO_KEEP,
        },
      ],
      acts: unread.length > 0 ? [tryAgain] : [],
      rows,
      total: shown.people.length,
      empty:
        shown.people.length === 0
          ? (shown.failed ?? `Nobody is listed in ${shown.domain}.`)
          : `Nobody in ${shown.domain} is called that.`,
      links: toMessages,
      note: note.length === 0 ? null : note.join(" "),
    },
    ties: [],
  };
}

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

const NOT_OPENED = "The companion window did not open.";

const go: PeopleGo = {
  drive: chooseDrive,
  person: choosePerson,
  narrow: narrowPeople,
  room: openRoom,
  conversation(threadId) {
    companionShell.open({ threadId }).then(
      (opened) => opened || toast(NOT_OPENED),
      (raw: unknown) => {
        logCode("places.people.open")(raw);
        toast.error(NOT_OPENED);
      },
    );
  },
  file: async (link) =>
    (await openKeeperLink(link)) ? null : "The saved file is not on this device.",
  async copy(address) {
    try {
      await navigator.clipboard.writeText(address);
      return null;
    } catch (raw: unknown) {
      logCode("places.people.copy")(raw);
      return "The address could not be copied.";
    }
  },
  async again() {
    await lookForPeople();
    const { chosen } = peopleStore.getState();
    if (chosen !== null) await readAbout(chosen);
    return null;
  },
};

/** A burst of changes is one read, this long after its first. */
export const CHANGED_WAIT_MS = 3_000;
/** The least between two looks of a person who comes back to a keeper without the place. */
export const LOOK_AGAIN_MS = 10_000;

/** Hear of each change to the graphs of `drives`, until the answer is called. */
function watchDrives(
  drives: readonly Pick<DrivePeople, "server" | "domain">[],
  changed: () => void,
) {
  let timer: ReturnType<typeof setTimeout> | null = null;
  const onEvent = () => {
    timer ??= setTimeout(() => {
      timer = null;
      changed();
    }, CHANGED_WAIT_MS);
  };
  const watches = drives.map(({ server, domain }): CoreWatch => {
    const watch = coreClient().watch("graph.watch", { target: { server, domain } }, { onEvent });
    // Without a watch the people stand as they were read, until the place is looked at again.
    watch.started.catch(logCode("places.people.watch"));
    return watch;
  });
  return () => {
    if (timer !== null) clearTimeout(timer);
    for (const watch of watches) watch.stop();
  };
}

const LOADING = loadingPlace(PEOPLE_SIGN);

/** Back's own control at the head of the map (`visit-controls.tsx`). */
const BACK = '[aria-keyshortcuts^="Alt+ArrowLeft"]';

/** Whether `event` is the map's Back: its control, `Alt ←`, `[` or the mouse's own button (`keys.ts`). */
function isBack(event: Event): boolean {
  const { target } = event;
  if (!(target instanceof Element) || event.defaultPrevented) return false;
  if (event.type === "click") return target.closest(BACK) !== null;
  const { ctrlKey, metaKey, shiftKey, altKey } = event as KeyboardEvent | MouseEvent;
  if (ctrlKey || metaKey || shiftKey) return false;
  if (event instanceof MouseEvent) return !altKey && event.button === 3;
  const { key, isComposing } = event as KeyboardEvent;
  if (isComposing || target.matches("input, textarea, select, [contenteditable]")) return false;
  return altKey ? key === "ArrowLeft" : key === "[";
}

/**
 * Back leaves a chosen person before it leaves the place. The person is a state of this feed and not
 * a visit of the map's, which would step past them; so while one stands on the stone, the map's Back
 * is heard here first, once, and leads to the list. The map is asked for nothing it does not draw.
 */
function useBack(chosen: boolean): void {
  useEffect(() => {
    if (!chosen) return;
    const hear = (event: Event) => {
      if (!isBack(event)) return;
      const map = (event.target as Element).closest(".journey-view");
      const stone = map?.querySelector(`[data-place-stone="${ID}"]`);
      // Under the list of all places the first Back is that list's.
      if (stone == null || stone.closest("[inert]") !== null) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      choosePerson(null);
    };
    const kinds = ["click", "keydown", "mouseup"] as const;
    for (const kind of kinds) window.addEventListener(kind, hear, true);
    return () => {
      for (const kind of kinds) window.removeEventListener(kind, hear, true);
    };
  }, [chosen]);
}

/** Publishes People while the map is on screen and a drive on this device holds a person. */
export function PeoplePlace() {
  const state = useStore(peopleStore);
  const signedIn = useAccountsStore((s) => s.accounts);
  const statuses = useStore(accountStatusStore, (s) => s.statuses);
  // An account keeper has heard nothing of is not up: Rust looks through the others alone.
  const accounts = useMemo(
    () =>
      signedIn.map(({ accountId, userId }) => {
        return { accountId, userId, up: statuses[accountId] !== undefined };
      }),
    [signedIn, statuses],
  );
  const companionOn = useCompanion((s) => s.on);
  const messages = useStore(
    publishedStore,
    (s) => s.places.find(({ id }) => id === MESSAGES)?.reading.text ?? null,
  );
  const seen = useSeen(ID);
  const { chosen, drives } = state;
  const here = peopleHere(state);
  /** The first look ended, whatever it found: until then nobody knows whether there is a place. */
  const [looked, setLooked] = useState(drives !== null);
  /** Rises when a drive said that it changed. */
  const [changed, setChanged] = useState(0);

  // First of all: what is read below is read only for somebody who sees it.
  useEffect(() => {
    showPeople(seen);
    return () => showPeople(false);
  }, [seen]);
  useBack(chosen !== null);

  // Coming to the map is asking whether there is a place; seeing it again, whether it still is so.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `changed` is the ask to read again.
  useEffect(() => {
    if (!seen && peopleStore.getState().drives !== null) return;
    void lookForPeople().finally(() => setLooked(true));
  }, [seen, changed]);

  const held = JSON.stringify((drives ?? []).map(({ server, domain }) => ({ server, domain })));
  useEffect(() => {
    if (!seen) return;
    return watchDrives(JSON.parse(held), () => setChanged((n) => n + 1));
  }, [seen, held]);

  // The person's note, rooms, sessions and conversations: read as they are chosen, and again when
  // the place is seen again or an account came up or went. A drive that changed and the companion
  // move nobody into a room, so those are left alone then.
  const wants = seen ? chosen : null;
  const account = JSON.stringify(accounts);
  const read = useRef<unknown[]>([]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each is the ask to read again.
  useEffect(() => {
    const [person, before] = read.current;
    read.current = [wants, account];
    if (wants !== null) void readAbout(wants, person !== wants || before !== account);
  }, [wants, changed, account, companionOn]);

  // A note about somebody may have been written since: asked when the person comes back to keeper,
  // and only where the place is missed.
  useEffect(() => {
    if (here) return;
    let lastMs = Date.now();
    const again = () => {
      if (document.visibilityState === "hidden" || Date.now() - lastMs < LOOK_AGAIN_MS) return;
      lastMs = Date.now();
      void lookForPeople();
    };
    window.addEventListener("focus", again);
    document.addEventListener("visibilitychange", again);
    return () => {
      window.removeEventListener("focus", again);
      document.removeEventListener("visibilitychange", again);
    };
  }, [here]);

  const vm = useMemo(() => {
    const { about } = state;
    // Switched off, it is not spoken of from that moment, whatever was read before.
    const said = companionOn === false ? { ...about, conversations: null } : about;
    return peopleVm({ ...state, about: said, accounts, messages, go });
  }, [state, companionOn, accounts, messages]);
  useEffect(() => publishPlace(ID, vm ?? (looked ? null : LOADING)), [vm, looked]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
