/** The question before something unsent goes with the chat or the window that is left ({@link useQuestion}). */
import { type Leaving, type Unsent, useQuestion } from "@/components/messages/unsent";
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

const FILES = "Files you attached here were not sent yet.";
const THREAD = "A message or files for a thread were not sent yet.";
const SAYS: Record<Unsent, Record<Leaving, { title: string; body: string }>> = {
  files: {
    window: {
      title: "Close without sending the files?",
      body: `${FILES} keeper does not keep them when this window closes.`,
    },
    chat: {
      title: "Go to the other chat without sending the files?",
      body: `${FILES} keeper does not keep them when you leave this chat.`,
    },
  },
  message: {
    window: {
      title: "Close before your message is sent?",
      body: "keeper is still sending it and cannot say yet whether it went. If you close now, its text stays here as a draft, and it may be sent all the same.",
    },
    chat: {
      title: "Go before your message is sent?",
      body: "keeper is still sending it and cannot say yet whether it went.",
    },
  },
  thread: {
    window: {
      title: "Close without sending what you wrote in a thread?",
      body: `${THREAD} keeper does not keep them when this window closes.`,
    },
    chat: {
      title: "Go to the other chat without sending what you wrote in a thread?",
      body: `${THREAD} They wait there while this window is open.`,
    },
  },
};
const GO: Record<Leaving, string> = { window: "Close", chat: "Go there" };

export function AskFirst() {
  const question = useQuestion();
  if (question === null) return null;
  const { title, body } = SAYS[question.unsent][question.leaving];
  return (
    <AlertDialog open onOpenChange={(open) => !open && question.answer(false)}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{title}</AlertDialogTitle>
          <AlertDialogDescription>{body}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Stay</AlertDialogCancel>
          <AlertDialogAction variant="destructive" onClick={() => question.answer(true)}>
            {GO[question.leaving]}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
