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
import { onPrincipal, ownerNow, principalNow, principalSettled } from "./principal";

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

function setAccount(patch: Partial<OrgAccountVm> = {}): void {
  const prev = accountStore.getState().vm;
  accountStore.setState({
    vm: { ...NO_ACCOUNT, revision: prev.revision + 1, ...patch },
  });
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
  accountStore.setState({ vm: NO_ACCOUNT });
  hqHolderStore.setState({ holder: undefined });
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
});
