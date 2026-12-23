import { describe, expect, it } from "vitest";
import type { ConfigLayersState } from "@/lib/stores/config-layers";
import { decidedBy, settingLayer } from "./setting-layer";

const KEY = "recording.segment_mb";
const files = (...keys: string[]): ConfigLayersState => ({
  layers: {
    overrides: keys.map((key) => ({
      key,
      tier: "userGlobal",
      path: "/home/ada/.keeper/keeper.toml",
      folder: null,
      source: "your settings file, for every machine and folder",
    })),
    faults: [],
    mainFolder: null,
    summary: "",
  },
  error: null,
  applySnapshot: () => {},
  applyFailure: () => {},
});

describe("whose value a setting has (E03-REQ-14, E03-REQ-15)", () => {
  it("is this device's when it was set here, and keeper's own when it never was", () => {
    expect(settingLayer(files(), KEY, true)).toEqual({ layer: "this device", off: null });
    expect(settingLayer(files(), KEY, false)).toEqual({ layer: "keeper's own", off: null });
  });

  it("is all the person's devices' where their account carries it, and keeper's own as before", () => {
    expect(settingLayer(files(), KEY, true, true)).toEqual({
      layer: "all your devices",
      off: null,
    });
    expect(settingLayer(files(), KEY, false, true).layer).toBe("keeper's own");
    // A file on this device still decides over the account.
    expect(settingLayer(files(KEY), KEY, true, true).off).not.toBeNull();
  });

  it("is the file's that decides it, in the file's own sentence, and cannot be changed here", () => {
    for (const set of [true, false]) {
      expect(settingLayer(files(KEY), KEY, set)).toEqual({
        layer: "your settings file, for every machine and folder",
        off: "It is set there, so it cannot be changed here.",
      });
    }
    // Another key's file says nothing of this one.
    expect(settingLayer(files("recording.fps"), KEY, true).layer).toBe("this device");
  });

  it("is not guessed while the settings files were not read", () => {
    const unread = { ...files(), layers: null, error: "unread" };
    expect(settingLayer(unread, KEY, true)).toEqual({ layer: "not known", off: null });
  });

  it("may be a layer that is no settings file, by its words", () => {
    expect(decidedBy("the settings of alpha").layer).toBe("the settings of alpha");
  });
});
