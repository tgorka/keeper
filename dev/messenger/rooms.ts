/**
 * Group rooms and their people in the browser rig (Companion E05 S4). Every room of the rig has the
 * same people; `?people=` says what the account may do there: `admin` (the default), `member`,
 * `bridged`, or `many`, a room of 500. The rig's server refuses whatever names `@refused:…`.
 */
import type { IpcError } from "@/lib/ipc/client";
import type { RoomCreatedVm } from "@/lib/ipc/gen/RoomCreatedVm";
import type { RoomPeopleVm } from "@/lib/ipc/gen/RoomPeopleVm";
import type { RoomPersonVm } from "@/lib/ipc/gen/RoomPersonVm";
import type { Handlers } from "./shape";

const asked = () =>
  typeof window === "undefined" ? null : new URLSearchParams(window.location.search).get("people");

const refuse = (message: string, retriable = false) =>
  Promise.reject({
    code: retriable ? "sendFailed" : "unsupported",
    message,
    accountId: null,
    retriable,
  } satisfies IpcError);

const person = (userId: string, name: string, more: Partial<RoomPersonVm> = {}): RoomPersonVm => ({
  userId,
  name,
  handle: `matrix:u/${userId.slice(1)}`,
  role: "member",
  invited: false,
  own: false,
  removable: true,
  ...more,
});

function peopleOf(kind: string | null): RoomPersonVm[] {
  const few = [
    person("@harness:example.org", "Harness", { role: "admin", own: true, removable: false }),
    person("@marta:example.org", "Marta", { role: "moderator" }),
    person(
      "@a.very.long.address.of.somebody:matrix.another-server.example",
      "Somebody whose name is long too",
    ),
    person("@refused:example.org", "Rae"),
    person("@olek:another.example", "Olek", { invited: true }),
  ];
  const more = Array.from({ length: kind === "many" ? 495 : 0 }, (_, n) =>
    person(`@p${n}:example.org`, `Person ${String(n).padStart(3, "0")}`),
  );
  const all = [...few, ...more];
  if (kind !== "member" && kind !== "bridged") return all;
  return all.map((one) => ({
    ...one,
    role: one.own ? "member" : one.role,
    removable: false,
  }));
}

let people: RoomPersonVm[] | null = null;
let name: string | null = "Friday plans";
let made = 0;

export const roomHandlers: Handlers = {
  room_create: async ({ accountId, name: called, people: named }) => {
    const wrong = (named as string[]).find((address) => !/^@[^:\s]+:.+/.test(address));
    if (wrong !== undefined) {
      return refuse(`“${wrong}” is not a Matrix id like @name:server. No group was made.`);
    }
    await new Promise((resolve) => setTimeout(resolve, 300));
    made += 1;
    name = String(called);
    return {
      accountId: String(accountId),
      roomId: `!made${made}:example.org`,
      refused: (named as string[])
        .filter((address) => address.startsWith("@refused:"))
        .map((userId) => ({
          userId,
          reason: "The server refused it: that person takes no invitations.",
        })),
    } satisfies RoomCreatedVm;
  },
  room_people: ({ named }) => {
    const kind = asked();
    people ??= peopleOf(kind);
    const changes = kind !== "member" && kind !== "bridged";
    const found = String(named ?? "").toLowerCase();
    const those = people.filter((one) => one.name.toLowerCase().includes(found));
    return {
      people: those.slice(0, 200),
      total: people.length,
      found: those.length,
      complete: true,
      settled: true,
      network: kind === "bridged" ? "Slack" : null,
      name,
      topic: "Who brings what, and when we leave.",
      canInvite: changes,
      canRename: changes,
      canSetTopic: changes,
    } satisfies RoomPeopleVm;
  },
  room_person_remove: ({ userId }) => {
    if (String(userId).startsWith("@refused:")) {
      return refuse(`${userId} was not removed. The server refused it: not today.`, true);
    }
    people = (people ?? []).filter((one) => one.userId !== userId);
    return null;
  },
  room_rename: ({ name: called }) => {
    name = String(called);
    return null;
  },
};
