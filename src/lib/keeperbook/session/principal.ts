/**
 * Whose work the journals of this device are (KB/AD-11). A journal is read, shown and sent only for the
 * account and paired HQ actor that wrote it: signed out or unpaired there is nothing, another account or
 * another paired HQ actor sees nothing of it, and the same person finds it again.
 *
 * Every window mirrors both `accountStore` and `hqHolderStore` directly from Rust. Before both have
 * answered, the principal fails closed (`null`) rather than falling back to a fixed device constant or a
 * stale `localStorage` entry from a previous run.
 *
 * **Legacy-data recovery policy:** earlier versions of keeper persisted journals under `"device"` (no org
 * account) or `"account:<id>:<login>"` (without the paired HQ actor). Because those keys do not establish
 * which paired HQ actor wrote them, they are **never** automatically adopted, shown in pages, or sent.
 * They remain untouched on disk and are surfaced on the Keeperbook shelf for explicit user-confirmed
 * recovery (**Keep in my account**) or deletion (**Discard**): `"device"` records with an unattributed
 * warning to the current paired actor on the same server, and `"account:<id>:<login>"` records only to the
 * matching signed-in org account on the same server.
 */
import type { OrgAccountVm } from "@/lib/ipc/client";
import type { HqHolderVm } from "@/lib/ipc/gen/HqHolderVm";
import { accountStore } from "@/lib/stores/account";
import { hqHolderStore, type MirrorState } from "@/lib/stores/hq-holder";

const KEY = "keeperbook.principal";
const SIGNED_OUT = "";

export type PrincipalMirrorStatus = MirrorState;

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
  if (holder.kind === "failed") return "failed";
  if (holder.kind === "nobody") return "nobody";
  return `${holder.server}\0${holder.actorId}\0${holder.clientId}`;
}

/** Whether the Rust identity mirrors are still waiting, authoritative, or failed. */
export function principalMirrorStatus(): PrincipalMirrorStatus {
  const { vm, mirrorStatus: accountStatus, awaitingSubscription } = accountStore.getState();
  const { holder, status: holderStatus } = hqHolderStore.getState();
  const accountReady = vm.revision > 0 && accountStatus === "ready" && !awaitingSubscription;
  const holderReady = holder !== undefined && holder.kind !== "failed" && holderStatus === "ready";
  if (accountReady && holderReady) return "ready";
  if (accountStatus === "failed" || holderStatus === "failed" || holder?.kind === "failed") {
    return "failed";
  }
  return "pending";
}

/** Whether both Rust mirrors (`accountStore` and `hqHolderStore`) have delivered an authoritative answer. */
export function principalSettled(): boolean {
  return principalMirrorStatus() === "ready";
}

/** Restart whichever Rust identity mirror(s) failed or have not answered yet. No-op when both are ready. */
export function retryPrincipalMirrors(): void {
  const account = accountStore.getState();
  if (
    account.vm.revision === 0 ||
    account.mirrorStatus !== "ready" ||
    account.awaitingSubscription
  ) {
    account.retryMirror();
  }
  const hq = hqHolderStore.getState();
  if (hq.holder === undefined || hq.holder.kind === "failed" || hq.status !== "ready") {
    hq.retry();
  }
}

