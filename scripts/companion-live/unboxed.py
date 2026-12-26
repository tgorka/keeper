#!/usr/bin/env python3
"""A stand-in for bwrap where bubblewrap cannot work (a container that may make
no namespaces), for the live test of the view inside keeper alone: it starts the
program bwrap was asked to start, without the box.

GTK draws every icon through a loader it starts in such a box, and ends the whole
program when that fails, so no dialog could be shown there. All it starts in the
test is that loader, on the system's own icons.
"""
import os
import sys

# How many words each of bwrap's options takes; the ones not here take two.
NONE = {"--die-with-parent", "--new-session", "--clearenv", "--unshare-all", "--share-net"}
ONE = {"--dev", "--proc", "--tmpfs", "--dir", "--chdir", "--seccomp", "--unsetenv", "--hostname"}
env, words = {}, sys.argv[1:]
while words and words[0].startswith("--"):
    option = words.pop(0)
    if option == "--":
        break
    if option == "--setenv":
        env[words[0]] = words[1]
    taken = 0 if option in NONE or option.startswith("--unshare") else 1 if option in ONE else 2
    del words[:taken]
if not words or not os.path.realpath(words[0]).startswith("/usr/libexec/glycin-loaders/"):
    sys.exit("only GTK's image loader is started without a box")
os.execve(words[0], words, {"PATH": "/usr/bin:/bin"} | env | {"HOME": "/nonexistent"})
