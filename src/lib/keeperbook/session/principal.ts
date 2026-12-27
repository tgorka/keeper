/**
 * Whose work the journals of this device are (KB/AD-11). A journal is read, shown and sent only for the
 * account and paired HQ actor that wrote it: signed out or unpaired there is nothing, another account or
 * another paired HQ actor sees nothing of it, and the same person finds it again.
 *
 * Every window mirrors both `accountStore` and `hqHolderStore` directly from Rust. Before both have
 * answered, the principal fails closed (`null`) rather than falling back to a fixed device constant or a
 * stale `localStorage` entry from a previous run.
 */
import type { OrgAccountVm } from "@/lib/ipc/client";
import type { HqHolderVm } from "@/lib/ipc/gen/HqHolderVm";
import { accountStore } from "@/lib/stores/account";
import { hqHolderStore } from "@/lib/stores/hq-holder";

const KEY = "keeperbook.principal";
const SIGNED_OUT = "";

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
    // Storage unavailable; live mirrors still supply the principal.
  }
}

function hqPrincipal(holder: HqHolderVm | undefined): string | null {
  if (holder?.kind !== "person") return null;
  return `hq:${encodeURIComponent(holder.server)}:${encodeURIComponent(holder.actorId)}`;
}

function holderKey(holder: HqHolderVm | undefined): string {
  if (holder === undefined) return "pending";
  if (holder.kind === "nobody") return "nobody";
  return `${holder.server}\0${holder.actorId}\0${holder.clientId}`;
}

/** Whether both Rust mirrors (`accountStore` and `hqHolderStore`) have delivered an answer. */
export function principalSettled(): boolean {
  return accountStore.getState().vm.revision > 0 && hqHolderStore.getState().holder !== undefined;
}

/** `null`: nobody is signed in/paired, or Rust has not answered yet. */
function named(vm: OrgAccountVm, holder: HqHolderVm | undefined): string | null {
  // Fail closed until both Rust mirrors have answered.
  if (vm.revision === 0 || holder === undefined) return null;
  if (vm.state === "signedOut" || vm.state === "blocked") return null;
  const hq = hqPrincipal(holder);
  if (hq === null) return null;
  if (!vm.configured || vm.state === "none") return hq;
  const account = `account:${encodeURIComponent(vm.id ?? "")}`;
  if (vm.identity !== null) return `${account}:${encodeURIComponent(vm.identity.login)}|${hq}`;
  // Signing in, or offline at the start: resume only if BOTH the org account and the live
  // disk-backed HQ actor match what was last remembered.
  const last = remembered();
  return last?.startsWith(`${account}:`) && last.endsWith(`|${hq}`) ? last : null;
}

/** The person at work, `null` while nobody is signed in/paired or before Rust answers. */
export function principalNow(): string | null {
  const { vm } = accountStore.getState();
  const { holder } = hqHolderStore.getState();
  const name = named(vm, holder);
  if (vm.revision > 0 && holder !== undefined) {
    remember(name ?? SIGNED_OUT);
  }
  return name;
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
  const stopAccount = accountStore.subscribe(look);
  const stopHolder = hqHolderStore.subscribe(look);
  return () => {
    stopAccount();
    stopHolder();
  };
}

/** Told whenever either Rust identity mirror updates (including initial settlement). */
export function onPrincipalMirror(changed: () => void): () => void {
  const stopAccount = accountStore.subscribe(changed);
  const stopHolder = hqHolderStore.subscribe(changed);
  return () => {
    stopAccount();
    stopHolder();
  };
}

/** Whose an act is: taken once where it begins, and asked again before every step that writes, sends or cleans up. */
export interface Owner {
  /** `null` for nobody. */
  readonly principal: string | null;
  /** Whether they are at work still, without having left meanwhile: another sign-in or pairing finishes nothing of an earlier one. */
  still(): boolean;
}

let changes = 0;
let counting = false;

/** Who is at work now. `whose` tells the person, unless it is the app's own. */
export function ownerNow(whose: () => string | null = principalNow): Owner {
  if (!counting) {
    counting = true;
    let lastPrincipal = principalNow();
    let lastHolder = holderKey(hqHolderStore.getState().holder);
    const bump = () => {
      const nowPrincipal = principalNow();
      const nowHolder = holderKey(hqHolderStore.getState().holder);
      if (nowPrincipal === lastPrincipal && nowHolder === lastHolder) return;
      lastPrincipal = nowPrincipal;
      lastHolder = nowHolder;
      changes += 1;
    };
    accountStore.subscribe(bump);
    hqHolderStore.subscribe(bump);
  }
  const [principal, since] = [whose(), changes];
  return { principal, still: () => changes === since && whose() === principal };
}
