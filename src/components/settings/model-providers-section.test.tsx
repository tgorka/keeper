import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ModelProviderVm } from "@/lib/ipc/client";
import {
  MODEL_PROVIDERS_SECTION_NOTE,
  ModelProvidersSection,
  PROVIDERS_SECRET_MISSING_CAPTION,
  providerRemovalSentence,
} from "./model-providers-section";

const mocks = vi.hoisted(() => ({
  providers: [] as ModelProviderVm[],
}));

vi.mock("@/lib/ipc/client", () => ({
  providersList: async () => mocks.providers,
  providerProbe: vi.fn(),
  providerRemove: vi.fn(),
  providerSave: vi.fn(),
  providerCredentialSourceGet: vi.fn(async () => "keychain"),
  providerCredentialSourceSet: vi.fn(),
  accountOfferAddProvider: vi.fn(),
}));

beforeEach(() => {
  mocks.providers = [];
  vi.clearAllMocks();
});

describe("ModelProvidersSection words-only disclosure", () => {
  it("states plainly that Notes searches by words only and sends nothing to providers", async () => {
    render(<ModelProvidersSection open />);
    const note = await screen.findByText(MODEL_PROVIDERS_SECTION_NOTE);
    expect(note).toBeInTheDocument();
    expect(MODEL_PROVIDERS_SECTION_NOTE).toMatch(/words only/i);
    expect(MODEL_PROVIDERS_SECTION_NOTE).toMatch(/does not send notes or search queries/i);
    expect(MODEL_PROVIDERS_SECTION_NOTE).not.toMatch(/asks one of these for the meaning/i);
  });

  it("keeps missing-secret and removal copy consistent with words-only Notes search", () => {
    expect(PROVIDERS_SECRET_MISSING_CAPTION).not.toMatch(/notes search asks/i);
    expect(PROVIDERS_SECRET_MISSING_CAPTION).toMatch(/testing this provider/i);
    const removal = providerRemovalSentence("Local Ollama");
    expect(removal).toContain("Local Ollama is removed");
    expect(removal).toMatch(/words only/i);
    expect(removal).not.toMatch(/falls back to words until you choose another model/i);
    expect(providerRemovalSentence(null)).toBe("");
  });
});
