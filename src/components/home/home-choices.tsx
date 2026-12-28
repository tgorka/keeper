/**
 * What keeper shows on this device and which keeper it is: the channel, the features, and the
 * settings that could not be used. One component for Home and for the Settings stone on the river
 * (all-in-river E02-REQ-08), so both say and change the same.
 *
 * It decides nothing: Rust chose the channel, the hidden views, what may be changed and every
 * sentence. A fault is named by its drive's display name, never by a domain id, a document key or a
 * path (only an unpublished settings file refusal names its file to open it).
 */
import { type ReactNode, useId, useState } from "react";
import { Button } from "@/components/ui/button";
import { Lamp } from "@/components/ui/lamp";
import { useShellLayout } from "@/hooks/use-shell-layout";
import {
  type HomeChoice,
  type HomeChoiceOutcomeVm,
  type HomeChoiceStatusVm,
  type HomeFeatureOwnVm,
  type HomeFrom,
  type HomeSettingsFileVm,
  type HomeVm,
  homeChoose,
} from "@/lib/ipc/client";
import { pathLink } from "@/lib/links/keeper-link";
import { openKeeperLink } from "@/lib/links/open-link";
import { useHiddenViews } from "@/lib/stores/home";
import { cn } from "@/lib/utils";

type HomeFeature = HomeVm["features"][number];
type HomeScope = "all" | "device";

export const HOME_DEVICE_HEADING = "This device";
export const HOME_FAULTS_HEADING = "Settings that could not be used";
export const HOME_VISIBILITY_NOTE =
  "Hiding a feature only hides its view in keeper. It takes away no access.";

const CHANNEL_NAME: Record<HomeVm["channel"], string> = { latest: "Latest", nightly: "Nightly" };
const STAGE_NAME: Record<HomeFeature["stage"], string> = {
  latest: "Shown",
  nightly: "Shown on nightly only",
  off: "Hidden",
};
const STAGES: readonly HomeFeature["stage"][] = ["latest", "nightly", "off"];
/** Features that have no view yet: choosing them would change nothing. */
const WITHOUT_A_VIEW: ReadonlySet<string> = new Set(["admin", "messages"]);
/** What a list shows while only this device has a choice and all devices have none. */
const NOT_CHOSEN = "";
const NOT_CHOSEN_LABEL = "Not chosen";

/** Where a value was set, in a person's words. */
function sourceSentence(home: HomeVm, from: HomeFrom): string {
  switch (from.kind) {
    case "default":
      return "keeper's default";
    case "organisation":
      return `Set by ${home.organisation ?? "your organisation"}`;
    case "group":
      return `Set by ${displayNameOf(home, from.domain) ?? "one of your groups"}`;
    case "you":
      return "Set by you";
    case "device":
      return "Set for this device";
  }
}

/** A domain's display name among the drives, or `null`: its id is never shown. */
function displayNameOf(home: HomeVm, domain: string | null): string | null {
  return home.drives.find((drive) => drive.domain === domain)?.displayName ?? null;
}

/** Beside River where these choices stand on the map: only Home could undo it then. */
export const HOME_RIVER_NOTE = "Hiding River closes this map. Home can show it again.";

/** Moves the focus from a Reset, which goes once it is pressed, to the list it stands beside. */
const toItsList = (reset: HTMLElement) =>
  reset.parentElement?.querySelector<HTMLSelectElement>("select")?.focus();

/**
 * The settings that could not be used, if any, then this device's channel and features. `onMap`: they
 * stand on a stone of the river, whose own name is a heading of level 3, so theirs begin at 4.
 */
