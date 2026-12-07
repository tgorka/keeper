#!/usr/bin/env python3
"""Name every blind spot keeper-folder's Linux open-file walk meets on this host.

Run on a CI runner (e.g. a throwaway step `python3 ci-diagnose.py 20` before the
keeper-files nextest step). It walks /proc the way
`keeper_folder::platform::open_file_state_under_proc` does, N times one second
apart, and prints each process that would leave the walk blind with its comm,
ids and LSM label, so a persistent blind spot (same process every walk) can be
told from a transient one (a process in passage).
"""
import errno
import os
import sys
import time


def ek(e):
    return errno.errorcode.get(e.errno, str(e.errno))


def describe(pid):
    out = {}
    for name in ("comm", "attr/current", "attr/apparmor/current"):
        try:
            with open(f"/proc/{pid}/{name}") as f:
                out[name] = f.read().strip()
        except OSError as e:
            out[name] = ek(e)
    try:
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith(("Uid:", "Gid:", "NSpid:")):
                    k, v = line.split(":", 1)
                    out[k] = " ".join(v.split())
    except OSError as e:
        out["status"] = ek(e)
    return out


def walk():
    blind = []
    me = (os.getuid(), os.getgid())
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        d = f"/proc/{name}/fd"
        try:
            fds = os.listdir(d)
        except OSError as e:
            if e.errno == errno.ENOENT:
                continue
            if e.errno == errno.EACCES:
                try:
                    os.stat(f"/proc/{name}/stat")
                    continue
                except OSError as e2:
                    blind.append((name, "table EACCES, stat " + ek(e2)))
                    continue
            blind.append((name, "table " + ek(e)))
            continue
        for n in fds:
            try:
                os.stat(f"{d}/{n}")
            except OSError as e:
                if e.errno == errno.ENOENT:
                    continue
                if e.errno == errno.EACCES:
                    try:
                        os.listdir(d)
                    except OSError:
                        break
                    blind.append((name, f"fd {n} EACCES, table still reads"))
                    break
                blind.append((name, f"fd {n} {ek(e)}"))
                break
    return me, blind


rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 5
for i in range(rounds):
    me, blind = walk()
    print(f"walk {i}: uid/gid {me}: {len(blind)} blind spot(s)")
    for pid, why in blind:
        print(f"  pid {pid}: {why}: {describe(pid)}")
    sys.stdout.flush()
    time.sleep(1)
