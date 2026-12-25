/**
 * Whose work the journals of this device are (KB/AD-11). A journal is read, shown and sent only for the
 * account that wrote it: signed out there is nothing, another account sees nothing of it, and the same
 * account finds it again.
 *
 * The app's window hears of the account from Rust; a file's own window is not told, so the last answer is left
 * where both can read it.
 */
import type { OrgAccountVm } from "@/lib/ipc/client";
import { accountStore } from "@/lib/stores/account";

const KEY = "keeperbook.principal";
const SIGNED_OUT = "";
/** A device paired by itself, without an account: one person's. */
const DEVICE = "device";

function remembered(): string | null {
  try {
    return window.localStorage.getItem(KEY);
  } catch {
    return null;
  }
}

function remember(principal: string): void {
  try {
    if (window.localStorage.getItem(KEY) !== principal) {
      window.localStorage.setItem(KEY, principal);
    }
  } catch {
    // Without it a file's own window reads as the device's person.
  }
}

/** `null`: nobody is signed in. */
function named(vm: OrgAccountVm): string | null {
  // Rust has not answered yet.
  if (vm.revision === 0) return remembered() ?? DEVICE;
  if (vm.state === "signedOut" || vm.state === "blocked") return SIGNED_OUT;
  if (!vm.configured || vm.state === "none") return DEVICE;
  const account = `account:${vm.id ?? ""}`;
  if (vm.identity !== null) return `${account}:${vm.identity.login}`;
  // Signing in, or offline at the start: who it was last, if it is the same account.
  const last = remembered();
  return last?.startsWith(`${account}:`) === true ? last : SIGNED_OUT;
}

/** The account at work, `null` while nobody is signed in. */
export function principalNow(): string | null {
  const { vm } = accountStore.getState();
  const name = named(vm) ?? SIGNED_OUT;
  if (vm.revision > 0) remember(name);
  return name === SIGNED_OUT ? null : name;
}

/** Told when somebody else is at work, or nobody. */
export function onPrincipal(changed: (principal: string | null) => void): () => void {
  let last = principalNow();
  const look = () => {
    const now = principalNow();
    if (now === last) return;
    last = now;
    changed(now);
  };
  const stop = accountStore.subscribe(look);
  // Another window of keeper told it.
  const heard = (event: StorageEvent) => {
    if (event.key === KEY) look();
  };
  window.addEventListener("storage", heard);
  return () => {
    stop();
    window.removeEventListener("storage", heard);
  };
}
