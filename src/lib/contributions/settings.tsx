/**
 * Settings section component id → what it renders, and what of it is this
 * device's own (story 124.2, MA/AD-9).
 *
 * The composition root of Settings, outside `src/components/` like
 * `src/lib/viewers/components.tsx`: `SettingsBody` draws the present sections
 * of the shell registry, in the registry's categories and order, through this
 * table, and imports no feature's section itself. Whether a section exists on
 * this build is its contribution's condition (`keeper-app-api`), evaluated
 * against the live capability mirror; several sections also render themselves
 * away (Quick capture without a vault, Sessions without a zone, Default agent
 * without an agent), which the category list measures from the DOM.
 *
 * Each binding is a render function, not a component, so the element a
 * section draws — and its `key` — is exactly the one Settings drew before.
 *
 * `src/test/contribution-bindings.test.ts` fails on a section the registry
 * names that this table does not bind, and on a binding no section names.
 */

import { Component, lazy, type ReactNode, Suspense, useEffect, useState } from "react";
import { AlwaysAllowedSection } from "@/components/agents/always-allowed-section";
import { Coming, NotRead } from "@/components/coming";
import { CompanionSection } from "@/components/companion/companion-section";
import { CaptureSettingsSection } from "@/components/notes/capture-settings";
import { SearchSettingsSection } from "@/components/notes/search-settings";
import { AboutSection } from "@/components/settings/about-section";
import { AccountSection } from "@/components/settings/account-section";
import { AgentInstancesSection } from "@/components/settings/agent-instances-section";
import { AgentsServerSection } from "@/components/settings/agents-server-section";
import { ConfigSourceSection } from "@/components/settings/config-source-section";
import { DefaultAgentSection } from "@/components/settings/default-agent-section";
import { DeviceNameSection } from "@/components/settings/device-name-section";
import { JobsSection } from "@/components/settings/jobs-section";
import { LeftOutSection } from "@/components/settings/left-out-section";
import { LocalApiSection } from "@/components/settings/local-api-section";
import { ModelProvidersSection } from "@/components/settings/model-providers-section";
import { OldAgentRoomsSection } from "@/components/settings/old-agent-rooms-section";
import { ProposedTextsLater } from "@/components/settings/proposed-texts-later";
import type { SettingsSectionSlot } from "@/components/settings/settings-categories";
import {
  BackgroundSection,
  EncryptionSection,
  NotificationsSection,
  PrivacySection,
  RecordingSection,
  SetupSection,
  ShortcutsSection,
  StorageSection,
} from "@/components/settings/settings-dialog";
import { SyncSection } from "@/components/settings/sync-section";
import { TelemetrySection } from "@/components/settings/telemetry-section";
import { TranscriptionSection } from "@/components/settings/transcription-section";
import { VoiceSection } from "@/components/settings/voice-section";
import { StartViewSetting } from "@/components/settings/window-launch-settings";
import { logFailure } from "@/lib/failure";
import type { CapabilitiesVm } from "@/lib/ipc/client";
import {
  CAPTURE_NOTE,
  DEVICE_NAME_NOTE,
  type DeviceNote,
  ENDPOINT_KEY_NOTE,
  LAUNCH_AT_LOGIN_NOTE,
  RECORDING_FOLDER_NOTE,
  SHORTCUTS_NOTE,
  STORE_PASSPHRASE_NOTE,
  STORE_POSTURE_NOTE,
  VOICE_NOTE,
} from "@/lib/settings-device-notes";
import { usePlatformStore } from "@/lib/stores/platform";

/** Code of its own: the form is long, and few open it. A failure starts a fresh lazy generation on Try again. */
function nextConnections() {
  const loaded = lazy(() =>
    import("@/components/settings/connections-section")
      .then((module) => ({ default: module.ConnectionsSection }))
      .catch((raw: unknown) => {
        logFailure("settings.connections.load")(raw);
        if (loaded === connectionsLoader) connectionsLoader = nextConnections();
        throw raw;
      }),
  );
  return loaded;
}

let connectionsLoader = nextConnections();

class ConnectionsBoundary extends Component<
  { onAgain(): void; children: ReactNode },
  { failed: boolean }
> {
  override state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  override render() {
    return this.state.failed ? (
      <NotRead
        what="Connections"
        onAgain={() => {
          this.setState({ failed: false });
          this.props.onAgain();
        }}
      />
    ) : (
      this.props.children
    );
  }
}

function ConnectionsSlot({ open }: { open: boolean }) {
  const [turn, setTurn] = useState(0);
  const Loaded = connectionsLoader;
  return (
    <ConnectionsBoundary key={turn} onAgain={() => setTurn((n) => n + 1)}>
      <Suspense fallback={<Coming what="Connections" />}>
        <Loaded open={open} />
      </Suspense>
    </ConnectionsBoundary>
  );
}

/** What every section of one Settings body shares. */
export interface SettingsScope {
  /** The hydration signal each section takes: it reads from Rust when this flips true. */
  open: boolean;
  /** Close the surface Settings is in (the setup action replaces it). */
  onOpenChange: (open: boolean) => void;
  /**
   * Bumped when this device is renamed, so the Device section re-reads the
   * identity the new name rides in (the trailer, the conflict-copy names).
   */
  deviceRevision: number;
  /** Say this device was renamed. */
  deviceRenamed: () => void;
}

export interface SettingsSectionBinding {
  render: (scope: SettingsScope) => ReactNode;
  /** What in the section is this device's own; a function where a capability decides it. */
  staysHere?: readonly DeviceNote[] | ((capabilities: CapabilitiesVm) => readonly DeviceNote[]);
}

