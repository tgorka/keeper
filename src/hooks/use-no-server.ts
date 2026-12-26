import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { hqStatusSubscribe, hqStatusUnsubscribe } from "@/lib/ipc/client";

const logStatus = logFailure("agents.status");

/** Whether no agents server is set on this device; `false` until the shell has said so. */
export function useNoServer(): boolean {
  const [none, setNone] = useState(false);
  useEffect(() => {
    let over = false;
    let subscription: string | null = null;
    const leave = (id: string) => void hqStatusUnsubscribe(id).catch(logStatus);
    hqStatusSubscribe(({ phase }) => {
      if (!over) setNone(phase === "noServer");
    }).then((id) => {
      if (over) leave(id);
      else subscription = id;
    }, logStatus);
    return () => {
      over = true;
      if (subscription !== null) leave(subscription);
    };
  }, []);
  return none;
}
