import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import type { EmbeddingModelVm } from "@/lib/ipc/client";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { notesSearchStateStore } from "@/lib/stores/notes-search-state";
import { NOTES_MEANING_OFF_NOTICE, SearchSettingsSection } from "./search-settings";

const mocks = vi.hoisted(() => ({
  names: ["index.md", "agents.md"],
  model: { provider: "p", model: "nomic" } as EmbeddingModelVm | null,
  setNames: vi.fn(),
  setModel: vi.fn(),
  providersList: vi.fn(),
  providerModels: vi.fn(),
}));
vi.mock("@/components/settings/config-source-section", () => ({ FileControlled: () => null }));
vi.mock("@/lib/ipc/client", () => ({
  notesServiceFileNamesGet: async () => mocks.names,
  notesServiceFileNamesSet: async (names: string[]) => {
    mocks.setNames(names);
    mocks.names = names.length ? ["custom.md", "log.md"] : [];
  },
  notesEmbeddingModelGet: async () => mocks.model,
  notesEmbeddingModelSet: async (model: unknown) => {
    mocks.setModel(model);
  },
  providersList: async () => mocks.providersList(),
  providerModels: async (provider: string) => mocks.providerModels(provider),
}));
beforeEach(() => {
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
  mocks.names = ["index.md", "agents.md"];
  mocks.model = { provider: "p", model: "nomic" };
  vi.clearAllMocks();
  notesSearchStateStore.setState({ byVault: {} });
});
it("round-trips comma-separated names, dropping empty and padded segments", async () => {
  render(<SearchSettingsSection open />);
  const input = await screen.findByDisplayValue("index.md, agents.md");
  fireEvent.change(input, { target: { value: " log.md , , custom.md, " } });
  fireEvent.blur(input);
  await waitFor(() => expect(input).toHaveValue("custom.md, log.md"));
  expect(mocks.setNames).toHaveBeenCalledWith(["log.md", "custom.md"]);
  fireEvent.change(input, { target: { value: "  " } });
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => expect(mocks.setNames).toHaveBeenLastCalledWith([]));
});
it("disables the embedding selector, states Notes is words-only, and never queries providers", async () => {
  render(<SearchSettingsSection open />);
  expect(await screen.findByText(NOTES_MEANING_OFF_NOTICE)).toBeInTheDocument();
  expect(
    await screen.findByText("Saved model p · nomic is kept in settings but not used."),
  ).toBeInTheDocument();
  expect(screen.getByRole("combobox", { name: "Embedding model" })).toBeDisabled();
  expect(mocks.providersList).not.toHaveBeenCalled();
  expect(mocks.providerModels).not.toHaveBeenCalled();
  expect(mocks.setModel).not.toHaveBeenCalled();
});
it("omits the saved-model status when no embedding model is saved", async () => {
  mocks.model = null;
  render(<SearchSettingsSection open />);
  expect(await screen.findByDisplayValue("index.md, agents.md")).toBeInTheDocument();
  expect(screen.getByText(NOTES_MEANING_OFF_NOTICE)).toBeInTheDocument();
  expect(screen.queryByText(/Saved model/)).not.toBeInTheDocument();
  expect(screen.getByRole("combobox", { name: "Embedding model" })).toBeDisabled();
});
it("shows search refusal sentences", () => {
  notesSearchStateStore.getState().apply({
    vaultId: "v",
    phase: "refused",
    indexed: 1,
    total: 1,
    embedded: 0,
    embeddable: 0,
    model: "",
    sentence: "Search index unavailable — rebuild the index.",
  });
  render(<SearchSettingsSection open />);
  expect(screen.getByText("Search index unavailable — rebuild the index.")).toBeInTheDocument();
});
it("does not offer the embedding picker on the phone capability tier", async () => {
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, notes: true });
  render(<SearchSettingsSection open />);
  expect(await screen.findByLabelText("Service files")).toBeInTheDocument();
  expect(screen.queryByRole("combobox", { name: "Embedding model" })).not.toBeInTheDocument();
});
