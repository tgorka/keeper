/**
 * The meeting each recording of the Recordings view is of (D-69). The view knows recordings by where
 * they lie on this disk, a drive's calendar by their folder in the drive; the drives' own folders here
 * join the two.
 */
import { useEffect, useState } from "react";
import type { RecordingMeeting } from "@/components/recordings/recording-row";
import { logFailure, sayFailure } from "@/lib/failure";
import { spelled } from "@/lib/folder-spelling";
import {
  type RecordingHitVm,
  type RecordingProfileVm,
  recordingDestinationProfiles,
  recordingsInDrives,
} from "@/lib/ipc/client";
import type { RecordingsInDriveVm } from "@/lib/ipc/gen/RecordingsInDriveVm";
import { nodeLink } from "@/lib/links/keeper-link";
import { openKeeperLink } from "@/lib/links/open-link";
import { onTied, type RecordingOf, readMeetings } from "@/lib/meetings";

const NONE: ReadonlyMap<string, RecordingMeeting> = new Map();

/** Where the drive `at` lies on this disk: its recordings' root without the folder that is in the drive. */
function rootOf(at: RecordingsInDriveVm, profiles: readonly RecordingProfileVm[]): string | null {
  const profile = profiles.find(({ id }) => id === at.profileId);
  if (profile === undefined) return null;
  const { recordingsRoot, subfolder } = profile;
  return recordingsRoot.endsWith(`/${subfolder}`)
    ? recordingsRoot.slice(0, -subfolder.length - 1)
    : null;
}

/** Whose meeting each of `hits` is of, by session. */
export function meetingsOf(
  hits: readonly RecordingHitVm[],
  found: readonly RecordingOf[],
  drives: readonly RecordingsInDriveVm[],
  profiles: readonly RecordingProfileVm[],
): ReadonlyMap<string, RecordingMeeting> {
  const byPath = new Map<string, RecordingOf>();
  /** By a drive's root: of two folders with one recording from elsewhere the index may have the other. */
  const byId = new Map<string, Map<string, RecordingOf>>();
  for (const at of drives) {
    const root = rootOf(at, profiles);
    if (root === null) continue;
    const ids = new Map<string, RecordingOf>();
    byId.set(`${spelled(root)}/`, ids);
    for (const { folder, folderId, sessionId } of at.recordings) {
      const of = found.find((one) => one.at.domain === at.domain && one.entry === folderId);
      if (of === undefined) continue;
      byPath.set(spelled(`${root}/${folder}`), of);
      if (sessionId !== undefined) ids.set(sessionId, of);
    }
  }
  const out = new Map<string, RecordingMeeting>();
  for (const { sessionId, absolutePath } of hits) {
    const path = spelled(absolutePath);
    const inDrive = [...byId].find(([root]) => path.startsWith(root))?.[1];
    const of = byPath.get(path) ?? inDrive?.get(sessionId);
    const node = of?.meeting?.node;
    if (of?.meeting == null || node == null) continue;
    const link = nodeLink(of.at.domain, node);
    out.set(sessionId, {
      title: of.meeting.title,
      open: () =>
        void openKeeperLink(link).then((opened) => {
          const said = "keeper couldn't open the meeting.";
          if (!opened) sayFailure("recordings.meeting", said)(new Error(said));
        }),
    });
  }
  return out;
}

/** {@link meetingsOf} the recordings a list shows, asked for whenever it or what is tied is another. */
export function useMeetingsOf(
  hits: readonly RecordingHitVm[],
): ReadonlyMap<string, RecordingMeeting> {
  const [meetings, setMeetings] = useState(NONE);
  const [changed, setChanged] = useState(0);
  useEffect(() => onTied(() => setChanged((n) => n + 1)), []);
  const paths = hits.map(({ absolutePath }) => absolutePath).join("\n");
  // biome-ignore lint/correctness/useExhaustiveDependencies: `paths` is the list, whatever it says of each, and `changed` moves with the ties.
  useEffect(() => {
    if (paths === "") return;
    let here = true;
    Promise.all([recordingsInDrives(), recordingDestinationProfiles()])
      .then(async ([drives, profiles]) => {
        if (!drives.some(({ recordings }) => recordings.length > 0)) return NONE;
        const found = (await readMeetings()).flatMap(({ recordings }) => recordings);
        return meetingsOf(hits, found, drives, profiles);
      })
      .then((found) => {
        if (here) setMeetings(found);
      }, logFailure("recordings.meetings"));
    return () => {
      here = false;
    };
  }, [paths, changed]);
  return meetings;
}
