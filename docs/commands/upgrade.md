---
title: gage upgrade
---

Install a newer release of Gage in place of this one.

```shell
gage upgrade [VERSION]
```

```text
Upgrading Gage from 0.6.0 to 0.6.1
Installed Gage 0.6.1
```

Without a version, `gage upgrade` installs the latest release. When this program
is already the latest, it says so and changes nothing:

```text
Gage 0.6.1 is the latest
```

To install a given release, name its version:

```shell
gage upgrade 0.6.1
```

Gage only moves forward. It refuses a version that is not later than the one
installed.

## What it does

1. **Downloads the release.** It gets the archive for your system from the
   [releases on GitHub](https://github.com/gageml/gage-hub/releases).
2. **Checks it.** The download has to match the checksum that the release
   publishes. If it doesn't, nothing is installed.
3. **Replaces the program.** The new `gage` takes the place of the one you ran.
4. **Asks about what is running.** On a computer that is set up, Gage is still
   running in the background as the earlier version. The new program says so
   and asks before it restarts anything, as it does after an
   [install](../install#upgrade).

Your settings and session data stay as they are.

If the release can't be downloaded, `gage upgrade` says why and changes nothing.
You can then upgrade by running the [install](../install) command again.
