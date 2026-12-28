/**
 * What the chats are filtered by, chosen at the head of their own list (all-in-river E04-REQ-03): an account, a Space and a Network,
 * one of each. The groups are the menu's own, and what is on is in the stores they share with it, so a filter set in one place is set
 * in the other. A chip under the head says each that is on and takes it away (`chat-list-pane.tsx`).
 */
import { ListFilter } from "lucide-react";
import { AccountAvatar } from "@/components/layout/account-avatar";
import { NetworksGroup } from "@/components/layout/networks-group";
import { SpacesGroup } from "@/components/layout/spaces-group";
import { Button } from "@/components/ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { filterAct } from "@/lib/account-acts";
import { useAccountsStore } from "@/lib/stores/accounts";
import { useNetworksStore } from "@/lib/stores/networks";
import { useSpacesStore } from "@/lib/stores/spaces";
import { cn } from "@/lib/utils";

/** Whether there is anything to filter the chats by. */
export function useCanFilterChats(): boolean {
  const accounts = useAccountsStore((s) => s.accounts.length > 0);
  const spaces = useSpacesStore((s) => s.spaces.length > 0);
  const networks = useNetworksStore((s) => s.networks.length > 0);
  return accounts || spaces || networks;
}

export function ChatFilter({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange(open: boolean): void;
}) {
  if (!useCanFilterChats()) return null;
  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>
        <Button type="button" variant="ghost" size="sm" className="ml-auto shrink-0">
          <ListFilter aria-hidden="true" />
          Filter
        </Button>
      </PopoverTrigger>
      <PopoverContent
        align="end"
        aria-label="Filter chats"
        className="max-h-(--radix-popover-content-available-height) w-60 gap-1 overflow-y-auto p-1"
      >
        <AccountsGroup />
        <SpacesGroup place="chats" />
        <NetworksGroup place="chats" />
      </PopoverContent>
    </Popover>
  );
}

function AccountsGroup() {
  const accounts = useAccountsStore((s) => s.accounts);
  const filterAccountId = useAccountsStore((s) => s.filterAccountId);
  if (accounts.length === 0) return null;
  return (
    <section aria-label="Accounts" className="flex flex-col px-2 pb-1">
      <h3 className="label-caps px-2 py-1 text-muted-foreground">Accounts</h3>
      <ul className="flex flex-col gap-0.5">
        {accounts.map((account) => {
          const on = account.accountId === filterAccountId;
          return (
            <li key={account.accountId}>
              <button
                type="button"
                aria-pressed={on}
                title={account.userId}
                onClick={filterAct(account, on).run}
                className={cn(
                  "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
                  on ? "bg-accent text-accent-foreground" : "hover:bg-accent",
                )}
              >
                <span aria-hidden="true" className="contents">
                  <AccountAvatar account={account} />
                </span>
                <span className="truncate text-sm">{account.userId}</span>
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
