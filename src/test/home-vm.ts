import type { HomeVm } from "@/lib/ipc/client";

/** The home of a device in an organisation: nothing hidden, no drives. A test names what differs. */
export function homeVm(parts: Partial<HomeVm> = {}): HomeVm {
  return {
    organisation: "Makispace",
    channel: "latest",
    channelFrom: { kind: "default", domain: null },
    channelsAllowed: ["latest", "nightly"],
    features: [],
    hiddenViews: [],
    drives: [],
    faults: [],
    ...parts,
  };
}

/** The home of a device with no organisation, as Rust sends it: there is no Home. */
export const noOrganisation = (): HomeVm => homeVm({ organisation: null, hiddenViews: ["home"] });