export function HomeChoices({ home, onMap = false }: { home: HomeVm; onMap?: boolean }) {
  return (
    <>
      {home.faults.length > 0 && (
        <HomeGroup heading={HOME_FAULTS_HEADING} onMap={onMap}>
          <ul className="flex flex-col gap-2 text-sm">
            {home.faults.map((fault) => {
              const name = displayNameOf(home, fault.domain);
              return (
                <li
                  // One document can have several faults, told apart by what they say.
                  key={`${fault.domain}/${fault.key}/${fault.sentence}`}
                  className="flex items-start gap-2"
                >
                  <Lamp state="fault" label={null} className="mt-1.5" />
                  <span className="min-w-0">
                    {name !== null && <span className="font-medium">{name}: </span>}
                    {fault.sentence}
                  </span>
                </li>
              );
            })}
          </ul>
        </HomeGroup>
      )}
      <HomeGroup heading={HOME_DEVICE_HEADING} onMap={onMap}>
        <ThisDeviceSection home={home} onMap={onMap} />
      </HomeGroup>
    </>
  );
}

function ThisDeviceSection({ home, onMap }: { home: HomeVm; onMap: boolean }) {
  const Below = onMap ? "h5" : "h3";
  const { phone } = useShellLayout();
  const filesHidden = useHiddenViews().includes("files");
  const [scope, setScope] = useState<HomeScope>("all");
  const [channelNotice, setChannelNotice] = useState<HomeChoiceOutcomeVm | null>(null);
  const [featuresNotice, setFeaturesNotice] = useState<HomeChoiceOutcomeVm | null>(null);

  const { choices } = home;
  const canChangeChannel = choices.channels.allowed && home.channelsAllowed.length > 1;
  const canChangeAnyFeature =
    choices.features.allowed &&
    home.features.some(
      (feature) => !feature.locked && feature.id !== "settings" && !WITHOUT_A_VIEW.has(feature.id),
    );
  const showScopePicker = canChangeChannel || canChangeAnyFeature;

  const sharedReason =
    !choices.channels.allowed &&
    !choices.features.allowed &&
    choices.channels.reason !== null &&
    choices.channels.reason === choices.features.reason
      ? choices.channels.reason
      : null;

  const applyChoice = async (choice: HomeChoice) => {
    const setNotice = choice.kind === "channel" ? setChannelNotice : setFeaturesNotice;
    try {
      const outcome = await homeChoose(choice);
      setNotice(outcome.accepted ? null : outcome);
    } catch (error) {
      const message =
        error instanceof Error
          ? error.message
          : typeof error === "object" && error !== null && "message" in error
            ? String((error as { message: unknown }).message)
            : "keeper could not save this change.";
      setNotice({ accepted: false, sentence: message, file: null });
    }
  };

  const ownByFeature = new Map<string, HomeFeatureOwnVm>(
    choices.featureOwn.map((entry) => [entry.id, entry]),
  );

  const channelSelected =
    scope === "device"
      ? (choices.channelDevice ?? home.channel)
      : (choices.channelAll ?? (home.channelFrom.kind === "device" ? NOT_CHOSEN : home.channel));
  const canResetChannel =
    canChangeChannel &&
    (scope === "device" ? choices.channelDevice !== null : choices.channelAll !== null);

  const scopeGroupId = useId();
  const selectClass = cn(
    "rounded-md border border-border bg-secondary px-2.5 py-1 text-foreground outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring",
    phone ? "min-h-11 text-base md:text-sm" : "min-h-8 text-sm",
  );

  return (
    <div className="flex flex-col gap-4 text-sm">
      {sharedReason !== null && <p className="text-muted-foreground">{sharedReason}</p>}

      {showScopePicker && (
        <fieldset className="flex flex-wrap items-center gap-2 border-0 p-0">
          <legend className="sr-only">Apply changes to</legend>
          <span aria-hidden="true" className="text-muted-foreground text-xs">
            Apply changes to
          </span>
          <div className="inline-flex flex-wrap gap-1 rounded-lg border border-border bg-card p-1">
            {(
              [
                ["all", "All my devices"],
                ["device", "This device"],
              ] as const
            ).map(([value, label]) => {
              const checked = scope === value;
              return (
                <label
                  key={value}
                  className={cn(
                    "relative inline-flex cursor-pointer items-center rounded-md px-2.5 py-1 font-medium text-xs transition-colors has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-ring",
                    phone ? "min-h-11" : "min-h-8",
                    checked
                      ? "bg-primary text-primary-foreground"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  <input
                    type="radio"
                    name={scopeGroupId}
                    value={value}
                    checked={checked}
                    onChange={() => setScope(value)}
                    className="sr-only"
                  />
                  {label}
                </label>
              );
            })}
          </div>
        </fieldset>
      )}

      <div className="flex flex-col gap-2 rounded-xl border border-border p-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="min-w-0">
            <p className="font-medium">Channel: {CHANNEL_NAME[home.channel]}</p>
            <p className="text-muted-foreground text-xs">
              {sourceSentence(home, home.channelFrom)}
            </p>
          </div>
          {canChangeChannel && (
            <div className="flex min-w-0 max-w-full flex-wrap items-center gap-2">
              <select
                aria-label="Channel"
                value={channelSelected}
                onChange={(event) => {
                  const next = event.target.value as HomeVm["channel"];
                  void applyChoice({ kind: "channel", scope, channel: next });
                }}
                className={selectClass}
              >
                {channelSelected === NOT_CHOSEN && (
                  <option value={NOT_CHOSEN} disabled>
                    {NOT_CHOSEN_LABEL}
                  </option>
                )}
                {home.channelsAllowed.map((channel) => (
                  <option key={channel} value={channel}>
                    {CHANNEL_NAME[channel]}
                  </option>
                ))}
              </select>
              {canResetChannel && (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  aria-label="Reset channel"
                  onClick={({ currentTarget }) => {
                    toItsList(currentTarget);
                    void applyChoice({ kind: "channel", scope, channel: null });
                  }}
                  className={phone ? "min-h-11" : "min-h-8"}
                >
                  Reset
                </Button>
              )}
            </div>
          )}
        </div>
        {sharedReason === null && !choices.channels.allowed && choices.channels.reason !== null && (
          <p className="text-muted-foreground text-xs">{choices.channels.reason}</p>
        )}
        <ChoiceStatus status={choices.channels.status} />
        <ChoiceNotice notice={channelNotice} filesHidden={filesHidden} phone={phone} />
      </div>

      {home.features.length > 0 && (
        <div className="flex flex-col gap-3 rounded-xl border border-border p-3">
          <div className="flex flex-col gap-1">
            <Below className="font-heading font-semibold text-sm">Features</Below>
            <p className="text-muted-foreground text-xs">{HOME_VISIBILITY_NOTE}</p>
            {sharedReason === null &&
              !choices.features.allowed &&
              choices.features.reason !== null && (
                <p className="text-muted-foreground text-xs">{choices.features.reason}</p>
              )}
          </div>
          <ChoiceStatus status={choices.features.status} />
          <ChoiceNotice notice={featuresNotice} filesHidden={filesHidden} phone={phone} />
          <ul className="flex flex-col divide-y divide-border">
            {home.features.map((feature) => {
              if (WITHOUT_A_VIEW.has(feature.id)) {
                return null;
              }
              const own = ownByFeature.get(feature.id);
              const isSettings = feature.id === "settings";
              const editable = choices.features.allowed && !feature.locked && !isSettings;
              const selected =
                scope === "device"
                  ? (own?.device ?? feature.stage)
                  : (own?.all ?? (feature.from.kind === "device" ? NOT_CHOSEN : feature.stage));
              const canReset =
                editable && (scope === "device" ? own?.device != null : own?.all != null);
              return (
                <li
                  key={feature.id}
                  className="flex flex-wrap items-center justify-between gap-2 py-2.5 first:pt-0 last:pb-0"
                >
                  <div className="min-w-0">
                    <p className="font-medium">{feature.title}</p>
                    <p className="text-muted-foreground text-xs">
                      {isSettings ? (
                        "Always shown"
                      ) : (
                        <>
                          {sourceSentence(home, feature.from)}
                          {feature.locked && " · Locked"}
                          {scope === "all" && own?.device != null && !feature.locked && (
                            <>: {STAGE_NAME[own.device]}</>
                          )}
                        </>
                      )}
                    </p>
                    {onMap && editable && feature.id === "river" && (
                      <p className="text-muted-foreground text-xs">{HOME_RIVER_NOTE}</p>
                    )}
                  </div>
                  {editable ? (
                    <div className="flex min-w-0 max-w-full flex-wrap items-center gap-2">
                      <select
                        aria-label={feature.title}
                        value={selected}
                        onChange={(event) => {
                          const next = event.target.value as HomeFeature["stage"];
                          void applyChoice({
                            kind: "feature",
                            feature: feature.id,
                            scope,
                            stage: next,
                          });
                        }}
                        className={selectClass}
                      >
                        {selected === NOT_CHOSEN && (
                          <option value={NOT_CHOSEN} disabled>
                            {NOT_CHOSEN_LABEL}
                          </option>
                        )}
                        {STAGES.map((stage) => (
                          <option key={stage} value={stage}>
                            {STAGE_NAME[stage]}
                          </option>
                        ))}
                      </select>
                      {canReset && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          aria-label={`Reset ${feature.title}`}
                          onClick={({ currentTarget }) => {
                            toItsList(currentTarget);
                            void applyChoice({
                              kind: "feature",
                              feature: feature.id,
                              scope,
                              stage: null,
                            });
                          }}
                          className={phone ? "min-h-11" : "min-h-8"}
                        >
                          Reset
                        </Button>
                      )}
                    </div>
                  ) : (
                    <span className="shrink-0 text-muted-foreground text-xs">
                      {STAGE_NAME[feature.stage]}
                    </span>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      )}
    </div>
  );
}

function ChoiceStatus({ status }: { status: HomeChoiceStatusVm | null }) {
  if (status === null) {
    return null;
  }
  const isFault = status.state === "refused";
  return (
    <p
      role={isFault ? "alert" : "status"}
      className={cn(
        "flex items-start gap-2 text-xs",
        isFault ? "text-destructive" : "text-muted-foreground",
      )}
    >
      <Lamp state={isFault ? "fault" : "working"} label={null} className="mt-1" />
      <span className="min-w-0">{status.sentence}</span>
    </p>
  );
}

function ChoiceNotice({
  notice,
  filesHidden,
  phone,
}: {
  notice: HomeChoiceOutcomeVm | null;
  filesHidden: boolean;
  phone: boolean;
}) {
  if (notice === null || notice.sentence === null) {
    return null;
  }
  const openFile = (file: HomeSettingsFileVm) => {
    void openKeeperLink(pathLink(file.domain, file.path));
  };
  return (
    <div role="alert" className="flex flex-col gap-2 text-destructive text-xs">
      <p className="flex items-start gap-2">
        <Lamp state="fault" label={null} className="mt-1" />
        <span className="min-w-0">{notice.sentence}</span>
      </p>
      {notice.file !== null && !filesHidden && (
        <div>
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => {
              if (notice.file !== null) {
                openFile(notice.file);
              }
            }}
            className={phone ? "min-h-11" : "min-h-8"}
          >
            Open settings file
          </Button>
        </div>
      )}
    </div>
  );
}

/** A part of Home under its heading. */
export function HomeGroup({
  heading,
  onMap = false,
  children,
}: {
  heading: string;
  onMap?: boolean;
  children: ReactNode;
}) {
  const id = useId();
  const Heading = onMap ? "h4" : "h2";
  return (
    <section aria-labelledby={id} className="flex flex-col gap-3">
      <Heading id={id} className="font-heading font-semibold text-sm">
        {heading}
      </Heading>
      {children}
    </section>
  );
}
