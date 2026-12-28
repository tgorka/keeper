/**
 * Asked before a recording whose microphone cannot hear: a laptop's own one while the lid is
 * closed, which the system offers as the default all the same. A question and no refusal: a
 * person may want the recording without their voice. A start that no window sees (the menu bar,
 * a hotkey) is not held up by it; there the alarm comes as the recording begins.
 */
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

export const LID_TITLE = "The lid is closed";
export const LID_WITHOUT_LABEL = "Record without microphone";

/** What the closed lid does to the microphone called `name`. */
export function lidSentence(name: string): string {
  return `It switches “${name}” off. Open the lid or choose another microphone.`;
}

export function LidQuestion({
  microphone,
  onWithout,
  onClose,
}: {
  /** The microphone that is off, by name; `null` asks nothing. */
  microphone: string | null;
  onWithout: () => void;
  onClose: () => void;
}) {
  return (
    <AlertDialog
      open={microphone !== null}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{LID_TITLE}</AlertDialogTitle>
          <AlertDialogDescription>
            {microphone !== null && lidSentence(microphone)} Otherwise your voice will be missing
            from the recording.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Not yet</AlertDialogCancel>
          <AlertDialogAction onClick={onWithout}>{LID_WITHOUT_LABEL}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
