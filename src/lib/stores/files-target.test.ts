import { beforeEach, describe, expect, it } from "vitest";
import { filesTargetStore, showEntryInFiles } from "@/lib/stores/files-target";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";

const PLACE = { domain: "tgdrive", drive: "tgdrive", folder: "reports", entryId: "E1" };

describe("an Open in Files target", () => {
  beforeEach(() => {
    primaryViewStore.setState({ view: "graph" });
    filesTargetStore.setState({ target: null });
  });

  it("switches to Files and waits there for its drive's browser", () => {
    showEntryInFiles(PLACE);
    expect(primaryViewStore.getState().view).toBe("files");
    expect(filesTargetStore.getState().target).toMatchObject(PLACE);
  });

  it("is let go when the person leaves Files before its drive's browser took it", () => {
    showEntryInFiles(PLACE);
    primaryViewStore.getState().setView("notes");
    expect(filesTargetStore.getState().target).toBeNull();
    // Coming back to Files later moves no browser.
    primaryViewStore.getState().setView("files");
    expect(filesTargetStore.getState().target).toBeNull();
  });

  it("leaves nothing waiting where Files is hidden", () => {
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["files"] }));
    showEntryInFiles(PLACE);
    expect(primaryViewStore.getState().view).toBe("graph");
    expect(filesTargetStore.getState().target).toBeNull();
    homeStore.getState().reset();
  });
});
