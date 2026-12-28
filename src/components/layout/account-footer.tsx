/**
 * Sidebar-footer account switcher (Story 2.5, FR-4/FR-6, UX-DR18/UX-DR20).
 *
 * Lists every signed-in account as a switcher row: a hue-tinted initials
 * {@link Avatar}, a hue dot, the homeserver, and a 3-state sync glyph driven by
 * the per-account connection status (pending spinner / synced / offline gray).
 * Clicking a row filters the merged inbox to that account (click the active one
 * to clear). Each row carries a {@link DropdownMenu} with the account's acts,
 * which are data (`account-acts.ts`) that Options of the river map draws too:
 * what they ask is asked by `account-dialogs.tsx`, which the shell mounts and not
 * this menu. An always-present, never-count-gated "Add account" menu
 * sits below the rows: a Matrix account (the login overlay) or a keeper
 * account (the keeper-account dialog, reworded to "Change" once one is set
 * up). Collapsed, each row is an avatar-only button and the menu / add
 * controls become icon buttons.
 *
 * Renders only the Add account menu when there are no accounts.
 */
import { CloudOff, Loader2, MoreVertical, Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Avatar, AvatarFallback } from "@/components/ui/avatar";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Lamp } from "@/components/ui/lamp";
import { IconHint, Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import {
  type AccountChoice,
  type AccountPress,
  type AccountSwitch,
  addAccountActs,
  coverageAct,
  DO_NOT_DISTURB,
  filterAct,
  incognitoAct,
  SHARE_SETUP,
  settingsAct,
  signOutAct,
  VERIFY_NEEDED_WORD,
} from "@/lib/account-acts";
import { accountHueVar } from "@/lib/account-hue";
import { initials } from "@/lib/account-initials";
import type { AccountVm, ConnectionStatus } from "@/lib/ipc/client";
import { useAccountStore } from "@/lib/stores/account";
import { useAccountStatus } from "@/lib/stores/account-status";
import { useAccountsStore } from "@/lib/stores/accounts";
import { useShowVerifyBadgeForAccount } from "@/lib/stores/encryption-status";
import { cn } from "@/lib/utils";

interface AccountFooterProps {
  collapsed: boolean;
}

const FOCUS_RING = "focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none";
/** The homeserver host for a resolved homeserver URL, or the raw string when it
 * cannot be parsed as a URL. */
function homeserverLabel(homeserverUrl: string): string {
  try {
    return new URL(homeserverUrl).host;
  } catch {
    return homeserverUrl;
  }
}

/**
 * The sync glyph, a passive projection of the account's connection status: no
 * batch yet (`undefined`) → a syncing spinner; `offline` → a gray offline
 * cloud; `online` → nothing at all. Never a toast.
 *
 * `online` used to draw a check. It was on screen essentially always, which is
 * what made it useless: a mark that is present whenever nothing is wrong tells
 * a reader nothing when they look at it, and it cost a row that is now 130px
 * wide the space to say which account it is. The two states worth a glyph are
 * the two that are not fine, and those still have one.
 */
function SyncGlyph({ status }: { status: ConnectionStatus | undefined }) {
  if (status === undefined) {
    return (
      <Loader2
        aria-label="Syncing"
        className="size-3.5 shrink-0 animate-spin text-muted-foreground"
      />
    );
  }
  if (status === "offline") {
    return <CloudOff aria-label="Offline" className="size-3.5 shrink-0 text-muted-foreground" />;
  }
  return null;
}

/** The hue-tinted initials avatar for an account. */
function AccountAvatar({ account }: { account: AccountVm }) {
  return (
    <Avatar size="sm">
      <AvatarFallback
        style={{ backgroundColor: accountHueVar(account.hueIndex) }}
        className="font-medium text-white"
      >
        {initials(account.userId)}
      </AvatarFallback>
    </Avatar>
  );
}

/**
 * How something kept in Rust stands (`undefined` until that was read), and the way
 * to change it: it is shown at once, and taken back where it was not kept. The
 * newest press counts, so neither a slow read nor a slow write that failed can
 * clobber a newer selection (mirrors PrivacySection).
 */
function useKept<T>(
  subject: string,
  read: () => Promise<T>,
  write: (next: T) => Promise<void>,
): [T | undefined, (next: T, before: T) => void] {
  const [value, setValue] = useState<T | undefined>(undefined);
  const writeId = useRef(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: read once for each subject; the acts are made anew by every render.
  useEffect(() => {
    let cancelled = false;
    void read().then((v) => {
      if (!cancelled && writeId.current === 0) {
        setValue(v);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [subject]);
  const change = (next: T, before: T) => {
    writeId.current += 1;
    const id = writeId.current;
    setValue(next);
    write(next).catch(() => {
      if (id === writeId.current) {
        setValue(before);
      }
    });
  };
  return [value, change];
}

/** One of several for one account, as a submenu of radio items. */
function ChoiceSubmenu({ act, accountId }: { act: AccountChoice; accountId: string }) {
  const { mark: Mark, label, options } = act;
  const [value, choose] = useKept(accountId, act.read, act.choose);
  const chosen = options.find((option) => option.value === (value ?? null));
  return (
    <DropdownMenuSub>
      <DropdownMenuSubTrigger>
        {Mark && <Mark aria-hidden="true" />}
        {label}
      </DropdownMenuSubTrigger>
      <DropdownMenuSubContent>
        <DropdownMenuRadioGroup value={chosen?.id}>
          {options.map((option) => (
            <DropdownMenuRadioItem
              key={option.id}
              value={option.id}
              onSelect={() => choose(option.value, value ?? null)}
            >
              {option.label}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
      </DropdownMenuSubContent>
    </DropdownMenuSub>
  );
}

/**
 * A switch for all accounts, as Do not disturb (Story 10.2, FR-52). `onSelect` keeps
 * the menu open — the trailing check updates in place, matching a durable toggle.
 */
function SwitchItem({ act }: { act: AccountSwitch }) {
  const { mark: Mark, label } = act;
  const [value, turn] = useKept(act.id, act.read, act.turn);
  const on = value ?? false;
  return (
    // A `menuitemcheckbox`, not a `menuitem` with a tick drawn on it (Story 49).
    // The tick was the whole of the state and a tick is a picture: to anyone not
    // looking at this menu, an app-wide switch that silences every notification
    // on every account reported nothing at all about which way it was set.
    // `aria-checked` is the same fact in the vocabulary a menu has for it, and
    // the indicator now comes from the primitive rather than from a `ml-auto`
    // glyph beside the words.
    <DropdownMenuCheckboxItem
      checked={on}
      onSelect={(e) => {
        // Keep the menu open so the trailing check reflects the new state in place.
        e.preventDefault();
      }}
      onCheckedChange={() => turn(!on, on)}
    >
      {Mark && <Mark aria-hidden="true" />}
      {label}
    </DropdownMenuCheckboxItem>
  );
}

/** One press: a choice that is on or off, or a way to somewhere, with its lamp. */
function PressItem({ act }: { act: AccountPress }) {
  const { mark: Mark, label, on, lamp, danger, run } = act;
  if (on !== undefined) {
    return (
      <DropdownMenuCheckboxItem checked={on} onCheckedChange={run}>
        {label}
      </DropdownMenuCheckboxItem>
    );
  }
  return (
    <DropdownMenuItem
      variant={danger ? "destructive" : "default"}
      // Named outright rather than left to the contents: a menu item's
      // name is concatenated from its children with each text node
      // trimmed first, so "Settings" and the lamp's word would arrive as
      // "SettingsVerification needed" — one token, announced once, read
      // by nobody as two facts.
      aria-label={lamp === undefined ? undefined : `${label}, ${lamp}`}
      onSelect={run}
    >
      {Mark && <Mark aria-hidden="true" />}
      {label}
      {lamp !== undefined && (
        <Lamp state="working" label={null} data-slot="verify-badge" className="ml-auto" />
      )}
    </DropdownMenuItem>
  );
}

/**
 * The row-menu trigger's reveal (Story 49).
 *
 * The owner's note was that the `⋮` beside every avatar is clutter and that the
 * avatar should open the menu instead. Half of that is right and half of it
 * would have cost a shipped function: **the avatar is already a control**. It
 * carries `aria-pressed` and it is the inbox account filter — one click to
 * filter to an account, one to clear — so a menu on the avatar's click is a
 * filter nobody can reach. What is actually wrong is that two permanently drawn
 * controls per account is two, worst on the folded rail where they stack and
 * each account costs 68px of a 48px-wide strip.
 *
 * So the `⋮` is still here, still a real button, still in the tab order and
 * still named — it is only quiet. It appears when the pointer is over its row,
 * when anything in that row has focus (which includes itself, so tabbing to it
 * shows it before it is reached), and while its own menu is open. `opacity-0`
 * alone would leave an invisible button eating clicks aimed at the avatar
 * underneath it on the folded rail, so it gives up pointer events with its
 * paint and takes them back with it; keyboard activation never depended on
 * either.
 *
 * **The cost, stated rather than buried:** a control revealed on hover is a
 * control a mouse user has to discover, and the first time is by accident. The
 * trade is one row of clutter per account against one discovery, and the menu
 * holds nothing that is only there (Settings, Incognito, DND and Sign out are
 * all reachable elsewhere or destructive-by-appointment). The one thing that
 * must never hide is the unverified-device lamp, which is why a row wearing it
 * opts out below. The other is a pointer that cannot hover: Tailwind compiles
 * `group-hover` inside `@media (hover: hover)`, so on a coarse pointer the
 * reveal would never fire and the control would be permanently invisible AND
 * unclickable. `pointer-coarse` puts it back on screen there, drawn as it
 * always was.
 */
const ROW_MENU_QUIET =
  "pointer-events-none opacity-0 transition-opacity group-hover/account-row:pointer-events-auto group-hover/account-row:opacity-100 group-focus-within/account-row:pointer-events-auto group-focus-within/account-row:opacity-100 aria-expanded:pointer-events-auto aria-expanded:opacity-100 pointer-coarse:pointer-events-auto pointer-coarse:opacity-100";

function AccountRowMenu({
  account,
  collapsed,
  children,
}: {
  account: AccountVm;
  collapsed: boolean;
  /** The row's own contents, when the ROW is the trigger.
   *
   * Given in both shapes since the folded rail's avatar became the trigger
   * too; the small corner dot is what remains for a caller that hands nothing
   * down. */
  children?: React.ReactNode;
}) {
  // The persistent verify badge: shown on THIS account's row once the banner is
  // dismissed while THIS device is still unverified (it collapses to a Settings
  // badge, not gone). Account-scoped so a verified account's row stays clean.
  const showVerifyBadge = useShowVerifyBadgeForAccount(account.accountId);
  const userId = account.userId;
  const coverage = coverageAct(account);
  // The unverified-device state has to ride the trigger's own name: the button
  // carries an explicit `aria-label`, so anything inside it is overridden. It
  // used to be an `aria-hidden` accent dot and nothing else — a security state
  // announced to nobody, in the one colour the app uses for "this is fine".
  const menuLabel = showVerifyBadge
    ? `Account menu for ${userId}, ${VERIFY_NEEDED_WORD}`
    : `Account menu for ${userId}`;

  const filtered = useAccountsStore((state) => state.filterAccountId === account.accountId);

  // The ROW is the trigger when it hands us its contents.
  //
  // It used to be a three-dot button in a reserved gutter beside a row that did
  // something else entirely — toggled the inbox filter. Two controls, one of
  // them 24px wide, for one account. The row now opens everything the account
  // can do, and the filter is the first of those things rather than a hidden
  // second meaning of clicking the name.
  const rowTrigger = children !== undefined && (
    <DropdownMenuTrigger asChild>
      <button
        type="button"
        aria-label={menuLabel}
        className={cn(
          // The row is the control now (Story 49), and it had nothing to say
          // so on hover: no tint, no cursor change, nothing but a pointer
          // passing over text. `hover:bg-accent` is what every other clickable
          // row in the drawer does, so this one stops being the exception.
          "flex min-w-0 flex-1 items-center gap-2 rounded-md p-1.5 text-left hover:bg-accent",
          FOCUS_RING,
        )}
      >
        {children}
      </button>
    </DropdownMenuTrigger>
  );

  const trigger = (
    <DropdownMenuTrigger asChild>
      <Button
        type="button"
        variant="ghost"
        // On the folded rail it is an overlay on the avatar's free corner
        // rather than a second storey under it: two stacked 32px tiles per
        // account is what made the folded footer as tall as it is, and the
        // sync glyph already owns the other corner. `icon-xs` is 24px, which
        // is the smallest a pointer target is allowed to be (WCAG 2.5.8), and
        // it leaves the avatar's top and right free for the filter press.
        size={collapsed ? "icon-xs" : "icon-sm"}
        aria-label={menuLabel}
        className={cn(
          "relative shrink-0",
          collapsed && "-bottom-1 -left-1 absolute",
          // A row whose device is unverified keeps its menu drawn: the lamp on
          // this trigger IS the persistent verify signal once the banner is
          // dismissed, and a security state that appears on hover is a security
          // state nobody sees.
          !showVerifyBadge && ROW_MENU_QUIET,
        )}
      >
        <MoreVertical aria-hidden="true" />
        {showVerifyBadge && (
          <Lamp
            state="working"
            label={null}
            data-slot="verify-badge"
            className="-top-0.5 -right-0.5 absolute"
          />
        )}
      </Button>
    </DropdownMenuTrigger>
  );

  return (
    <DropdownMenu>
      {collapsed ? (
        // Folded, the tooltip is the only thing that says whose account this
        // is, so it wraps whichever trigger there is — the avatar when the row
        // handed one down, the old dot when it did not.
        <Tooltip>
          <TooltipTrigger asChild>{rowTrigger ?? trigger}</TooltipTrigger>
          <TooltipContent side="right">{menuLabel}</TooltipContent>
        </Tooltip>
      ) : (
        // The row when it gave us one, and the old small trigger only when it
        // did not — so an expanded footer has exactly one control per account.
        (rowTrigger ?? trigger)
      )}
      <DropdownMenuContent align="end" side="right">
        {/* First, because it is the thing the row itself used to do and the
            one action here that is about the inbox rather than the account.
            Its checked state is what the row's `aria-pressed` used to carry. */}
        <PressItem act={filterAct(account, filtered)} />
        <DropdownMenuSeparator />
        <PressItem act={settingsAct(showVerifyBadge)} />
        {coverage !== null && <PressItem act={coverage} />}
        <ChoiceSubmenu act={incognitoAct(account)} accountId={account.accountId} />
        <SwitchItem act={DO_NOT_DISTURB} />
        <DropdownMenuSeparator />
        <PressItem act={signOutAct(account)} />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** One account switcher row (expanded or collapsed). */
function AccountRow({ account, collapsed }: { account: AccountVm; collapsed: boolean }) {
  const status = useAccountStatus(account.accountId);
  const filterAccountId = useAccountsStore((s) => s.filterAccountId);
  const active = filterAccountId === account.accountId;
  const userId = account.userId;
  const homeserver = homeserverLabel(account.homeserverUrl);

  if (collapsed) {
    // The avatar IS the control, exactly as the expanded row became one in
    // Story 49. It used to toggle the inbox filter while a separate dot in the
    // corner opened the menu — so the folded rail and the unfolded one answered
    // the same press differently, and the menu was behind a target a few pixels
    // wide. The filter is the menu's first item in both shapes now.
    return (
      <div className="group/account-row relative flex shrink-0 justify-center">
        <AccountRowMenu account={account} collapsed={collapsed}>
          <span
            className={cn(
              "relative flex items-center justify-center rounded-md p-1",
              active && "bg-accent",
            )}
          >
            <AccountAvatar account={account} />
            <span className="absolute right-0 bottom-0">
              <SyncGlyph status={status} />
            </span>
          </span>
        </AccountRowMenu>
      </div>
    );
  }

  return (
    <div
      className={cn(
        // No `pr-1`: it reserved the gutter the three-dot trigger sat in, and
        // with the row itself opening the menu that gutter is width the
        // account's own name can have back.
        "group/account-row flex shrink-0 items-center gap-2 rounded-md",
        active && "bg-accent",
      )}
    >
      <AccountRowMenu account={account} collapsed={collapsed}>
        <AccountAvatar account={account} />
        <span
          aria-hidden="true"
          className="size-2 shrink-0 rounded-full"
          style={{ backgroundColor: accountHueVar(account.hueIndex) }}
        />
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="truncate text-sm" title={userId}>
            {userId}
          </span>
          <span className="truncate text-muted-foreground text-xs" title={homeserver}>
            {homeserver}
          </span>
        </span>
        <SyncGlyph status={status} />
      </AccountRowMenu>
    </div>
  );
}

/**
 * Add account: which kind (AD-318). The trigger keeps its label and name in
 * both shapes, so the width the sidebar is measured against is unchanged; it
 * only opens a menu now instead of going straight to the Matrix login. The
 * keeper account is one per device, so once there is one the item says it
 * changes it rather than adding a second. Signed in to one, the menu also
 * shows its setup QR code, for a phone or another person to scan — the same
 * sheet Settings › Account opens, under the same condition.
 */
function AddAccountMenu({ collapsed }: { collapsed: boolean }) {
  const keeperConfigured = useAccountStore((s) => s.vm.configured);
  const keeperSignedIn = useAccountStore((s) => s.vm.identity !== null);

  const trigger = collapsed ? (
    // A narrow left rail when folded, so the hint opens to the right of it.
    <IconHint side="right" label="Add account">
      <DropdownMenuTrigger asChild>
        <Button type="button" variant="ghost" size="icon" aria-label="Add account">
          <Plus aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>
    </IconHint>
  ) : (
    <DropdownMenuTrigger asChild>
      <Button
        type="button"
        variant="ghost"
        aria-label="Add account"
        className="w-full justify-start gap-2"
      >
        <Plus aria-hidden="true" />
        Add account
      </Button>
    </DropdownMenuTrigger>
  );

  return (
    <DropdownMenu>
      {trigger}
      <DropdownMenuContent side={collapsed ? "right" : "top"} align={collapsed ? "end" : "start"}>
        {addAccountActs(keeperConfigured).map((act) => (
          <PressItem key={act.id} act={act} />
        ))}
        {keeperSignedIn && (
          <>
            <DropdownMenuSeparator />
            <PressItem act={SHARE_SETUP} />
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function AccountFooter({ collapsed }: AccountFooterProps) {
  const accounts = useAccountsStore((s) => s.accounts);
  return (
    <div
      className={cn(
        "flex shrink-0 flex-col gap-1 border-border border-t p-2",
        collapsed && "items-center",
      )}
    >
      {accounts.map((account) => (
        <AccountRow key={account.accountId} account={account} collapsed={collapsed} />
      ))}

      <AddAccountMenu collapsed={collapsed} />
    </div>
  );
}
