/**
 * Integration tests for `usePageSession` + `PageView` with identity mirrors:
 * - Rejected `accountSubscribe` or `hqStatusSubscribe`, or Rust `holder: { kind: "failed" }`,
 *   exposes the retryable failure UI and restarts subscriptions on Try again.
 * - Credential rotation (`clientId` change for the same HQ actor) cleanly retires and reopens
 *   an already-open writable page so subsequent writes continue saving.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useAccountMirror } from "@/hooks/use-account-mirror";
import { useHqHolderMirror } from "@/hooks/use-hq-holder-mirror";
import type { CoreClient } from "@/lib/core";
import type { HqHolderVm } from "@/lib/ipc/gen/HqHolderVm";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import { band, page, words } from "@/lib/keeperbook/session/page-fixture";

const ipcMocks = vi.hoisted(() => ({
  drive: null as unknown as FakeDrive,
  accountFail: false,
  hqFail: false,
  hqHolder: undefined as HqHolderVm | undefined,
  accountCalls: 0,
  hqCalls: 0,
  pushHolder: null as ((holder: HqHolderVm | undefined) => void) | null,
}));

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const reads = () => ipcMocks.drive.reads;
  return {
    ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
    filesReadonlyGet: (domain: string, id: string) => reads().get(domain, id),
    filesReadonlyText: (domain: string, id: string) => reads().text(domain, id),
    filesReadonlyBytes: (domain: string, id: string) => reads().bytes(domain, id),
    filesReadonlyRoots: async () => [
      { domain: "alpha", drive: "main", write: { writable: true, reason: null } },
    ],
    listenAccountSetup: async () => () => {},
    accountSubscribe: async (onVm: (vm: unknown) => void) => {
      ipcMocks.accountCalls += 1;
      if (ipcMocks.accountFail) throw new Error("account subscribe failed");
      const { NO_ACCOUNT } = await import("@/lib/stores/account");
      onVm({ ...NO_ACCOUNT, configured: false, state: "none", revision: ipcMocks.accountCalls });
      return `acc-${ipcMocks.accountCalls}`;
    },
    accountUnsubscribe: async () => {},
    hqStatusSubscribe: async (onStatus: (vm: unknown) => void) => {
      ipcMocks.hqCalls += 1;
      if (ipcMocks.hqFail) throw new Error("hq status subscribe failed");
      const deliver = (holder: HqHolderVm | undefined) =>
        onStatus({ phase: "paired", databases: [], holder });
      ipcMocks.pushHolder = deliver;
      deliver(ipcMocks.hqHolder);
      return `hq-${ipcMocks.hqCalls}`;
    },
    hqStatusUnsubscribe: async () => {},
  };
});
vi.mock("@/lib/keeperbook/session/journal-store", async (importOriginal) => {
  const { MemoryDisk, MemoryLocks } = await import("@/lib/keeperbook/session/memory-store");
  const [disk, locks] = [new MemoryDisk(), new MemoryLocks()];
  return {
    ...(await importOriginal<typeof import("@/lib/keeperbook/session/journal-store")>()),
    journalStore: () => disk,
    journalLocks: () => locks,
  };
});

const WORK = "wiki/notebooks/Work";
const LOCATION = { ...TARGET, entryId: "p1", title: "One" };
const ALICE_1: HqHolderVm = {
  kind: "person",
  server: TARGET.server,
  actorId: "alice",
  clientId: "c-1",
};
const ALICE_2: HqHolderVm = {
  kind: "person",
  server: TARGET.server,
  actorId: "alice",
  clientId: "c-2",
};

beforeEach(async () => {
  vi.resetModules();
  ipcMocks.drive = new FakeDrive();
  ipcMocks.accountFail = false;
  ipcMocks.hqFail = false;
  ipcMocks.hqHolder = ALICE_1;
  ipcMocks.accountCalls = 0;
  ipcMocks.hqCalls = 0;
  ipcMocks.pushHolder = null;
  for (const at of ["wiki", "wiki/notebooks", WORK]) ipcMocks.drive.folders.add(at);
  ipcMocks.drive.file(
    "p1",
    `${WORK}/One.page.html`,
    page([band("b1", words("t1", "Words on it"))], "One"),
  );
  const core = await import("@/lib/core");
  const { client } = ipcMocks.drive;
  const call = client.call as (id: string, input: unknown) => Promise<unknown>;
  core.resetCoreClientForTest({
    ...client,
    call: async (id: string, input: unknown) =>
      id === "app.domains" ? { domains: [TARGET] } : call(id, input),
  } as unknown as CoreClient);
});

afterEach(cleanup);

async function mountHost() {
  const { PageView } = await import("./page-view");
  const { useAccountMirror: accountMirror } = await import("@/hooks/use-account-mirror");
  const { useHqHolderMirror: holderMirror } = await import("@/hooks/use-hq-holder-mirror");
  function Host() {
    accountMirror();
    holderMirror();
    return <PageView location={LOCATION} />;
  }
  render(<Host />);
}

// Keep static imports referenced for type-check clarity.
void useAccountMirror;
void useHqHolderMirror;

describe("usePageSession identity mirror failures & rotation", () => {
  it("shows Try again when accountSubscribe fails and opens after retrying", async () => {
    ipcMocks.accountFail = true;
    await mountHost();

    const retryButton = await screen.findByRole("button", { name: "Try again" });
    expect(ipcMocks.accountCalls).toBe(1);

    ipcMocks.accountFail = false;
    fireEvent.click(retryButton);
    await screen.findByText("Words on it");
    expect(ipcMocks.accountCalls).toBe(2);
  });

  it("blocks page access when accountSubscribe fails even after a positive-revision one-shot setVm", async () => {
    ipcMocks.accountFail = true;
    await mountHost();

    await screen.findByRole("button", { name: "Try again" });
    const { accountStore, NO_ACCOUNT } = await import("@/lib/stores/account");
    const { principalMirrorStatus, principalNow } = await import(
      "@/lib/keeperbook/session/principal"
    );

    // Deliver a one-shot command VM with positive revision while accountSubscribe is failed.
    act(() => {
      accountStore.getState().setVm({
        ...NO_ACCOUNT,
        configured: false,
        state: "none",
        revision: 2,
      });
    });
    expect(principalMirrorStatus()).toBe("failed");
    expect(principalNow()).toBeNull();
    expect(screen.queryByText("Words on it")).toBeNull();
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();

    // Once accountSubscribe recovers on Try again, the page opens cleanly.
    ipcMocks.accountFail = false;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await screen.findByText("Words on it");
  });

  it("shows Try again when hqStatusSubscribe fails and opens after retrying", async () => {
    ipcMocks.hqFail = true;
    await mountHost();

    const retryButton = await screen.findByRole("button", { name: "Try again" });
    expect(ipcMocks.hqCalls).toBe(1);

    ipcMocks.hqFail = false;
    fireEvent.click(retryButton);
    await screen.findByText("Words on it");
    expect(ipcMocks.hqCalls).toBeGreaterThanOrEqual(2);
  });

  it("shows Try again when Rust publishes holder { kind: 'failed' } and recovers on retry", async () => {
    ipcMocks.hqHolder = { kind: "failed" };
    await mountHost();

    const retryButton = await screen.findByRole("button", { name: "Try again" });
    expect(ipcMocks.hqCalls).toBe(1);

    ipcMocks.hqHolder = ALICE_1;
    fireEvent.click(retryButton);
    await screen.findByText("Words on it");
    expect(ipcMocks.hqCalls).toBeGreaterThanOrEqual(2);
  });

  it("reopens an open writable page cleanly when Alice's clientId rotates", async () => {
    await mountHost();
    await screen.findByText("Words on it");

    // Rotate clientId for the same actor while the page is mounted.
    act(() => {
      ipcMocks.pushHolder?.(ALICE_2);
    });

    // Page reopens under the new owner generation and renaming/saving still works.
    await screen.findByText("Words on it");
    fireEvent.click(await screen.findByRole("button", { name: /^Rename page/ }));
    const name = await screen.findByRole("textbox", { name: "Name" });
    fireEvent.change(name, { target: { value: "AfterRotate" } });
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    await waitFor(() =>
      expect([...ipcMocks.drive.files.values()].map((f) => f.path)).toEqual([
        `${WORK}/AfterRotate.page.html`,
      ]),
    );
  });

  it("ignores delayed callbacks from stopped link or retired mirror subscriptions so an obsolete HQ actor never returns", async () => {
    const callbacks: ((holder: HqHolderVm | undefined) => void)[] = [];
    const ipc = await import("@/lib/ipc/client");
    const subSpy = vi.spyOn(ipc, "hqStatusSubscribe").mockImplementation(async (onStatus) => {
      const push = (holder: HqHolderVm | undefined) =>
        onStatus({ phase: "paired", databases: [], holder } as unknown as Parameters<
          typeof onStatus
        >[0]);
      callbacks.push(push);
      push(ALICE_1);
      return `spy-${callbacks.length}`;
    });
    try {
      const { followStatus } = await import("@/lib/keeperbook/session/link");
      const { hqHolderStore } = await import("@/lib/stores/hq-holder");
      const { principalNow } = await import("@/lib/keeperbook/session/principal");
      const { useHqHolderMirror: holderMirror } = await import("@/hooks/use-hq-holder-mirror");
      const { accountStore, NO_ACCOUNT } = await import("@/lib/stores/account");
      accountStore.getState().setSubscribedVm({
        ...NO_ACCOUNT,
        configured: false,
        state: "none",
        revision: 1,
      });

      const BOB: HqHolderVm = {
        kind: "person",
        server: TARGET.server,
        actorId: "bob",
        clientId: "c-bob",
      };

      // Mount mirror #1, open & stop a link subscription, then unmount mirror #1 and mount mirror #2.
      function MirrorOnly() {
        holderMirror();
        return null;
      }
      const beforeMirror1 = callbacks.length;
      const first = render(<MirrorOnly />);
      await waitFor(() => expect(callbacks.length).toBeGreaterThan(beforeMirror1));
      const mirror1Push = callbacks[beforeMirror1];
      await waitFor(() => expect(hqHolderStore.getState().holder).toEqual(ALICE_1));

      const beforeLink = callbacks.length;
      const stopLink = followStatus(() => {});
      await waitFor(() => expect(callbacks.length).toBeGreaterThan(beforeLink));
      const linkPush = callbacks[beforeLink];
      stopLink();

      first.unmount();
      const beforeMirror2 = callbacks.length;
      render(<MirrorOnly />);
      await waitFor(() => expect(callbacks.length).toBeGreaterThan(beforeMirror2));
      const mirror2Push = callbacks[beforeMirror2];

      // Mirror #2 switches live actor to Bob.
      act(() => mirror2Push(BOB));
      expect(hqHolderStore.getState().holder).toEqual(BOB);
      const bobPrincipal = principalNow();

      // Delayed Alice callbacks from both the stopped link and retired mirror #1 must be ignored.
      act(() => {
        linkPush(ALICE_1);
        mirror1Push(ALICE_1);
      });
      expect(hqHolderStore.getState().holder).toEqual(BOB);
      expect(principalNow()).toBe(bobPrincipal);
    } finally {
      subSpy.mockRestore();
    }
  });
});
