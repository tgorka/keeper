/**
 * Adding an account over the running shell: the login form, over everything of keeper's. It stands in the
 * app's own root, so it says itself that it covers a native view (`agents-inside/covers.ts`).
 */
import { useLayoutEffect, useRef } from "react";
import { LoginScreen } from "@/components/auth/login-screen";
import { useAddAccountStore } from "@/lib/stores/add-account";
import { refocusOnceReleased } from "@/lib/stores/companion-inside";

export function AddAccountOverlay() {
  const open = useAddAccountStore((s) => s.open);
  const close = useAddAccountStore((s) => s.closeAddAccount);
  if (!open) return null;
  return <Overlay onDone={close} />;
}

function Overlay({ onDone }: { onDone: () => void }) {
  const form = useRef<HTMLDivElement>(null);
  // Gone, it gives the focus back. The menu it is opened from closes after it is there, and gives the
  // focus to its button first: what had it last outside the form is where the person was.
  useLayoutEffect(() => {
    const own = form.current;
    let from = document.activeElement;
    const note = ({ target }: FocusEvent) => {
      if (target instanceof HTMLElement && !own?.contains(target)) from = target;
    };
    document.addEventListener("focusin", note);
    return () => {
      document.removeEventListener("focusin", note);
      const { activeElement: now } = document;
      // The form is on its way out: what has the focus in it lets go first.
      if (now instanceof HTMLElement && own?.contains(now)) now.blur();
      if (from instanceof HTMLElement) refocusOnceReleased(from);
    };
  }, []);
  return (
    <div
      ref={form}
      role="dialog"
      aria-modal="true"
      aria-label="Add account"
      data-over-view=""
      className="fixed inset-0 z-50 bg-background/80 backdrop-blur-sm"
    >
      <LoginScreen addMode onDone={onDone} />
    </div>
  );
}
