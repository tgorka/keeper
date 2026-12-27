import { describe, expect, it } from "vitest";
import { foldersOf } from "./recording-kinds";

describe("foldersOf", () => {
  it("names each folder as the archive does, below the folder its drive keeps recordings in", () => {
    const said = {
      sorted: true,
      stay: true,
      unread: false,
      drives: [
        {
          profileId: "tg",
          recordings: [
            // A role may name its folder in other capitals than the drive.
            { folder: "40-Media/recordings/2026/one" },
            { folder: "elsewhere/two", sessionId: "outside.two" },
          ],
        },
        { profileId: "root", recordings: [{ folder: "2026/three" }] },
        // A drive that keeps none on this device: the archive has nothing of it.
        { profileId: "away", recordings: [{ folder: "sound/four" }] },
      ],
    };
    const profiles = [
      { id: "tg", subfolder: "40-media/recordings" },
      { id: "root", subfolder: "" },
    ];
    expect(foldersOf(said, profiles)).toEqual({
      stay: true,
      of: ["tg/2026/one", "root/2026/three"],
      sessions: ["tg/outside.two"],
    });
    expect(foldersOf({ ...said, stay: false, drives: [] }, profiles)).toEqual({
      stay: false,
      of: [],
      sessions: [],
    });
  });
});
