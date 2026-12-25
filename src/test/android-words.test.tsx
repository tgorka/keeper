/**
 * What a person reads on an Android tablet before the shelf is true there: no Keychain, no FileVault, no
 * Mac and no iPhone. The words are Rust's (`platform::android`), chosen by the platform facts.
 */
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import FACTS from "../../dev/android-facts-fixture.json";

vi.mock("@/lib/ipc/client", () => ({
  setEncryptionPosture: vi.fn(() => Promise.resolve()),
  iosSyncDisclosureShownGet: vi.fn(() => Promise.resolve(false)),
  iosSyncDisclosureShownSet: vi.fn(() => Promise.resolve()),
}));

/** The copy is read from the facts once, as a module loads: load it again under other facts. */
async function words() {
  vi.resetModules();
  const choice = await import("@/components/settings/at-rest-encryption-choice");
  const card = await import("@/components/settings/no-background-sync-disclosure");
  const notes = await import("@/lib/settings-device-notes");
  render(<choice.AtRestEncryptionChoice onResolved={() => {}} />);
  return [
    document.body.textContent,
    choice.SDK_STORE_UNENCRYPTED_STATUS,
    card.NO_BACKGROUND_SYNC_TITLE,
    card.NO_BACKGROUND_SYNC_SENTENCE,
    notes.STORE_PASSPHRASE_NOTE.text,
  ].join("\n");
}

const facts = (android?: typeof FACTS) => {
  window.__KEEPER_PLATFORM__ = {
    urlForm: android ? "localhost" : "scheme",
    tablet: android !== undefined,
    disclosure: null,
    ...(android ? { android } : {}),
  };
};

describe("the first screens", () => {
  beforeEach(() => vi.clearAllMocks());
  afterEach(() => {
    cleanup();
    window.__KEEPER_PLATFORM__ = undefined;
    vi.resetModules();
  });

  it("speak of the tablet and its Keystore on Android", async () => {
    facts(FACTS);
    const said = await words();
    expect(said).not.toMatch(/keychain|filevault|\bmac\b|iphone|apple/i);
    expect(said).toContain(FACTS.encryptionExplanation);
    expect(said).toContain(FACTS.storageHonesty);
    expect(said).toContain("Syncing on this tablet");
    expect(FACTS.cameraDenied).toContain("this tablet's Settings");
  });

  it("keep the iPhone's and the Mac's words where Rust gives no others", async () => {
    facts();
    const said = await words();
    expect(said).toContain("kept only in your Keychain");
    expect(said).toContain("rely on your Mac's FileVault");
    expect(said).toContain("Syncing on this iPhone");
  });
});
