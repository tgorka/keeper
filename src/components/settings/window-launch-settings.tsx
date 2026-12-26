/**
 * Startup & window preferences in Settings (epic-open-and-read, story 1.3; C1-REQ-08, C1-REQ-12):
 * - Start view (`ui.start_view`: River default, Chats, Home, Agents)
 * - Start full screen (`ui.start_fullscreen`: on by default on desktops)
 * - Open files in a separate window by default (`ui.open_files_in_window`: off by default)
 */
import { useEffect, useRef, useState } from "react";
import { FileControlled } from "@/components/settings/config-source-section";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Switch } from "@/components/ui/switch";
import { logFailure } from "@/lib/failure";
import {
  type StartView,
  uiOpenFilesInWindowGet,
  uiOpenFilesInWindowSet,
  uiStartFullscreenGet,
  uiStartFullscreenSet,
  uiStartViewGet,
  uiStartViewSet,
} from "@/lib/ipc/client";
import { useSettingLocked } from "@/lib/stores/config-layers";
import { openFilesPrefStore } from "@/lib/stores/open-files-pref";

const START_VIEW_OPTIONS: ReadonlyArray<{ value: StartView; label: string }> = [
  { value: "journey", label: "River" },
  { value: "inbox", label: "Chats" },
  { value: "home", label: "Home" },
  { value: "agents", label: "Agents" },
];

/** Which view keeper starts on: a computer's and a tablet's. A phone always starts on its chats. */
export function StartViewSetting({ open }: { open: boolean }) {
  const [startView, setStartView] = useState<StartView | undefined>(undefined);
  const startViewWriteId = useRef(0);
  const startViewLocked = useSettingLocked("ui.start_view");

  useEffect(() => {
    if (!open) return;
    setStartView(undefined);
    let live = true;
    void uiStartViewGet()
      .then((value) => {
        if (live) setStartView((value as string) === "sessions" ? "journey" : value);
      })
      .catch((raw: unknown) => {
        logFailure("settings.startViewGet")(raw);
        if (live) setStartView("journey");
      });
    return () => {
      live = false;
    };
  }, [open]);

  const onStartViewChange = (next: string) => {
    const value = next as StartView;
    startViewWriteId.current += 1;
    const id = startViewWriteId.current;
    const prev = startView ?? "journey";
    setStartView(value);
    void uiStartViewSet(value).catch((raw: unknown) => {
      logFailure("settings.startViewSet")(raw);
      if (id === startViewWriteId.current) setStartView(prev);
    });
  };

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center gap-2">
        <Label>Start view</Label>
        <FileControlled settingKey="ui.start_view" />
      </div>
      <RadioGroup
        value={startView ?? ""}
        onValueChange={onStartViewChange}
        aria-label="Start view"
        className="gap-2"
      >
        {START_VIEW_OPTIONS.map((option) => (
          <div key={option.value} className="flex items-center gap-2">
            <RadioGroupItem
              id={`start-view-${option.value}`}
              value={option.value}
              disabled={startView === undefined || startViewLocked}
            />
            <Label htmlFor={`start-view-${option.value}`} className="font-normal">
              {option.label}
            </Label>
          </div>
        ))}
      </RadioGroup>
      <p className="text-muted-foreground">
        Which view keeper opens at startup on desktops and tablets when you have not moved to
        another view first.
      </p>
    </div>
  );
}

export function WindowLaunchSettings({ open }: { open: boolean }) {
  const [startFullscreen, setStartFullscreen] = useState<boolean | undefined>(undefined);
  const fullscreenWriteId = useRef(0);
  const [openInWindow, setOpenInWindow] = useState<boolean | undefined>(undefined);
  const openInWindowWriteId = useRef(0);
  const startFullscreenLocked = useSettingLocked("ui.start_fullscreen");
  const openInWindowLocked = useSettingLocked("ui.open_files_in_window");

  useEffect(() => {
    if (!open) return;
    setStartFullscreen(undefined);
    setOpenInWindow(undefined);
    let live = true;
    void uiStartFullscreenGet()
      .then((value) => {
        if (live) setStartFullscreen(value);
      })
      .catch((raw: unknown) => {
        logFailure("settings.startFullscreenGet")(raw);
        if (live) setStartFullscreen(true);
      });
    void uiOpenFilesInWindowGet()
      .then((value) => {
        if (live) {
          setOpenInWindow(value);
          openFilesPrefStore.getState().setOpenInWindow(value);
        }
      })
      .catch((raw: unknown) => {
        logFailure("settings.openFilesInWindowGet")(raw);
        if (live) setOpenInWindow(false);
      });
    return () => {
      live = false;
    };
  }, [open]);

  const onStartFullscreenChange = (next: boolean) => {
    fullscreenWriteId.current += 1;
    const id = fullscreenWriteId.current;
    const prev = startFullscreen ?? true;
    setStartFullscreen(next);
    void uiStartFullscreenSet(next).catch((raw: unknown) => {
      logFailure("settings.startFullscreenSet")(raw);
      if (id === fullscreenWriteId.current) setStartFullscreen(prev);
    });
  };

  const onOpenInWindowChange = (next: boolean) => {
    openInWindowWriteId.current += 1;
    const id = openInWindowWriteId.current;
    const prev = openInWindow ?? false;
    setOpenInWindow(next);
    openFilesPrefStore.getState().setOpenInWindow(next);
    void uiOpenFilesInWindowSet(next).catch((raw: unknown) => {
      logFailure("settings.openFilesInWindowSet")(raw);
      if (id === openInWindowWriteId.current) {
        setOpenInWindow(prev);
        openFilesPrefStore.getState().setOpenInWindow(prev);
      }
    });
  };

  return (
    <div className="mt-2 flex flex-col gap-3 border-border border-t pt-3">
      <StartViewSetting open={open} />
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor="start-fullscreen">Start full screen</Label>
        <div className="flex shrink-0 items-center gap-2">
          <FileControlled settingKey="ui.start_fullscreen" />
          <Switch
            id="start-fullscreen"
            checked={startFullscreen ?? true}
            disabled={startFullscreen === undefined || startFullscreenLocked}
            onCheckedChange={onStartFullscreenChange}
          />
        </div>
      </div>
      <p className="text-muted-foreground">
        Open keeper full screen on desktops. On Linux it opens maximized, so your desktop's bar
        stays in view. Press F11 to enter or leave full screen.
      </p>
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor="open-files-in-window">Open files in a separate window</Label>
        <div className="flex shrink-0 items-center gap-2">
          <FileControlled settingKey="ui.open_files_in_window" />
          <Switch
            id="open-files-in-window"
            checked={openInWindow ?? false}
            disabled={openInWindow === undefined || openInWindowLocked}
            onCheckedChange={onOpenInWindowChange}
          />
        </div>
      </div>
      <p className="text-muted-foreground">
        When off, files opened from the river map or a search open inside keeper over the map. A
        separate window remains available on every open action.
      </p>
    </div>
  );
}