/** On a computer it is the Background section's, which no tablet has. */
function TabletStartView({ open }: { open: boolean }) {
  const tablet = usePlatformStore((s) => s.tablet);
  return tablet ? (
    <div className="mt-4 border-border border-t pt-3 text-sm">
      <StartViewSetting open={open} />
    </div>
  ) : null;
}

/** Section component id → its binding. */
export const SETTINGS_SECTIONS: Readonly<Record<string, SettingsSectionBinding>> = {
  // An account is how settings arrive on a device, so setting one up is the
  // first thing Settings offers (Epic 82, UX-DR116).
  account: { render: ({ open }) => <AccountSection open={open} /> },
  // Its own section, not a block inside Sync: the device name rides every
  // commit's `Keeper-Device` trailer and names this machine in conflict-copy
  // filenames, so a rename re-keys the Device section below.
  "device-name": {
    render: ({ open, deviceRenamed }) => (
      <DeviceNameSection open={open} onChanged={deviceRenamed} />
    ),
    staysHere: [DEVICE_NAME_NOTE],
  },
  encryption: { render: () => <EncryptionSection /> },
  setup: { render: ({ onOpenChange }) => <SetupSection onOpenChange={onOpenChange} /> },
  notifications: {
    render: ({ open }) => (
      <>
        <NotificationsSection open={open} />
        <TabletStartView open={open} />
      </>
    ),
  },
  background: {
    render: ({ open }) => <BackgroundSection open={open} />,
    staysHere: (capabilities) => (capabilities.launchAtLogin ? [LAUNCH_AT_LOGIN_NOTE] : []),
  },
  "default-agent": { render: ({ open }) => <DefaultAgentSection open={open} /> },
  "agents-server": { render: ({ open }) => <AgentsServerSection open={open} /> },
  // The local socket (123.4, UX-DR-E123-1): desktop-only; renders itself away
  // where the wire commands answer `unsupported`. Proposals are decided there, so
  // the texts a model proposed for the folders stand before it (D-85).
  "local-api": {
    render: ({ open }) => (
      <>
        <ProposedTextsLater open={open} />
        <LocalApiSection open={open} />
      </>
    ),
  },
  // The person's own coding-agent server on this device (companion E01 S6): a desktop's, and gone
  // where keeper hosts no companion.
  companion: { render: ({ open }) => <CompanionSection open={open} /> },
  "agent-instances": { render: ({ open }) => <AgentInstancesSection open={open} /> },
  "always-allowed": { render: ({ open }) => <AlwaysAllowedSection open={open} /> },
  "old-agent-rooms": { render: ({ open }) => <OldAgentRoomsSection open={open} /> },
  // The section renders itself away where `voice_availability` says
  // `unsupported` (AD-179): no capability flag gates voice.
  voice: { render: ({ open }) => <VoiceSection open={open} />, staysHere: [VOICE_NOTE] },
  capture: {
    render: ({ open }) => <CaptureSettingsSection open={open} />,
    staysHere: [CAPTURE_NOTE],
  },
  "notes-search": { render: ({ open }) => <SearchSettingsSection open={open} /> },
  search: { render: ({ open }) => <LeftOutSection open={open} /> },
  "model-providers": {
    render: ({ open }) => <ModelProvidersSection open={open} />,
    staysHere: [ENDPOINT_KEY_NOTE],
  },
  sync: { render: ({ open }) => <SyncSection open={open} /> },
  // What a drive follows outside keeper (D-88).
  connections: {
    render: ({ open }) => <ConnectionsSlot open={open} />,
  },
  jobs: { render: ({ open }) => <JobsSection open={open} /> },
  recording: {
    render: ({ open }) => <RecordingSection open={open} />,
    staysHere: [RECORDING_FOLDER_NOTE],
  },
  transcription: { render: ({ open }) => <TranscriptionSection open={open} /> },
  shortcuts: {
    render: ({ open }) => <ShortcutsSection open={open} />,
    staysHere: [SHORTCUTS_NOTE],
  },
  privacy: { render: ({ open }) => <PrivacySection open={open} /> },
  storage: {
    render: ({ open }) => <StorageSection open={open} />,
    staysHere: [STORE_POSTURE_NOTE, STORE_PASSPHRASE_NOTE],
  },
  diagnostics: { render: ({ open }) => <TelemetrySection open={open} /> },
  about: { render: ({ open }) => <AboutSection open={open} /> },
  // Rendered even when nothing is overridden (Story 46.7, AD-98): it is also
  // where a settings file that did not parse says so.
  "config-sources": { render: ({ open }) => <ConfigSourceSection open={open} /> },
};

/** What an unbound section says in place of its controls. */
export const UNBOUND_SECTION_SENTENCE = "This setting is not available in this build of keeper.";

const reported = new Set<string>();

function UnboundSection({ component }: { component: string }) {
  useEffect(() => {
    if (!reported.has(component)) {
      reported.add(component);
      logFailure("settings.unboundSection")(
        new Error(`no section is bound to the settings component "${component}"`),
      );
    }
  }, [component]);
  return <p className="text-muted-foreground text-sm">{UNBOUND_SECTION_SENTENCE}</p>;
}

/** The slot a present section fills: its bound element and notes, or one sentence if unbound. */
export function settingsSectionSlot(
  component: string,
  scope: SettingsScope,
  capabilities: CapabilitiesVm,
): SettingsSectionSlot {
  const binding = SETTINGS_SECTIONS[component];
  if (binding === undefined) {
    return { node: <UnboundSection component={component} /> };
  }
  const notes = binding.staysHere;
  return {
    node: binding.render(scope),
    staysHere: typeof notes === "function" ? notes(capabilities) : notes,
  };
}