/** `null`: nobody is signed in/paired, or Rust has not answered yet. */
function named(vm: OrgAccountVm, holder: HqHolderVm | undefined): string | null {
  // Fail closed until both Rust mirrors have answered authoritatively.
  if (vm.revision === 0 || holder === undefined || holder.kind === "failed") return null;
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

/** The person at work, `null` while nobody is signed in/paired or when either Rust mirror is pending or failed. */
export function principalNow(): string | null {
  if (principalMirrorStatus() !== "ready") return null;
  const { vm } = accountStore.getState();
  const { holder } = hqHolderStore.getState();
  const name = named(vm, holder);
  remember(name ?? SIGNED_OUT);
  return name;
}

let changes = 0;
let lastPrincipal: string | null | undefined;
let lastHolder: string | undefined;

/** Advance `changes` whenever the effective principal OR the live HQ credential (`clientId`) changes. */
function syncChanges(): number {
  const nowPrincipal = principalNow();
  const nowHolder = holderKey(hqHolderStore.getState().holder);
  if (lastPrincipal === undefined) {
    lastPrincipal = nowPrincipal;
    lastHolder = nowHolder;
  } else if (nowPrincipal !== lastPrincipal || nowHolder !== lastHolder) {
    lastPrincipal = nowPrincipal;
    lastHolder = nowHolder;
    changes += 1;
  }
  return changes;
}

// Track intermediate transitions (including A -> B -> A and `clientId` rotation) from module load.
accountStore.subscribe(() => {
  syncChanges();
});
hqHolderStore.subscribe(() => {
  syncChanges();
});

/** Monotonic ownership generation covering both principal switches and same-actor `clientId` rotation. */
export function principalEpoch(): number {
  return syncChanges();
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

/** Told whenever the ownership generation advances (principal switch OR credential rotation). */
export function onOwnerChange(changed: () => void): () => void {
  let last = syncChanges();
  const look = () => {
    const now = syncChanges();
    if (now === last) return;
    last = now;
    changed();
  };
  const stopAccount = accountStore.subscribe(look);
  const stopHolder = hqHolderStore.subscribe(look);
  return () => {
    stopAccount();
    stopHolder();
  };
}

/** Told whenever either Rust identity mirror updates (including settlement, failure, or retry). */
export function onPrincipalMirror(changed: () => void): () => void {
  const stopAccount = accountStore.subscribe(changed);
  const stopHolder = hqHolderStore.subscribe(changed);
  return () => {
    stopAccount();
    stopHolder();
  };
}

/** Told only when the combined Rust identity mirror status (`pending` / `ready` / `failed`) transitions. */
export function onPrincipalMirrorStatus(
  changed: (status: PrincipalMirrorStatus) => void,
): () => void {
  let last = principalMirrorStatus();
  const look = () => {
    const now = principalMirrorStatus();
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

/** Whose an act is: taken once where it begins, and asked again before every step that writes, sends or cleans up. */
export interface Owner {
  /** `null` for nobody. */
  readonly principal: string | null;
  /** Ownership generation captured when this `Owner` was created. */
  readonly epoch: number;
  /** Whether they are at work still, without having left meanwhile: another sign-in or pairing finishes nothing of an earlier one. */
  still(): boolean;
}

/** Who is at work now. `whose` tells the person, unless it is the app's own. */
export function ownerNow(whose: () => string | null = principalNow): Owner {
  const since = syncChanges();
  const principal = whose();
  return {
    principal,
    epoch: since,
    still: () => syncChanges() === since && whose() === principal,
  };
}

/** Whether `principal` came from an earlier version of keeper before HQ-actor binding. */
export function isLegacyPrincipal(principal: string): boolean {
  return (
    principal === "device" || (principal.startsWith("account:") && !principal.includes("|hq:"))
  );
}

/** Split an IndexedDB `owner` key (`principal\nserver\ndomain\nentryId`) into its parts. */
export function parseOwner(owner: string): {
  readonly principal: string;
  readonly server: string;
  readonly domain: string;
  readonly entryId: string;
} | null {
  const parts = owner.split("\n");
  if (parts.length !== 4) return null;
  const [principal, server, domain, entryId] = parts;
  if (!principal || !server || !domain || !entryId) return null;
  return { principal, server, domain, entryId };
}

function safeDecode(part: string): string | null {
  try {
    return decodeURIComponent(part);
  } catch {
    return null;
  }
}

/**
 * Whether `currentPrincipal` is eligible to be offered explicit recovery for `legacyPrincipal`.
 * `"device"` records are offered (with an unattributed warning) to any signed-in/paired actor;
 * `"account:<id>:<login>"` records are offered ONLY to the exact matching org account.
 */
export function legacyPrincipalAllowed(
  legacyPrincipal: string,
  currentPrincipal: string | null,
): boolean {
  if (currentPrincipal === null || !isLegacyPrincipal(legacyPrincipal)) return false;
  if (legacyPrincipal === "device") return true;
  const sep = currentPrincipal.indexOf("|hq:");
  if (sep === -1 || !currentPrincipal.startsWith("account:")) return false;
  const parts = currentPrincipal.slice(0, sep).split(":");
  if (parts.length !== 3) return false;
  const id = safeDecode(parts[1]);
  const login = safeDecode(parts[2]);
  if (id === null || login === null) return false;
  return legacyPrincipal === `account:${id}:${login}`;
}

/**
 * Whether a legacy record's `server` matches the HQ server embedded in `currentPrincipal`.
 * Returns `true` for synthetic test principals without an `hq:` segment.
 */
export function serverMatchesPrincipal(server: string, currentPrincipal: string | null): boolean {
  if (currentPrincipal === null) return false;
  const hqPart = currentPrincipal.startsWith("hq:")
    ? currentPrincipal
    : currentPrincipal.includes("|hq:")
      ? currentPrincipal.slice(currentPrincipal.indexOf("|hq:") + 1)
      : null;
  if (hqPart === null) return true;
  const parts = hqPart.split(":");
  if (parts.length !== 3) return false;
  return safeDecode(parts[1]) === server;
}
