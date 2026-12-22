/** The line beside a settings file (E04-REQ-13, E04-REQ-14): who publishes, and what is asked. */
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { EditedFile, SettingsPublicationVm } from "@/lib/ipc/client";
import { settingsPublication, settingsPublish } from "@/lib/ipc/client";
import {
  NOT_HANDED_OVER,
  PUBLICATION_POLL_MS,
  useSettingsPublication,
} from "./use-settings-publication";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  settingsPublication: vi.fn(),
  settingsPublish: vi.fn(),
}));

const ask = vi.mocked(settingsPublication);
const publish = vi.mocked(settingsPublish);

const FILE: EditedFile = { profileId: "files-1", subpath: "settings/crew-card.toml" };
const vm = (
  state: SettingsPublicationVm["state"],
  sentence: string = state,
): SettingsPublicationVm => ({ state, sentence, again: false });

type Props = { file: EditedFile | null; text: string };
const mount = (props: Props) =>
  renderHook(({ file, text }: Props) => useSettingsPublication(file, text), {
    initialProps: props,
  });

beforeEach(() => {
  ask.mockReset().mockResolvedValue(null);
  publish.mockReset().mockResolvedValue(vm("published"));
});
afterEach(() => {
  vi.useRealTimers();
});

describe("useSettingsPublication", () => {
  it("only asks when a file opens or changes, and never for none", async () => {
    ask.mockResolvedValue(vm("notPublished"));
    const hook = mount({ file: null, text: "" });
    expect(ask).not.toHaveBeenCalled();
    hook.rerender({ file: FILE, text: "a" });
    await waitFor(() => expect(hook.result.current.publication).toEqual(vm("notPublished")));
    expect(ask).toHaveBeenCalledExactlyOnceWith(FILE, "a");
    hook.rerender({ file: { ...FILE }, text: "a" });
    expect(ask).toHaveBeenCalledTimes(1);
    hook.rerender({ file: FILE, text: "b" });
    expect(ask).toHaveBeenCalledTimes(2);
    hook.rerender({ file: null, text: "" });
    expect(hook.result.current.publication).toBeNull();
    expect(publish).not.toHaveBeenCalled();
  });

  it("publishes the text saved, once, and shows the answer over an older one", async () => {
    let older: (value: SettingsPublicationVm) => void = () => {};
    ask.mockReturnValueOnce(
      new Promise((resolve) => {
        older = resolve;
      }),
    );
    const hook = mount({ file: FILE, text: "a" });
    await act(async () => {
      const saved = hook.result.current.saved(FILE, "b");
      hook.rerender({ file: FILE, text: "b" });
      await saved;
    });
    await act(async () => older(vm("notPublished", "late")));
    expect(publish).toHaveBeenCalledExactlyOnceWith(FILE, "b");
    expect(ask).toHaveBeenCalledTimes(1);
    expect(hook.result.current.publication).toEqual(vm("published"));
  });

  it("asks on while the document waits, and stops once it is refused", async () => {
    vi.useFakeTimers();
    publish.mockResolvedValue(vm("waiting"));
    const hook = mount({ file: FILE, text: "a" });
    await act(async () => hook.result.current.saved(FILE, "a"));
    ask.mockClear().mockResolvedValueOnce(vm("waiting")).mockResolvedValue(vm("notPublished"));
    for (let n = 0; n < 5; n += 1) {
      await act(async () => vi.advanceTimersByTimeAsync(PUBLICATION_POLL_MS));
    }
    expect(ask).toHaveBeenCalledTimes(2);
    expect(hook.result.current.publication).toEqual(vm("notPublished"));
    expect(publish).toHaveBeenCalledTimes(1);
  });

  it("asks about the new name of a renamed file, also after it was saved unchanged", async () => {
    const entry = { server: "s", domain: "own", entryId: "e1" };
    ask.mockResolvedValue(vm("notPublished"));
    const hook = mount({ file: entry, text: "a" });
    await act(async () => hook.result.current.saved(entry, "a"));
    expect(hook.result.current.publication).toEqual(vm("published"));
    const renamed = { ...entry, name: "notes.toml" };
    ask.mockClear().mockResolvedValue(null);
    await act(async () => hook.rerender({ file: renamed, text: "a" }));
    expect(ask).toHaveBeenCalledExactlyOnceWith(renamed, "a");
    expect(hook.result.current.publication).toBeNull();
  });

  describe("when nothing answers a Save", () => {
    beforeEach(() => {
      vi.useFakeTimers();
      publish.mockRejectedValue({ message: "no such operation, domain or entity" });
    });
    const poll = () => act(async () => vi.advanceTimersByTimeAsync(PUBLICATION_POLL_MS));

    it("says a settings document is saved and not published, then what is true", async () => {
      ask.mockResolvedValue(vm("notPublished"));
      const hook = mount({ file: FILE, text: "a" });
      await act(async () => {});
      await act(async () => hook.result.current.saved(FILE, "a"));
      expect(hook.result.current.publication).toEqual({
        state: "notPublished",
        sentence: NOT_HANDED_OVER,
        again: true,
      });
      ask.mockRejectedValueOnce(new Error("still away")).mockResolvedValue(vm("waiting"));
      await poll();
      expect(hook.result.current.publication?.sentence).toBe(NOT_HANDED_OVER);
      await poll();
      expect(hook.result.current.publication).toEqual(vm("waiting"));
    });

    it("says nothing of an ordinary file, ever", async () => {
      const hook = mount({ file: FILE, text: "a" });
      await act(async () => {});
      await act(async () => hook.result.current.saved(FILE, "a"));
      expect(hook.result.current.publication).toBeNull();
      await poll();
      expect(hook.result.current.publication).toBeNull();
      ask.mockClear();
      await poll();
      expect(ask, "answered: not asked again").not.toHaveBeenCalled();
    });

    it("says nothing of a file nobody could say anything about, until somebody can", async () => {
      ask.mockRejectedValueOnce(new Error("away")).mockResolvedValue(vm("notPublished"));
      const hook = mount({ file: FILE, text: "a" });
      await act(async () => {});
      await act(async () => hook.result.current.saved(FILE, "a"));
      expect(hook.result.current.publication).toBeNull();
      await poll();
      expect(hook.result.current.publication).toEqual(vm("notPublished"));
    });
  });
});
