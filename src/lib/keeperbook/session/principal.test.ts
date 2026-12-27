/**
 * Principal isolation (KB/AD-11): Keeperbook journals must follow BOTH the org account and the
 * paired HQ actor (`HqStatusVm.holder`), failing closed before Rust answers or when unpaired,
 * and never collapsing distinct HQ actors to a shared `"device"` constant.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { OrgAccountVm } from "@/lib/ipc/client";
import type { HqHolderVm } from "@/lib/ipc/gen/HqHolderVm";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { hqHolderStore } from "@/lib/stores/hq-holder";
import { ownerOf } from "./journal-store";
import {
  isLegacyPrincipal,
  legacyPrincipalAllowed,
  onOwnerChange,
  onPrincipal,
  onPrincipalMirrorStatus,
  ownerNow,
  parseOwner,
  principalEpoch,
  principalMirrorStatus,
  principalNow,
  principalSettled,
  retryPrincipalMirrors,
  serverMatchesPrincipal,
} from "./principal";

const SERVER = "https://hq.example.org:8443";
const ALICE: HqHolderVm = { kind: "person", server: SERVER, actorId: "alice", clientId: "c-a1" };
const ALICE_ROTATED: HqHolderVm = {
  kind: "person",
  server: SERVER,
  actorId: "alice",
  clientId: "c-a2",
};
const BOB: HqHolderVm = { kind: "person", server: SERVER, actorId: "bob", clientId: "c-b1" };
const NOBODY: HqHolderVm = { kind: "nobody" };
const FAILED: HqHolderVm = { kind: "failed" };

function setAccount(patch: Partial<OrgAccountVm> = {}): void {
  const prev = accountStore.getState().vm;
  accountStore.getState().setSubscribedVm({ ...NO_ACCOUNT, revision: prev.revision + 1, ...patch });
}

let storageData: Map<string, string>;

beforeEach(() => {
  storageData = new Map();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => storageData.get(key) ?? null,
    setItem: (key: string, value: string) => {
      storageData.set(key, value);
    },
    removeItem: (key: string) => {
      storageData.delete(key);
    },
    clear: () => {
      storageData.clear();
    },
  });
  accountStore.setState({
    vm: NO_ACCOUNT,
    mirrorStatus: "pending",
    awaitingSubscription: true,
    mirrorRetryNonce: 0,
  });
  hqHolderStore.setState({ holder: undefined, status: "pending", retryNonce: 0 });
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("principalNow & principalSettled", () => {
  it("fails closed before Rust answers, ignoring any stale localStorage entry", () => {
    window.localStorage.setItem("keeperbook.principal", "hq:https%3A%2F%2Fhq.example.org:alice");
    expect(principalSettled()).toBe(false);
    expect(principalNow()).toBeNull();

    // Only account answered, holder still pending -> still fails closed.
    setAccount({ configured: false, state: "none" });
    expect(principalSettled()).toBe(false);
    expect(principalNow()).toBeNull();

    // Only holder answered, account revision still 0 -> still fails closed.
    accountStore.setState({ vm: NO_ACCOUNT });
    hqHolderStore.getState().setHolder(ALICE);
    expect(principalSettled()).toBe(false);
    expect(principalNow()).toBeNull();
  });

  it("keys an unconfigured org account strictly by paired HQ server + actorId, never 'device'", () => {
    setAccount({ configured: false, state: "none" });
    hqHolderStore.getState().setHolder(ALICE);
    expect(principalSettled()).toBe(true);
    const alicePrincipal = principalNow();
    expect(alicePrincipal).not.toBeNull();
    expect(alicePrincipal).not.toBe("device");

    // Switching paired HQ actor on the same server yields a distinct principal.
    hqHolderStore.getState().setHolder(BOB);
    const bobPrincipal = principalNow();
    expect(bobPrincipal).not.toBeNull();
    expect(bobPrincipal).not.toBe("device");
    expect(bobPrincipal).not.toBe(alicePrincipal);

    // Unpairing yields null and clears localStorage.
    hqHolderStore.getState().setHolder(NOBODY);
    expect(principalNow()).toBeNull();
    expect(window.localStorage.getItem("keeperbook.principal")).toBe("");
  });

  it("preserves principal across credential rotation for the same HQ actor while invalidating in-flight Owner", () => {
    setAccount({ configured: false, state: "none" });
    hqHolderStore.getState().setHolder(ALICE);
    const before = principalNow();
    const owner = ownerNow();
    expect(owner.still()).toBe(true);

    hqHolderStore.getState().setHolder(ALICE_ROTATED);
    expect(principalNow()).toBe(before);
    expect(owner.still()).toBe(false);
  });

  it("binds configured org accounts to BOTH org login and live HQ actor", () => {
    setAccount({
      configured: true,
      id: "org-1",
      state: "ready",
      identity: { login: "ana" } as OrgAccountVm["identity"],
    });
    hqHolderStore.getState().setHolder(ALICE);
    const anaAlice = principalNow();
    expect(anaAlice).toContain("account:org-1:ana|hq:");

    // Offline org account (identity === null) resumes ONLY for the same org account AND same HQ actor.
    setAccount({ configured: true, id: "org-1", state: "offline", identity: null });
    expect(principalNow()).toBe(anaAlice);

    // Switching HQ actor via Hq::redeem rejects ana|alice's remembered principal even offline.
    hqHolderStore.getState().setHolder(BOB);
    expect(principalNow()).toBeNull();

    // Signing back in as ana while paired to bob gets a distinct principal from ana|alice.
    setAccount({
      configured: true,
      id: "org-1",
      state: "ready",
      identity: { login: "ana" } as OrgAccountVm["identity"],
    });
    const anaBob = principalNow();
    expect(anaBob).not.toBeNull();
    expect(anaBob).not.toBe(anaAlice);

    // Signed out or blocked org account yields null even when HQ is paired.
    setAccount({ configured: true, id: "org-1", state: "signedOut", identity: null });
    expect(principalNow()).toBeNull();
    setAccount({ configured: true, id: "org-1", state: "blocked", identity: null });
    expect(principalNow()).toBeNull();
  });

  it("notifies onPrincipal listeners when HQ holder changes", () => {
    setAccount({ configured: false, state: "none" });
    hqHolderStore.getState().setHolder(ALICE);
    const seen: (string | null)[] = [];
    const stop = onPrincipal((next) => seen.push(next));

    hqHolderStore.getState().setHolder(BOB);
    hqHolderStore.getState().setHolder(NOBODY);
    hqHolderStore.getState().setHolder(ALICE);
    stop();

    expect(seen).toHaveLength(3);
    expect(seen[0]).not.toBe(seen[2]);
    expect(seen[1]).toBeNull();
  });

  it("encodes special characters so principal never contains newlines or breaks ownerOf", () => {
    setAccount({ configured: false, state: "none" });
    hqHolderStore.getState().setHolder({
      kind: "person",
      server: "https://hq.example\n/evil",
      actorId: "a:b|c\nd",
      clientId: "c1",
    });
    const p = principalNow();
    expect(p).not.toBeNull();
    expect(p).not.toContain("\n");
    const owner = ownerOf(p as string, "https://hq.example", "team", "e1");
    expect(owner.slice((p as string).length + 1).split("\n")).toEqual([
      "https://hq.example",
      "team",
      "e1",
    ]);
  });

  it("advances principalEpoch and notifies onOwnerChange on credential rotation without firing on unrelated UI state", () => {
    setAccount({ configured: false, state: "none" });
    hqHolderStore.getState().setHolder(ALICE);
    const startEpoch = principalEpoch();
    const ownerCalls = vi.fn();
    const principalCalls = vi.fn();
    const stopOwner = onOwnerChange(ownerCalls);
    const stopPrincipal = onPrincipal(principalCalls);

    // Unrelated account store UI change does not bump epoch.
    accountStore.getState().openEntry();
    expect(principalEpoch()).toBe(startEpoch);
    expect(ownerCalls).not.toHaveBeenCalled();

    // Rotating Alice's clientId bumps epoch and triggers onOwnerChange even though principal string stays identical.
    hqHolderStore.getState().setHolder(ALICE_ROTATED);
    expect(principalEpoch()).toBe(startEpoch + 1);
    expect(ownerCalls).toHaveBeenCalledTimes(1);
    expect(principalCalls).not.toHaveBeenCalled();

    stopOwner();
    stopPrincipal();
  });

  it("surfaces subscription and Rust startup failures explicitly and restarts only failed mirrors on retry", () => {
    window.localStorage.setItem("keeperbook.principal", "account:org-1:ana|hq:old:alice");
    expect(principalMirrorStatus()).toBe("pending");
    expect(principalSettled()).toBe(false);

    // Account subscription failure moves status from pending to failed without wiping localStorage.
    accountStore.getState().markMirrorFailed();
    expect(principalMirrorStatus()).toBe("failed");
    expect(principalNow()).toBeNull();
    expect(window.localStorage.getItem("keeperbook.principal")).toBe(
      "account:org-1:ana|hq:old:alice",
    );

    // Retry resets pending and bumps only the unsettled mirrors.
    retryPrincipalMirrors();
    expect(principalMirrorStatus()).toBe("pending");
    expect(accountStore.getState().mirrorRetryNonce).toBe(1);
    expect(hqHolderStore.getState().retryNonce).toBe(1);

    // Account succeeds, Rust reports holder startup failure -> overall mirror status is failed.
    setAccount({ configured: false, state: "none" });
    hqHolderStore.getState().setHolder(FAILED);
    expect(principalMirrorStatus()).toBe("failed");
    expect(principalNow()).toBeNull();

    // Retry bumps ONLY hqHolderStore (account is already ready).
    retryPrincipalMirrors();
    expect(principalMirrorStatus()).toBe("pending");
    expect(accountStore.getState().mirrorRetryNonce).toBe(1);
    expect(hqHolderStore.getState().retryNonce).toBe(2);
    expect(hqHolderStore.getState().holder).toBeUndefined();

    // Once Rust recovers with ALICE, mirrors settle to ready and retry becomes a no-op.
    hqHolderStore.getState().setHolder(ALICE);
    expect(principalMirrorStatus()).toBe("ready");
    expect(principalSettled()).toBe(true);
    expect(principalNow()).toContain("hq:");
    retryPrincipalMirrors();
    expect(accountStore.getState().mirrorRetryNonce).toBe(1);
    expect(hqHolderStore.getState().retryNonce).toBe(2);
  });

  it("classifies legacy principals and enforces org-account and server boundaries for recovery", () => {
    const ana = `account:org-1:ana|hq:${encodeURIComponent(SERVER)}:alice`;
    const bob = `account:org-1:bob|hq:${encodeURIComponent(SERVER)}:bob`;
    const unconfigured = `hq:${encodeURIComponent(SERVER)}:alice`;

    expect(isLegacyPrincipal("device")).toBe(true);
    expect(isLegacyPrincipal("account:org-1:ana")).toBe(true);
    expect(isLegacyPrincipal(ana)).toBe(false);
    expect(isLegacyPrincipal(unconfigured)).toBe(false);

    // "device" is eligible for any signed-in/paired actor (with explicit unattributed prompt), never null.
    expect(legacyPrincipalAllowed("device", null)).toBe(false);
    expect(legacyPrincipalAllowed("device", unconfigured)).toBe(true);
    expect(legacyPrincipalAllowed("device", ana)).toBe(true);

    // Legacy org-account record is eligible ONLY for the exact same org id + login.
    expect(legacyPrincipalAllowed("account:org-1:ana", ana)).toBe(true);
    expect(legacyPrincipalAllowed("account:org-1:ana", bob)).toBe(false);
    expect(legacyPrincipalAllowed("account:org-1:ana", unconfigured)).toBe(false);
    expect(legacyPrincipalAllowed("account:org-2:ana", ana)).toBe(false);

    // Server matching isolates legacy records across different HQ servers.
    expect(serverMatchesPrincipal(SERVER, ana)).toBe(true);
    expect(serverMatchesPrincipal("https://other.example", ana)).toBe(false);
    expect(serverMatchesPrincipal(SERVER, null)).toBe(false);

    expect(parseOwner(`device\n${SERVER}\nalpha\np1`)).toEqual({
      principal: "device",
      server: SERVER,
      domain: "alpha",
      entryId: "p1",
    });
    expect(parseOwner("bad-owner")).toBeNull();
  });

  it("keeps a rejected account subscription failed, invalidates principalNow, and holds retry pending until setSubscribedVm arrives", () => {
    hqHolderStore.getState().setHolder(ALICE);
    accountStore.getState().markMirrorFailed();
    // A one-shot command answer (`setVm`) must NOT clear the failed subscription or permit a principal.
    accountStore.getState().setVm({ ...NO_ACCOUNT, configured: false, state: "none", revision: 2 });
    expect(principalMirrorStatus()).toBe("failed");
    expect(principalNow()).toBeNull();

    // Retry keeps status pending and principal null even though `vm.revision === 2`, until live subscription delivers.
    retryPrincipalMirrors();
    expect(accountStore.getState().mirrorRetryNonce).toBe(1);
    expect(principalMirrorStatus()).toBe("pending");
    expect(principalNow()).toBeNull();

    // Another one-shot `setVm` during retry still cannot bypass the pending subscription.
    accountStore.getState().setVm({ ...NO_ACCOUNT, configured: false, state: "none", revision: 3 });
    expect(principalMirrorStatus()).toBe("pending");
    expect(principalNow()).toBeNull();

    // Once `setSubscribedVm` establishes the subscription, both mirror status and principal recover.
    accountStore.getState().setSubscribedVm({
      ...NO_ACCOUNT,
      configured: false,
      state: "none",
      revision: 3,
    });
    expect(principalMirrorStatus()).toBe("ready");
    expect(principalNow()).toContain("hq:");
  });

  it("never lets a positive-revision one-shot setVm settle readiness before the first accountSubscribe arrives", () => {
    hqHolderStore.getState().setHolder(ALICE);
    expect(principalMirrorStatus()).toBe("pending");
    expect(principalNow()).toBeNull();

    // A one-shot command answer arriving while initial accountSubscribe is still pending
    // must keep the mirror pending and principal null.
    accountStore.getState().setVm({ ...NO_ACCOUNT, configured: false, state: "none", revision: 2 });
    expect(principalMirrorStatus()).toBe("pending");
    expect(principalSettled()).toBe(false);
    expect(principalNow()).toBeNull();

    // When the pending initial subscription rejects, status transitions cleanly to failed.
    accountStore.getState().markMirrorFailed();
    expect(principalMirrorStatus()).toBe("failed");
    expect(principalNow()).toBeNull();

    // Only `setSubscribedVm` settles the account mirror to ready.
    accountStore.getState().setSubscribedVm({
      ...NO_ACCOUNT,
      configured: false,
      state: "none",
      revision: 2,
    });
    expect(principalMirrorStatus()).toBe("ready");
    expect(principalSettled()).toBe(true);
    expect(principalNow()).toContain("hq:");
  });

  it("onPrincipalMirrorStatus only fires on status transitions, ignoring unrelated dialog toggles and identical holder pushes", () => {
    const seen: string[] = [];
    const stop = onPrincipalMirrorStatus((status) => seen.push(status));

    // Unrelated UI toggles while pending do not notify.
    accountStore.getState().openEntry();
    accountStore.getState().closeEntry();
    expect(seen).toEqual([]);

    // Transition pending -> ready fires once.
    setAccount({ configured: false, state: "none" });
    hqHolderStore.getState().setHolder(ALICE);
    expect(seen).toEqual(["ready"]);

    // Unrelated UI toggles and identical holder pushes while ready do not fire.
    accountStore.getState().openEntry();
    accountStore.getState().closeEntry();
    hqHolderStore.getState().setHolder({ ...ALICE });
    expect(seen).toEqual(["ready"]);

    // Failure -> retry (pending) -> ready fires each transition once.
    accountStore.getState().markMirrorFailed();
    retryPrincipalMirrors();
    setAccount({ configured: false, state: "none" });
    expect(seen).toEqual(["ready", "failed", "pending", "ready"]);

    stop();
  });
});
