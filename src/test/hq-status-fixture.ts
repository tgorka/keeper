/** What keeper says of the agents server and of the person's drives, for tests: paired, no device, no drive. */
import type { HqStatusVm } from "@/lib/ipc/client";
import type { DomainsVm } from "@/lib/ipc/gen/DomainsVm";
import type { DomainVm } from "@/lib/ipc/gen/DomainVm";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";

export const deviceFixture = (name: string, over: Partial<HqDeviceVm> = {}): HqDeviceVm => ({
  clientId: `ana.${name}`,
  name,
  addedAtMs: null,
  thisDevice: false,
  revoked: false,
  sharing: "nothing",
  figures: null,
  ...over,
});

export const statusFixture = (over: Partial<HqStatusVm> = {}): HqStatusVm => ({
  server: "https://hq.example",
  phase: "paired",
  sentence: "Paired with hq.example.",
  device: { clientId: "ana.laptop", name: "laptop" },
  databases: [],
  waitingHere: 0,
  devices: [],
  offer: null,
  signIn: { state: "unavailable", namePending: false, sentence: null },
  ...over,
});

const ME = { actorId: "ana", name: "Ana", me: true };
const OTHER = { actorId: "ben", name: "Ben", me: false };

/** The people of a drive: the person alone, with another, another alone, and a directory not here yet. */
export const PEOPLE = {
  me: [ME],
  both: [ME, OTHER],
  other: [OTHER],
  unknown: null,
} satisfies Record<string, DomainVm["members"]>;

/** The person's drives by name: the kind of each, and who is in it. A personal one is the person's alone. */
export const domainsFixture = (
  drives: Record<string, DomainVm["kind"] | [DomainVm["kind"], DomainVm["members"]]>,
): DomainsVm => ({
  state: "current",
  readAtMs: 0,
  domains: Object.entries(drives).map(([name, drive]) => {
    const [kind, members] = Array.isArray(drive)
      ? drive
      : [drive, drive === "personal" ? PEOPLE.me : PEOPLE.both];
    return { name, displayName: name, kind, members };
  }),
  left: [],
});
