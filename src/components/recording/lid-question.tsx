/**
 * Asked before a recording whose microphone cannot hear: a laptop's own one while the lid is
 * closed, which the system offers as the default all the same. A question and no refusal: a
 * person may want the recording without their voice. A start that no window sees (the menu bar,
 * a hotkey) is not held up by it; there the alarm comes as the recording begins. On the map the
 * choices before Start say it (`recordings-create.ts`).
 */
import { type ReactNode, useState } from "react";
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
import { LID_ANYWAY_LABEL, LID_TITLE, lidSentence } from "@/lib/recording-lid";
import { useSystemAudioEnabled } from "@/lib/stores/recording-audio";
import { micDeviceId, micEnabled, microphoneThatIsOff } from "@/lib/stores/recording-mic";
import { recordingSources, useSelectedRecordingTarget } from "@/lib/stores/recording-source";

export const LID_WITHOUT_LABEL = "Record without microphone";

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
  // Without the microphone there would be nothing to record, and no such session begins.
  const isAudio = useSelectedRecordingTarget().kind === "audioOnly";
  const isComputer = useSystemAudioEnabled();
  const isOnlySound = isAudio && !isComputer;
  const start = () => {
    const name = micEnabled() ? microphoneThatIsOff(micDeviceId(), recordingSources()) : null;
    if (name === null) begin(micEnabled());
    else setOff(name);
  };
  const question = (
    <AlertDialog
      open={off !== null}
      onOpenChange={(open) => {
        if (!open) setOff(null);
      }}
    >
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{LID_TITLE}</AlertDialogTitle>
          <AlertDialogDescription>
            {off !== null && lidSentence(off)}{" "}
            {isOnlySound
              ? "Nothing else is recorded: it stays silent until the lid is open."
              : "Otherwise your voice will be missing from the recording."}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Not yet</AlertDialogCancel>
          <AlertDialogAction onClick={() => begin(isOnlySound)}>
            {isOnlySound ? LID_ANYWAY_LABEL : LID_WITHOUT_LABEL}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
  return { start, question };
}
