/**
 * Asked before a recording whose microphone cannot hear: a laptop's own one while the lid is
 * closed, which the system offers as the default all the same. A question and no refusal: a
 * person may want the recording without their voice. A start that no window sees (the menu bar,
 * a hotkey) is not held up by it; there the alarm comes as the recording begins. On the map the
 * choices before Start say it (`recordings-create.ts`).
 */
import { type ReactNode, useRef, useState } from "react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { recordingAudioSetup } from "@/lib/ipc/client";
import {
  LID_ANYWAY_LABEL,
  LID_READY_LABEL,
  LID_READY_TITLE,
  LID_TITLE,
  lidSentence,
} from "@/lib/recording-lid";
import { useSystemAudioEnabled } from "@/lib/stores/recording-audio";
import {
  micDeviceId,
  micEnabled,
  microphoneTaken,
  microphoneThatIsOff,
  useMicDeviceId,
} from "@/lib/stores/recording-mic";
import {
  recordingSources,
  useRecordingSources,
  useSelectedRecordingTarget,
} from "@/lib/stores/recording-source";

export const LID_WITHOUT_LABEL = "Record without microphone";
/** A start waits no longer than this for the list of microphones. */
const LIST_WAIT_MS = 2_000;

/**
 * The microphones, for a recording of sound alone. The view lists its sources only with the grant
 * for the screen, and a microphone needs none. `null` where nobody says in time.
 */
async function listMicrophones() {
  const listed = recordingAudioSetup().then(
    ({ sources }) => ({ microphones: sources }),
    () => null,
  );
  const late = new Promise<null>((resolve) => setTimeout(() => resolve(null), LIST_WAIT_MS));
  return Promise.race([listed, late]);
}

/**
 * `start` begins with the choices as they stand, after the question where there is one; `question`
 * has to be on the screen for it. `begin` is told whether to record the microphone.
 */
export function useLidQuestion(begin: (microphone: boolean) => void): {
  start: () => void;
  question: ReactNode;
} {
  // The microphone that is off, by name, while the person is asked about it.
  const [off, setOff] = useState<string | null>(null);
  const isAsking = useRef(false);
  // Without the microphone there would be nothing to record, and no such session begins.
  const isAudio = useSelectedRecordingTarget().kind === "audioOnly";
  const isComputer = useSystemAudioEnabled();
  const isOnlySound = isAudio && !isComputer;
  // The question stands while the person opens the lid, as it tells them to.
  const taken = microphoneTaken(useMicDeviceId(), useRecordingSources());
  const isReady = taken !== undefined && taken.isOff !== true;

  const startWith = (sources: Parameters<typeof microphoneThatIsOff>[1]) => {
    const name = microphoneThatIsOff(micDeviceId(), sources);
    if (name === null) begin(true);
    else setOff(name);
  };
  const start = () => {
    if (!micEnabled()) {
      begin(false);
    } else if (!isAudio || recordingSources() !== null) {
      startWith(recordingSources());
    } else if (!isAsking.current) {
      isAsking.current = true;
      void listMicrophones().then((sources) => {
        isAsking.current = false;
        startWith(sources);
      });
    }
  };

  const otherwise = isOnlySound
    ? "Nothing else is recorded: it stays silent until the lid is open."
    : "Otherwise your voice will be missing from the recording.";
  const question = (
    <AlertDialog
      open={off !== null}
      onOpenChange={(open) => {
        if (!open) setOff(null);
      }}
    >
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{isReady ? LID_READY_TITLE : LID_TITLE}</AlertDialogTitle>
          <AlertDialogDescription>
            {isReady
              ? `“${taken.name}” can be heard now.`
              : off !== null && `${lidSentence(off)} ${otherwise}`}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Not yet</AlertDialogCancel>
          <AlertDialogAction onClick={() => begin(isReady || isOnlySound)}>
            {isReady ? LID_READY_LABEL : isOnlySound ? LID_ANYWAY_LABEL : LID_WITHOUT_LABEL}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
  return { start, question };
}
