/**
 * A signed-in organisation account, as Rust would describe it (Epic 82), for
 * the suites that render something which depends on one. Each suite overrides
 * only the fields its case is about.
 */
import type { MatrixOfferVm, OrgAccountVm, ProviderOfferVm } from "@/lib/ipc/client";

export function accountVm(over: Partial<OrgAccountVm> = {}): OrgAccountVm {
  return {
    configured: true,
    id: "acme",
    name: "Acme",
    issuerHost: "id.acme.dev",
    repoHost: "git.acme.dev",
    repoMode: "same",
    state: "ready",
    sentence: "Up to date.",
    problem: false,
    attempt: null,
    identity: {
      login: "tgorka",
      displayName: "Tomasz Gorka",
      email: null,
      roles: ["keeper", "staff"],
    },
    device: {
      slug: "hesperia",
      name: "hesperia",
      class: "desktop",
      platform: "macos",
      version: "0.8.33",
      thisDevice: true,
    },
    devices: [
      {
        slug: "hesperia",
        name: "hesperia",
        class: "desktop",
        platform: "macos",
        version: "0.8.33",
        thisDevice: true,
      },
      {
        slug: "iphone-3f2a",
        name: "iphone-3f2a",
        class: "mobile",
        platform: "ios",
        version: null,
        thisDevice: false,
      },
    ],
    lastSyncedMs: null,
    faults: [],
    offers: { providers: [], matrix: [] },
    restore: { sentence: null, pending: [], listeningOff: false },
    revision: 0,
    ...over,
  };
}

/** An endpoint another device uses (Epic 84), signing with the account. */
export function providerOffer(over: Partial<ProviderOfferVm> = {}): ProviderOfferVm {
  return {
    key: "provider:hermes:https://hermes.acme.dev",
    kind: "hermes",
    name: "Acme Hermes",
    baseUrl: "https://hermes.acme.dev",
    credential: "account",
    devices: ["iphone-3f2a"],
    ...over,
  };
}

/** A Matrix account another device is signed in to (Epic 84). */
export function matrixOffer(over: Partial<MatrixOfferVm> = {}): MatrixOfferVm {
  return {
    key: "matrix:@tgorka:acme.dev",
    userId: "@tgorka:acme.dev",
    homeserverUrl: "https://matrix.acme.dev/",
    kind: "password",
    devices: ["iphone-3f2a"],
    ...over,
  };
}
