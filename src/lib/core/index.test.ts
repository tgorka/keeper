import { afterEach, describe, expect, it } from "vitest";
import { type CoreTransport, createCoreClient } from "./client";
import { coreClient, installCoreClient, resetCoreClientForTest } from "./index";

const NOWHERE: CoreTransport = {
  call: () => Promise.reject(new Error("unused")),
  watch: () => Promise.reject(new Error("unused")),
  cancel: () => Promise.resolve(),
  describe: () => Promise.reject(new Error("unused")),
};

describe("installCoreClient", () => {
  afterEach(() => resetCoreClientForTest());

  it("makes the installed client the document's one", () => {
    resetCoreClientForTest();
    const installed = createCoreClient(NOWHERE);
    installCoreClient(installed);
    expect(coreClient()).toBe(installed);
    expect(coreClient()).toBe(installed);
  });

  it("throws when the document already made its client", () => {
    resetCoreClientForTest();
    const first = coreClient();
    expect(() => installCoreClient(createCoreClient(NOWHERE))).toThrow(/already/);
    expect(coreClient()).toBe(first);
  });

  it("throws on a second install", () => {
    resetCoreClientForTest();
    installCoreClient(createCoreClient(NOWHERE));
    expect(() => installCoreClient(createCoreClient(NOWHERE))).toThrow(/already/);
  });
});
