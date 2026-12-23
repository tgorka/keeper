/**
 * The People place for the places study (`/dev/places-study.html?stone=people`), as its feed makes it
 * from a fixture. Every person is invented.
 *
 * `person` chooses one by the first word of their name (`ada`, `cy`, `dot`), `drive` the drive
 * (`harbor`, `family`), `name` narrows the list, and `people` names a state: `reading`, `failed` (no
 * part of a person could be read), `off` (the companion is off), `drive` (a drive could not be read).
 */
import { useState } from "react";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import type { Person, SessionLinks } from "@/lib/people/contract";
import { peopleUnread } from "@/lib/people/people";
import {
  type About,
  CONVERSATIONS_UNKNOWN,
  type DrivePeople,
  NOTHING_KNOWN,
  ROOMS_UNREAD,
  SESSIONS_UNREAD,
} from "@/lib/people/store";
import { type PeopleGo, peopleVm } from "@/lib/places/people";
import { companionProject, companionThread } from "../companion-fixture";
import { peopleRoomsFake } from "./people";

const SERVER = "https://hq.example";
const person = (domain: string, name: string, handles: string[]): Person => ({
  domain,
  node: `n-${name.split(" ")[0].toLowerCase()}`,
  name,
  handles,
});
const drive = (domain: string, people: Person[], failed: string | null = null): DrivePeople => ({
  server: SERVER,
  domain,
  people,
  more: false,
  failed,
});

const ADA = [
  "matrix:u/ada:example.org",
  "slack:T0HARBOR/U0ADA",
  "mailto:ada@example.org",
  "harbour radio 12",
];
const HARBOR = [
  person("harbor", "Ada Nowak", ADA),
  person("harbor", "Bo Lindqvist", ["matrix:u/bo:example.org"]),
  // Somebody changed this note: Cy's name stands beside Bo's address.
  person("harbor", "Cy Okafor", ["matrix:u/bo:example.org"]),
  person("harbor", "Dot", []),
  // The address of somebody else, spelled to look like Ada's.
  person("harbor", "Eda", ["matrix:u/\u0430da:example.org"]),
  ...["Ewa", "Femi", "Gro", "Hugo", "Ines", "Jun", "Kaya", "Lars"].map((name) =>
    person("harbor", `${name} of the pier`, [`${name.toLowerCase()}@example.org`]),
  ),
];
/** The same person in another drive is another person. */
const FAMILY = [person("family", "Ada Nowak", ADA.slice(0, 1))];

const session = (domain: string, title: string, active: boolean): SessionLinks => ({
  domain,
  node: `s-${title.toLowerCase().replace(/ /g, "-")}`,
  title,
  active,
  rooms: [],
  people: ["people/ada.md"],
  projects: [],
});

function aboutOf({ domain, name, handles }: Person, scene: string | null): About {
  if (scene === "reading")
    return { ...NOTHING_KNOWN, conversations: { value: null, failed: null } };
  if (scene === "failed") {
    return {
      path: null,
      rooms: { value: null, failed: ROOMS_UNREAD },
      sessions: { value: null, failed: SESSIONS_UNREAD },
      conversations: { value: null, failed: CONVERSATIONS_UNKNOWN },
    };
  }
  const now = Date.now();
  const rows = [
    companionThread("t-dates", { title: "Move the opening dates", updatedAtMs: now - 120_000 }),
    companionThread("t-signs", {
      title: "Signs for the north pier",
      updatedAtMs: now - 90_000_000,
      saved: "keeper://d/harbor/path/60-sessions/active/harbor-plan/conversations/signs.md",
    }),
  ];
  const [ada, inHarbor] = [name.startsWith("Ada"), domain === "harbor"];
  const recipes = companionThread("t-recipes", {
    title: "Collect the recipes",
    project: companionProject("recipes", "Recipes", "recipes"),
    updatedAtMs: now - 400_000,
  });
  const sessions = !ada
    ? []
    : inHarbor
      ? [session(domain, "Harbor plan", true), session(domain, "Ferry timetable", false)]
      : [session(domain, "Recipes", true)];
  return {
    path: `people/${name.split(" ")[0].toLowerCase()}.md`,
    rooms: { value: peopleRoomsFake(handles), failed: null },
    sessions: { value: sessions, failed: null },
    conversations:
      scene === "off"
        ? null
        : { value: { rows: !ada ? [] : inHarbor ? rows : [recipes], more: false }, failed: null },
  };
}

export function usePeoplePlace(): PlaceVm | null {
  const params = new URLSearchParams(window.location.search);
  const scene = params.get("people");
  const drives = [
    drive("harbor", HARBOR),
    drive("family", FAMILY),
    ...(scene === "drive" ? [drive("club", [], peopleUnread("club"))] : []),
  ];
  const [domain, setDomain] = useState(params.get("drive") ?? "harbor");
  const [name, setName] = useState(params.get("name") ?? "");
  const [chosen, setChosen] = useState<Person | null>(() => {
    const wanted = params.get("person")?.toLowerCase();
    const people = drives.find((one) => one.domain === domain)?.people ?? [];
    if (wanted === undefined) return null;
    return people.find((one) => one.name.toLowerCase().startsWith(wanted)) ?? null;
  });
  const nothing = async () => null;
  const go: PeopleGo = {
    drive: setDomain,
    person: setChosen,
    narrow: setName,
    room: () => {},
    conversation: () => {},
    file: nothing,
    copy: nothing,
    again: nothing,
  };
  return peopleVm({
    domain,
    chosen,
    name,
    drives,
    failed: null,
    about: chosen === null ? NOTHING_KNOWN : aboutOf(chosen, scene),
    accounts: [{ accountId: "acct-1", userId: "@me:example.org", up: true }],
    messages: "3 unread",
    go,
  });
}
