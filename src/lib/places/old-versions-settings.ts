/**
 * How long old versions are kept, among the settings of `media` and of `recordings` (graph-modules E09 S5,
 * D-97): for each drive of the stone the days and which files, each with whose document says it. The
 * fill of `node/settings/v1` for `media`, a chunk of its own that a press loads; `recordings-settings.ts`
 * puts the same rows under its own.
 *
 * A change writes the drive's own document at once. It removes nothing: what covers more is only listed anew,
 * and an owner starts that on the drive's page.
 */
import { useEffect, useMemo } from "react";
import { useStore } from "zustand";
import type { PlaceLink, PlaceSetting } from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import type { OldVersionsKeepVm } from "@/lib/ipc/gen/OldVersionsKeepVm";
import { VERSIONS_SIGN } from "./later";
import { configuredBy, giveSettings, type NodeSettings } from "./module-settings";
import {
  type DriveVersions,
  daysWords,
  goesBy,
  keepsWords,
  keepVersions,
  readVersions,
  SETTING_AWAY,
  scopeWords,
  sumWords,
  type VersionsRead,
  versionsStore,
  whyFixed,
} from "./old-versions-read";

type Keep = (drive: DriveVersions, keep: OldVersionsKeepVm) => Promise<string | null>;

/** Changes it and reads every drive again, so each stone says the same. */
const keepAndRead: Keep = async (drive, keep) => {
  const { refused } = await keepVersions(drive, keep);
  await readVersions();
  return refused;
};

/** Whose it is, then what may go by it: the words beside the value are the only room there is. */
function layerWords(drive: DriveVersions): string {
  const { layer, trouble } = goesBy(drive);
  const { said, setting, failed } = drive;
  // Whose it is is not known either then.
  if (trouble === SETTING_AWAY) return trouble;
  const words = [layer];
  if (failed !== null || trouble !== null) words.push(failed ?? trouble ?? "");
  else if (said !== null && said.state !== "off") {
    words.push(said.due.count === 0 ? "none due" : `${sumWords(said.due)} due`);
  }
  if (setting?.said != null) words.push(setting.said);
  return words.join(" · ");
}

function driveRows(drive: DriveVersions, keep: Keep): PlaceSetting[] {
  const { domain, server, setting } = drive;
  const { keeps, layer, trouble } = goesBy(drive);
  const why = whyFixed(drive);
  const row = {
    drive: { domain, server },
    layer: layerWords(drive),
    // Who may change it, or that nobody can now: a setting that is not theirs has no control at all.
    ...(why === null ? {} : { off: why }),
  };
  const label = `Old versions in ${domain}`;
  if (why !== null || setting === null) {
    const value = trouble === SETTING_AWAY ? "Not known" : keepsWords(keeps);
    return [{ ...row, id: `versions:${domain}`, label, value, control: null }];
  }
  // What the documents say is what is changed; the server follows them.
  const { choices, offered, keeps: now } = setting;
  const { keepDays, scope } = now ?? { keepDays: 0, scope: offered.scope };
  const days: PlaceSetting = {
    ...row,
    id: `versions:${domain}`,
    label: `${label}, days kept`,
    value: keepsWords(now),
    control: {
      kind: "choice",
      value: String(keepDays),
      // What they count stands in the name: five of them have no room for it.
      options: choices.map((one) => ({
        id: String(one),
        label: one === 0 ? daysWords(one) : String(one),
      })),
      choose: (id) => keep(drive, { keepDays: Number(id), scope }),
    },
  };
  if (keepDays === 0) return [days];
  return [
    days,
    {
      ...row,
      id: `versions-of:${domain}`,
      layer,
      label: `Of which files in ${domain}`,
      value: scopeWords(scope),
      control: {
        kind: "choice",
        value: scope,
        options: (["media", "all"] as const).map((id) => ({ id, label: scopeWords(id) })),
        choose: (id) => keep(drive, { keepDays, scope: id === "all" ? "all" : "media" }),
      },
    },
  ];
}

/** The rows of `drives`, as they stand. */
export const versionSettings = (
  drives: readonly DriveVersions[],
  keep: Keep = keepAndRead,
): PlaceSetting[] => drives.flatMap((drive) => driveRows(drive, keep));

/** Where what may go is listed, and its removal started. */
export const VERSIONS_LINK: PlaceLink = {
  id: "versions",
  verb: "Listed in",
  title: VERSIONS_SIGN.title,
  icon: VERSIONS_SIGN.icon,
  target: { to: "place", id: VERSIONS_SIGN.id, own: true },
};

/** Those of `domains`, asked for as the settings open; `null` until they answered. */
export function useVersionsOf(domains: readonly string[]): readonly DriveVersions[] | null {
  const { drives } = useStore(versionsStore);
  useEffect(() => void readVersions(), []);
  const asked = domains.join("\n");
  return useMemo(() => {
    const of = asked.split("\n");
    return drives?.filter(({ domain }) => of.includes(domain)) ?? null;
  }, [drives, asked]);
}

export function mediaSettings(
  drives: readonly DriveVersions[] | null,
  failed: VersionsRead["failed"],
  nodes: NodeSlotProps["settings"],
): NodeSettings {
  return {
    lead: "A change here removes nothing: what may go is only listed anew.",
    settings: versionSettings(drives ?? []),
    links: [VERSIONS_LINK, ...configuredBy(nodes)],
    note: failed,
  };
}

export function MediaSettings({ at, settings: nodes }: NodeSlotProps) {
  const domains = useMemo(() => at.map(({ domain }) => domain), [at]);
  const drives = useVersionsOf(domains);
  const failed = useStore(versionsStore, (now) => now.failed);
  const said = useMemo(
    () => (drives === null && failed === null ? null : mediaSettings(drives, failed, nodes)),
    [drives, failed, nodes],
  );
  useEffect(() => {
    if (said !== null) giveSettings("media", said);
  }, [said]);
  return null;
}
