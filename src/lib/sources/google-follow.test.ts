import { describe, expect, it } from "vitest";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import {
  connectionFixture,
  connectionsFixture,
  documentFixture,
  followingFixture,
} from "@/test/connections-fixture";
import type { GoogleAddress } from "./google-address";
import {
  buildGoogleFollowChange,
  evaluateFollowOutcome,
  googlePickerNotice,
  inspectGoogleFollow,
  snapshotGoogleDocuments,
} from "./google-follow";

const DOC: GoogleAddress = {
  kind: "file",
  id: "1docAbc_99",
  include: "file:1docAbc_99",
  service: "docs",
};

const FOLDER: GoogleAddress = {
  kind: "folder",
  id: "1folderXyz_77",
  include: "folder:1folderXyz_77",
  service: "drive",
};

const googleDoc = (more: Partial<ConnectionDocumentVm> = {}): ConnectionDocumentVm =>
  documentFixture({
    provider: "google",
    account: "ada",
    secret: "op://connections/ada",
    include: ["contacts", "folder:1existing"],
    branch: null,
    direction: "both",
    every: "1h",
    runner: "runner-1",
    target: "files/papers",
    keepDays: null,
    trusted: true,
    ...more,
  });

describe("google-follow (Story 4.2, C4-REQ-07, C4-REQ-08)", () => {
  it("reports loading and error states cleanly", () => {
    expect(inspectGoogleFollow(null, null, "alpha", DOC)).toEqual({ status: "loading" });
    expect(inspectGoogleFollow(null, "Could not read connections.", "alpha", DOC)).toEqual({
      status: "error",
      message: "Could not read connections.",
    });
  });

  it("reports fixed reason before choosing when the person may not change connections", () => {
    const reason =
      "Only an owner of this drive changes its connections, and the server says you are none.";
    const vm = connectionsFixture(
      followingFixture("alpha", [connectionFixture({ name: "papers", document: googleDoc() })], {
        fixed: reason,
        again: true,
      }),
    );
    expect(inspectGoogleFollow(vm, null, "alpha", DOC)).toEqual({
      status: "fixed",
      reason,
      again: true,
    });
  });

  it("detects when the Google item is already followed and refuses duplicate changes", () => {
    const existing = googleDoc({ include: ["contacts", "file:1docAbc_99"] });
    const vm = connectionsFixture(
      followingFixture("alpha", [connectionFixture({ name: "papers", document: existing })]),
    );
    const inspected = inspectGoogleFollow(vm, null, "alpha", DOC);
    expect(inspected.status).toBe("already");
    if (inspected.status === "already") {
      expect(inspected.connection.name).toBe("papers");
      expect(inspected.pickerNotice).toContain("Google's own picker");
      expect(inspected.pickerNotice).toContain("op://connections/ada");
    }
    expect(buildGoogleFollowChange("papers", existing, DOC)).toBeNull();
  });

  it("reports none when the drive has no readable Google connection, ignoring GitHub and unread documents", () => {
    const vm = connectionsFixture(
      followingFixture("alpha", [
        connectionFixture({ name: "code", document: documentFixture() }),
        connectionFixture({
          name: "future",
          document: null,
          unread: {
            sentence: "extra: a connection has no such key.",
            text: 'version = 1\nprovider = "google"\nextra = true\n',
          },
        }),
      ]),
    );
    const inspected = inspectGoogleFollow(vm, null, "alpha", FOLDER);
    expect(inspected.status).toBe("none");
    if (inspected.status === "none") {
      expect(inspected.unreadCount).toBe(1);
      expect(inspected.pickerNotice).toContain("Google's own picker");
      expect(inspected.pickerNotice).toContain("files inside it");
    }
  });

  it("preserves every field in the document — including unknown properties — when appending include", () => {
    const was = {
      ...googleDoc(),
      futureField: "keep-me-verbatim",
    } as ConnectionDocumentVm & { futureField: string };
    const change = buildGoogleFollowChange("papers", was, DOC);
    expect(change).toEqual({
      kind: "replace",
      name: "papers",
      was,
      document: {
        ...was,
        include: ["contacts", "folder:1existing", "file:1docAbc_99"],
      },
    });
    expect(was.include).toEqual(["contacts", "folder:1existing"]);
  });

  it("snapshots readable Google documents independently of later mutations", () => {
    const doc = googleDoc();
    const drive = followingFixture("alpha", [connectionFixture({ name: "papers", document: doc })]);
    const snaps = snapshotGoogleDocuments(drive);
    doc.include.push("file:later");
    expect(snaps.get("papers")?.include).toEqual(["contacts", "folder:1existing"]);
  });

  it("names the secret reference or runner and Settings path in the Google picker notice", () => {
    const withSecret = googlePickerNotice("file", {
      name: "papers",
      document: { runner: "runner-1", secret: "op://connections/ada" },
    });
    expect(withSecret).toContain("Google's own picker");
    expect(withSecret).toContain("papers");
    expect(withSecret).toContain("runner-1");
    expect(withSecret).toContain("op://connections/ada");
    expect(withSecret).toContain("Settings › Sync & drives › Connections");

    const withoutSecret = googlePickerNotice("folder", {
      name: "team-docs",
      document: { runner: "runner-2", secret: null },
    });
    expect(withoutSecret).toContain("runner-2's Google sign-in picker");
    expect(withoutSecret).toContain("files inside it");
  });

  it("never claims followed while saving, offline, or refused, and confirms only once server-accepted", () => {
    const base = googleDoc();
    const withDoc = googleDoc({ include: [...base.include, DOC.include] });

    // Still saving (server hasn't answered yet)
    const savingVm = connectionsFixture(
      followingFixture("alpha", [
        connectionFixture({ name: "papers", document: withDoc, said: "Saving…" }),
      ]),
    );
    expect(evaluateFollowOutcome(savingVm, "alpha", "papers", DOC).phase).toBe("confirming");

    // Waiting offline
    const waitingVm = connectionsFixture(
      followingFixture(
        "alpha",
        [
          connectionFixture({
            name: "papers",
            document: withDoc,
            said: "Waiting. It is saved when this device is online.",
          }),
        ],
        { current: false },
      ),
    );
    const waiting = evaluateFollowOutcome(waitingVm, "alpha", "papers", DOC);
    expect(waiting.phase).toBe("waiting");
    expect(waiting.sentence).toContain("online");

    // Server refused via connection.said
    const refusedVm = connectionsFixture(
      followingFixture("alpha", [
        connectionFixture({
          name: "papers",
          document: base,
          said: "Not saved. It was changed elsewhere first. This is how it stands; make your change again.",
        }),
      ]),
    );
    expect(evaluateFollowOutcome(refusedVm, "alpha", "papers", DOC)).toEqual({
      phase: "refused",
      sentence:
        "Not saved. It was changed elsewhere first. This is how it stands; make your change again.",
    });

    // Server refused via drive.fixed (not owner)
    const notOwnerVm = connectionsFixture(
      followingFixture("alpha", [connectionFixture({ name: "papers", document: base })], {
        fixed:
          "Only an owner of this drive changes its connections, and the server says you are none.",
        again: true,
      }),
    );
    expect(evaluateFollowOutcome(notOwnerVm, "alpha", "papers", DOC)).toEqual({
      phase: "refused",
      sentence:
        "Only an owner of this drive changes its connections, and the server says you are none.",
    });

    // Not yet reflected in ConnectionsVm
    const staleVm = connectionsFixture(
      followingFixture("alpha", [
        connectionFixture({ name: "papers", document: base, said: null }),
      ]),
    );
    expect(evaluateFollowOutcome(staleVm, "alpha", "papers", DOC).phase).toBe("confirming");

    // Confirmed by the server
    const confirmedVm = connectionsFixture(
      followingFixture("alpha", [
        connectionFixture({ name: "papers", document: withDoc, said: null }),
      ]),
    );
    const confirmed = evaluateFollowOutcome(confirmedVm, "alpha", "papers", DOC);
    expect(confirmed.phase).toBe("followed");
    expect(confirmed.sentence).toBe("Followed by papers (into files/papers).");
    if (confirmed.phase === "followed") {
      expect(confirmed.pickerNotice).toContain("Google's own picker");
    }
  });
});
