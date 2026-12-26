/**
 * Adding an account over the running shell: the login form, over everything of keeper's. It stands in the
 * app's own root, so it says itself that it covers a native view (`agents-inside/covers.ts`).
 */
import { LoginScreen } from "@/components/auth/login-screen";
import { useAddAccountStore } from "@/lib/stores/add-account";

export function AddAccountOverlay() {
  const open = useAddAccountStore((s) => s.open);
  const close = useAddAccountStore((s) => s.closeAddAccount);
  if (!open) return null;
  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Add account"
      data-over-view=""
      className="fixed inset-0 z-50 bg-background/80 backdrop-blur-sm"
    >
      <LoginScreen addMode onDone={close} />
    </div>
  );
}
