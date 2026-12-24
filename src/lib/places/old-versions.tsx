/**
 * Old versions on the river map (graph-modules E09 S5, D-97): a line for each drive with how many versions
 * may go, how large they are and by whose setting, each leading to its page. On the drives' nodes of the
 * module `versions`, *Old versions* under `settings`, else on a stone of its own; and the same on their
 * nodes of `media`, whose files the setting is for, with that setting to be changed there.
 */
import { useEffect, useMemo } from "react";
import { useStore } from "zustand";
import type {
  Opened,
  PlaceFace,
  PlaceLink,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { countLabel } from "@/lib/count-label";
import { formatFileSize } from "@/lib/file-size";
import { MEDIA_SIGN, type PlaceSign, VERSIONS_SIGN } from "./later";
import { type NodeAt, stonesOf } from "./module-nodes";
import { type SettingsHere, useSettingsHere } from "./module-settings";
import {
  type DriveVersions,
  forgetVersions,
  goesBy,
  keepsWords,
  listVersions,
  NOT_FOLLOWED,
  readVersions,
  SETTING_AWAY,
  type VersionsRead,
  versionsStore,
} from "./old-versions-read";
import { publishedStore, publishPlace } from "./published";
import { polled } from "./signals";
import { settingsIn } from "./within";

/** The server judges every version anew at each question, and what may go changes by the day. */
export const VERSIONS_EVERY_MS = 10 * 60_000;

/** The page of one drive, in keeper's own frame over the map. */
export const pageOf = (domain: string): Opened => ({
  module: VERSIONS_SIGN.id,
  id: domain,
  title: `Old versions in ${domain}`,
});

const DUE = { one: "old version due", many: "old versions due" };

function reading({ drives, failed }: VersionsRead): PlaceReading {
  const quiet = (text: string, unknown?: PlaceReading["unknown"]): PlaceReading => ({
    tone: "quiet",
    text,
    icon: VERSIONS_SIGN.icon,
    unknown,
  });
  if (drives === null) {
    return failed === null ? quiet("Checking", "yet") : quiet("Not known", "now");
  }
  const heard = drives.flatMap(({ said }) => (said === null ? [] : [said]));
  if (heard.length === 0) {
    const asked = drives.some(({ failed }) => failed !== null);
    return asked ? quiet("Not known", "now") : quiet("Checking", "yet");
  }
  const unknown = heard.length < drives.length ? "now" : undefined;
  const count = heard.reduce((sum, { due }) => sum + due.count, 0);
  if (count > 0) return quiet(countLabel(count, DUE), unknown);
  return quiet(heard.some(({ state }) => state !== "off") ? "None due" : "Kept for ever", unknown);
}

/** The numbers first, then by which setting and whose that is. */
function detail(drive: DriveVersions): string {
  const { said } = drive;
  const { keeps, layer, trouble } = goesBy(drive);
  if (trouble === NOT_FOLLOWED) return "Its setting cannot be followed now";
  if (trouble === SETTING_AWAY) return "Its setting is not known here yet";
  const by = keepsWords(keeps);
  const words = keeps === null ? by : `${by}, ${layer}`;
  if (said === null) return drive.failed === null ? words : `Not known what is due · ${words}`;
  if (said.state === "off") return words;
  const { count, bytes } = said.due;
  if (count === 0) return `None due · ${words}`;
  const goes = said.state === "started" ? ", being removed" : "";
  return `${count.toLocaleString()} due, ${formatFileSize(bytes)}${goes} · ${words}`;
}

const row = (drive: DriveVersions): PlaceRow => ({
  id: `versions:${drive.domain}`,
  title: drive.domain,
  detail: detail(drive),
  icon: "disk",
  drive: { domain: drive.domain, server: drive.server },
  target: { to: "open", what: pageOf(drive.domain) },
});

const LEAD =
  "What files held before they were changed. None goes before an owner of the drive starts it.";
const EMPTY = "No drive is on this device.";

export interface VersionsState {
  read: VersionsRead;
  at: readonly NodeAt[];
  /** Where the setting is to be changed on the stone itself. */
  settings?: SettingsHere | null;
  links?: PlaceLink[];
}

/** What `sign`'s place says now; `null` where there is no drive to say it of. */
export function versionsVm(
  sign: PlaceSign,
  { read, at, settings = null, links = [] }: VersionsState,
): PlaceVm | null {
  const { drives } = read;
  if (drives?.length === 0) return null;
  const face = (some: readonly DriveVersions[], onNode: boolean): PlaceFace =>
    settings?.face ?? {
      lead: read.failed ?? (onNode ? null : LEAD),
      acts: settings === null ? [] : [settings.act],
      // A node's strip shows the rows that are parts alone.
      rows: some.map((one) => (onNode ? { ...row(one), part: row(one).id } : row(one))),
      empty: drives === null ? "What the drives keep was not read yet." : EMPTY,
      links,
    };
  return {
    ...sign,
    folders: stonesOf(at, []),
    reading: reading(read),
    face: face(drives ?? [], false),
    ties: [],
    within: (domains) => {
      const some = drives?.filter(({ domain }) => domains.includes(domain)) ?? null;
      if (some?.length === 0) return null;
      return {
        reading: reading({ ...read, drives: some }),
        face: settingsIn(face(some ?? [], true), domains),
      };
    },
  };
}

function usePublished(id: string, vm: PlaceVm | null) {
  useEffect(() => publishPlace(id, vm), [id, vm]);
  useEffect(() => () => publishPlace(id, null), [id]);
}

/** What the setting is for: the recordings, wherever they stand, and the media of a drive that has them. */
const CONFIGURES = (["recordings", "media"] as const).map(
  (id): PlaceLink => ({
    id,
    verb: "Configures",
    title: id === "media" ? MEDIA_SIGN.title : "Recordings",
    icon: id === "media" ? MEDIA_SIGN.icon : "mic",
    target: { to: "place", id },
  }),
);

/** It reads for both places: one of the module `media` may be here without the other. */
export function VersionsPlace({ at }: Pick<NodeSlotProps, "at">) {
  const read = useStore(versionsStore);
  useEffect(() => {
    // Without a drive there is no place. A server is asked only while somebody looks.
    void listVersions();
    const stop = polled(["versions", "media"], VERSIONS_EVERY_MS, readVersions, () => {});
    return () => {
      stop();
      forgetVersions();
    };
  }, []);
  // No line to a place that no drive here has.
  const media = useStore(publishedStore, ({ places }) =>
    places.some(({ id }) => id === MEDIA_SIGN.id),
  );
  const vm = useMemo(() => {
    const links = CONFIGURES.filter(({ id }) => media || id !== MEDIA_SIGN.id);
    return versionsVm(VERSIONS_SIGN, { read, at, links });
  }, [read, at, media]);
  usePublished(VERSIONS_SIGN.id, vm);
  return null;
}

export function MediaPlace({ at }: Pick<NodeSlotProps, "at">) {
  const all = useStore(versionsStore);
  const settings = useSettingsHere(MEDIA_SIGN.id);
  const vm = useMemo(() => {
    const drives = all.drives?.filter(({ domain }) => at.some((one) => one.domain === domain));
    const read = { ...all, drives: drives ?? null };
    return versionsVm(MEDIA_SIGN, { read, at, settings });
  }, [all, at, settings]);
  usePublished(MEDIA_SIGN.id, vm);
  return null;
}
