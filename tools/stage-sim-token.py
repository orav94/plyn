#!/usr/bin/env python3
"""Stage the simulator's Plex credential without exposing it in the recipe or filesystem."""

import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile


CONFIG = Path("src/config.local.h")
TOKEN_DEFINE = re.compile(rb'^#define[ \t]+PMS_TOKEN[ \t]+"([^"\r\n]+)"', re.M)


def require_no_extended_acl(path):
    # Darwin ACLs can grant access beyond the Unix mode. BSD ls -e prints each
    # ACL entry on a separate line; -B escapes newlines in the path itself.
    if sys.platform == "darwin":
        listing = subprocess.run(
            ["/bin/ls", "-Blde", path], check=True, capture_output=True,
            env={"LC_ALL": "C"},
        )
        if listing.stdout.count(b"\n") != 1:
            raise ValueError(f"{path} has an extended ACL; use a private SIM_DIR without ACLs")


def private_runtime(path, uid):
    # Resolve parent aliases such as macOS /tmp, but never follow a symlink at
    # the instance directory itself. Check from the root down so no untrusted
    # user can swap a checked component. A trusted sticky parent (e.g. /tmp)
    # protects entries owned by root or the current user from replacement.
    root = path.parent.resolve() / path.name
    for directory in (*reversed(root.parents), root):
        try:
            info = directory.lstat()
        except FileNotFoundError:
            try:
                directory.mkdir(mode=0o700)
            except FileExistsError:
                pass  # Check what won the race to create the directory.
            info = directory.lstat()
        mode = stat.S_IMODE(info.st_mode)
        if directory == root:
            safe = info.st_uid == uid and mode == 0o700
        else:
            safe = info.st_uid in (0, uid) and (not mode & 0o022 or mode & stat.S_ISVTX)
        if not stat.S_ISDIR(info.st_mode) or not safe:
            raise ValueError(f"unsafe runtime path {directory}; use an owned mode-0700 SIM_DIR under trusted parents")
        require_no_extended_acl(directory)
    return root


def stage(runtime):
    try:
        token = TOKEN_DEFINE.search(CONFIG.read_bytes())
    except FileNotFoundError:
        token = None
    if token is None:
        raise ValueError(f"no PMS_TOKEN in {CONFIG}")

    uid = os.geteuid()
    root = private_runtime(runtime, uid)
    destination = root / "plxnative-token"
    try:
        info = destination.lstat()
    except FileNotFoundError:
        pass
    else:
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != uid
                or stat.S_IMODE(info.st_mode) != 0o600 or info.st_nlink != 1):
            raise ValueError(f"unsafe existing token at {destination}; use a fresh SIM_DIR")
        require_no_extended_acl(destination)

    fd, temp = tempfile.mkstemp(prefix=".plxnative-token-", dir=root)
    try:
        with os.fdopen(fd, "wb") as out:
            require_no_extended_acl(temp)
            out.write(token[1])
        os.replace(temp, destination)
    finally:
        Path(temp).unlink(missing_ok=True)


if __name__ == "__main__":
    os.umask(0o077)
    try:
        stage(Path(sys.argv[1]))
    except (OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as exc:
        sys.exit(f"Could not stage simulator token: {exc}")
    print(f"token staged in {sys.argv[1]}")
