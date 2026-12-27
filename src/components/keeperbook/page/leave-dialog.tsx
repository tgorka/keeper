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

/**
 * Why a page is not simply left: this device could not keep everything, or has not said yet that it has, or something that was on
 * its way came to nothing while the person was leaving.
 */
export type Unkept = "failed" | "saving" | "lost";

const WHY: Readonly<Record<Unkept, string>> = {
  failed: "Couldn’t save on this device. What you wrote last is only on this page.",
  lost: "What you added last did not come onto this page.",
  saving: "This page is still being saved. What you wrote last may be only on this page.",
};

export function LeaveDialog({
  why,
  onStay,
  onLeave,
}: {
  readonly why: Unkept;
  onStay(): void;
  onLeave(): void;
}) {
  return (
    <AlertDialog open onOpenChange={(open) => !open && onStay()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Leave this page?</AlertDialogTitle>
          <AlertDialogDescription>{WHY[why]}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel className="h-11">Stay</AlertDialogCancel>
          <AlertDialogAction className="h-11" variant="destructive" onClick={onLeave}>
            Leave anyway
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
