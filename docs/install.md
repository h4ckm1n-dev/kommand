# Install

## What you need

| Tool | For | Needed |
|---|---|---|
| macOS and a kubeconfig | | Yes |
| Rust (stable), git, python3 | Building | Yes |
| Zig 0.16: `brew install zig@0.16` | Building the terminal | Yes |
| [herdr-core](#herdr-core) | The terminals; the app doesn't open without it | Yes |
| `kubectl` | Terminals, attach, copy, port-forwards, YAML files | Yes |
| 4 GiB of free disk | The first build | Yes |
| `helm` 3.13+ or 4 | The Helm page | Optional |
| metrics-server in the cluster | CPU and memory | Optional |
| Prometheus in the cluster | CPU and memory over a longer time | Optional |
| `kubeseal`, `trivy` or `grype`, `gh`, `nvim` | Sealing, image scans, private GitHub repositories, editing | Optional |

## Install

```sh
git clone https://github.com/h4ckm1n-dev/kommand.git
cd kommand
scripts/install.sh
scripts/check-bundle.sh   # checks the result, changes nothing
open -a Kommand
```

The script builds the app, puts it in `~/Applications` (or over the copy in `/Applications`), and starts the daemon with launchd. It uses the `KUBECONFIG` and `PATH` of your shell.

### herdr-core

This program runs the terminals and keeps them alive when the window closes. `scripts/install.sh` neither builds nor installs it. If it is missing, the first window says so and offers this command, which downloads a ready-made program from the herdr project into `~/.local/bin`:

```sh
curl -fsSL https://releases.herdr.dev/core/install.sh | sh
```

It is the one part that isn't built from source here.

## Set it up

1. Choose a cluster in the sidebar (`⌘L`).
2. Press `⌘,` › Clusters. **Mark your production clusters**, and set to read-only those you only watch. Only a context whose name contains `prod` is marked for you.
3. Read Triage (`gi`).
4. Press `?` on any page for its keys.

![Settings: production, read-only and confirmation, per cluster](images/settings.webp)

## Which rights it needs

Your own, no more. It uses your kubeconfig, so it can do what `kubectl` can do for you. With fewer rights, it says what it could not read instead of calling it healthy.

## Update

```sh
git pull
scripts/install.sh
```

Settings and history are kept. Two things are put back: the window layout (`layouts/kommand.json`, except its opacity), and `⌘L`, `⌘,`, `⌘J` and `⌘⇧J` if you had removed them.

## When something fails

| You see | Do |
|---|---|
| macOS refuses to replace the app | Allow your terminal in System Settings › Privacy & Security › App Management, then run the script again. The old app is intact |
| "Kommand needs herdr-core" | Accept the installation it offers, or see [herdr-core](#herdr-core) |
| Zig 0.16 is needed | `brew install zig@0.16`. Installed elsewhere than `/opt/homebrew`: `ZIG=/path/to/zig scripts/install.sh` |
| Not enough disk space | Free 4 GiB; an update needs about 1 |
| Login works in your shell, not in Kommand | You changed `PATH` or `KUBECONFIG`: run `scripts/install.sh` again |

Once it runs, see [troubleshooting](production.md#troubleshooting). To remove it, see [update and remove](production.md#update-and-remove).
