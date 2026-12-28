/**
 * `Find` on the Recordings stone (all-in-river Epic 3, Story 3.3, E03-REQ-06): the archive with its
 * search, its filters and all that can be done with a recording, by the very component the Recordings view
 * draws, so each question is asked as there. What is more here: a press on a recording opens it over the
 * map, as a row of the stone does. Loaded by the press, from `places/recordings.tsx` alone.
 */
import "./recordings-stone-body.css";
import { useCallback, useEffect, useRef } from "react";
import { useStore } from "zustand";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import { RecordingsBrowser } from "@/components/recordings/recordings-browser";
import type { RecordingHitVm } from "@/lib/ipc/client";
import { openedBy, profileOf, type SavedRecording } from "@/lib/places/recordings";
import { recordingsHere } from "@/lib/places/recordings-here";
import { typesElsewhere } from "@/lib/typing";

export function RecordingsStoneBody({ onTarget }: PlaceBodyProps) {
  const listed = useStore(recordingsHere, (s) => s.listed);
  const profiles = useStore(recordingsHere, (s) => s.profiles);
  const opens = useCallback(
    (hit: RecordingHitVm) => {
      // The stone knows more of one it lists: where its drive has it, though its sound is not here.
      const found: SavedRecording = listed.find(
        ({ sessionId, absolutePath }) =>
          sessionId === hit.sessionId || (absolutePath !== "" && absolutePath === hit.absolutePath),
      ) ?? { ...hit, profileId: profileOf(profiles, hit.absolutePath)?.id ?? null };
      const target = openedBy(found);
      if (target === undefined) return undefined;
      return () => {
        recordingsHere.setState({ found });
        onTarget(target, hit.sessionId);
      };
    },
    [listed, profiles, onTarget],
  );

  // Whoever pressed `Find` writes next. It may have come after a while: nobody who writes by then is
  // taken out of it.
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (typesElsewhere(root.current)) return;
    root.current?.querySelector<HTMLElement>("input")?.focus({ preventScroll: true });
  }, []);

  return (
    <div ref={root} className="recordings-stone-body">
      <RecordingsBrowser opens={opens} />
    </div>
  );
}
