# Install

## What you need

| Tool | For | Needed |
|---|---|---|
| A Mac with Apple silicon, macOS 13 or later, and a kubeconfig | | Yes |
| [herdr-core](#herdr-core) | The terminals; the app doesn't open without it | Yes |
| `kubectl` | Terminals, attach, copy, port-forwards, YAML files | Yes |
| `helm` 3.13+ or 4 | The Helm page | Optional |
| metrics-server in the cluster | CPU and memory | Optional |
| Prometheus in the cluster | CPU and memory over a longer time | Optional |
| Rust (stable), git, python3, Zig 0.16 (`brew install zig@0.16`), 4 GiB of free disk | Building it yourself | Only then |
| `kubeseal`, `trivy` or `grype`, `gh`, `nvim` | Sealing, image scans, private GitHub repositories, editing | Optional |

## Install

1. Download the `.dmg` from the [releases](https://github.com/h4ckm1n-dev/kommand/releases). To check it, compare `shasum -a 256 Kommand-*.dmg` with the `.sha256` file beside it.
2. Open it and drag Kommand into Applications.
3. Open Kommand from Applications, not from the disk image.
4. The app is signed but not yet notarized by Apple, so macOS blocks it the first time. Open System Settings › Privacy & Security, and click **Open Anyway** next to Kommand.

The first time it opens, and after each update, the app prepares `~/.config/kommand` and starts its daemon with launchd. It asks your shell for `KUBECONFIG` and `PATH`, so it runs your `~/.zshrc` once.

### Or build it

```sh
git clone https://github.com/h4ckm1n-dev/kommand.git
cd kommand
scripts/install.sh
scripts/check-bundle.sh   # checks the result, changes nothing
open -a Kommand
```

The script builds the app, puts it in `~/Applications` (or over the copy in `/Applications`), and starts the daemon with launchd. It uses the `KUBECONFIG` and `PATH` of your shell.

### herdr-core

This program runs the terminals and keeps them alive when the window closes. Neither the disk image nor `scripts/install.sh` holds it. If it is missing, the first window says so and offers this command, which downloads a ready-made program from the herdr project into `~/.local/bin`:

```sh
curl -fsSL https://releases.herdr.dev/core/install.sh | sh
```

It is the one part that this repository doesn't build.

## Set it up

1. Choose a cluster in the sidebar (`⌘L`).
2. Press `⌘,` › Clusters. **Mark your production clusters**, and set to read-only those you only watch. Only a context whose name contains `prod` is marked for you.
3. Read Triage (`gi`).
4. Press `?` on any page for its keys.

![Settings: production, read-only and confirmation, per cluster](images/settings.webp)

## Which rights it needs

Your own, no more. It uses your kubeconfig, so it can do what `kubectl` can do for you. With fewer rights, it says what it could not read instead of calling it healthy.

## Update

Quit Kommand, download the new version and replace the app in Applications. There is no automatic update. Built from source:

```sh
git pull
scripts/install.sh
```

Settings and history are kept. Two things are put back: the window layout (`layouts/kommand.json`, except its opacity) and, by the script, `⌘L`, `⌘,`, `⌘J` and `⌘⇧J` if you had removed them.

## When something fails

| You see | Do |
|---|---|
| macOS refuses to replace the app | Allow your terminal in System Settings › Privacy & Security › App Management, then run the script again. The old app is intact |
| "Kommand needs herdr-core" | Accept the installation it offers, or see [herdr-core](#herdr-core) |
| Zig 0.16 is needed | `brew install zig@0.16`. Installed elsewhere than `/opt/homebrew`: `ZIG=/path/to/zig scripts/install.sh` |
| Not enough disk space | Free 4 GiB; an update needs about 1 |
| Login works in your shell, not in Kommand | You changed `PATH` or `KUBECONFIG`: run `/Applications/Kommand.app/Contents/Resources/bin/kommandd setup` in your terminal (`~/Applications/…` if your app is there) |
| "Move Kommand to the Applications folder" | It was opened from the disk image or from Downloads: drag it into Applications first |

Once it runs, see [troubleshooting](production.md#troubleshooting). To remove it, see [update and remove](production.md#update-and-remove).
