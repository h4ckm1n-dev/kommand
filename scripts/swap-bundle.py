#!/usr/bin/env python3
"""Puts a staged app bundle in place with one rename: swap-bundle.py NEW APP.

With APP present, renamex_np(RENAME_SWAP) exchanges the two directories atomically: APP is the new bundle
and NEW holds the old one (the caller deletes it). With no APP, NEW is renamed to it. Either way, APP is
never half old, half new. Exit 0 done, 3 refused by macOS (EPERM/EACCES: App Management), 1 any other
failure; on failure nothing has moved.
"""
import ctypes
import errno
import os
import sys

RENAME_SWAP = 0x2


def main(new, app):
    if not os.path.lexists(app):
        try:
            os.rename(new, app)
            return 0
        except PermissionError:
            return 3
        except OSError as e:
            print(e, file=sys.stderr)
            return 1
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renamex_np(os.fsencode(new), os.fsencode(app), RENAME_SWAP) == 0:
        return 0
    err = ctypes.get_errno()
    if err in (errno.EPERM, errno.EACCES):
        return 3
    print(f"renamex_np: {os.strerror(err)}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("usage: swap-bundle.py NEW APP")
    sys.exit(main(sys.argv[1], sys.argv[2]))
