<div align="center">

<img src="app/kommand.svg" width="88" alt="">

# Kommand

**What is wrong in your cluster, why, and what changed just before.**

A Kubernetes desktop app for the people who run production.<br>
Keyboard first. Nothing to install in the cluster. No AI, no account, nothing sent.

[Install](docs/install.md) · [Tour](docs/tour.md) · [Documentation](docs/README.md) · [Compared with k9s](docs/compare.md) · [FAQ](docs/faq.md)

</div>

![Triage: six problems on one time axis, the cause of the selected one, and the changes made as it began](docs/images/triage.webp)

An `api` pod keeps crashing. Kommand says why, shows that Argo CD deployed `f81bf4d` as it began, and traces the pod up to its git source. The logs from before the crash are one key away: `p`.

> [!NOTE]
> Version 0.1.0, for **Macs with Apple silicon**. Linux isn't there yet. [What isn't proven yet](#status) is written down.

## Why

Most tools show you objects, and you look for the problem. Kommand starts from the problem.

| You ask | You open | You get |
|---|---|---|
| What is wrong, and why? | **Triage** `gi` | Problems by urgency, each with its cause and next step |
| What is this app made of? | **Applications** `ga` | One map from the host to the storage, with the broken part marked |
| What changed? | **Timeline** `gc` | Every change as a diff, with its time and what made it |

And it does the daily work of k9s: tables, logs, shells, edit, scale, restart, port-forward, delete.

## See it

### Applications: the whole path on one page

![Applications: a shop drawn from its host to its services, workloads, configuration and storage](docs/images/applications.webp)

### Timeline: what changed, as a diff

![Timeline: changes per application, and the diff of a Deployment with its image and memory limit](docs/images/timeline.webp)

Kept 14 days on your Mac. The hours it was off are rebuilt from Argo CD, git and Helm, and marked as such. `z` puts an object back as it was.

### Logs: a whole namespace, only what matters

![Logs of twelve pods together, errors and warnings only, with a chart of errors over time](docs/images/logs.webp)

### Drain: a plan before anything moves

![Drain plan: pods that leave, one blocked by a disruption budget, one that loses local data, three workloads cut off](docs/images/drain-plan.webp)

### Kommander: say it, `⌘K`

![Kommander: "scale web 5 in shop", what it will do, and the same command for kubectl](docs/images/kommander.webp)

It says what will happen and shows the `kubectl` equivalent. A change waits for your confirmation.

**More in the [tour](docs/tour.md):** nodes, Helm diffs, masked Secrets, security review, pod shells, and the prompt to fix a problem with your own coding agent.

## Built for production

![On a production cluster, deleting three pods asks you to type "3 objects"](docs/images/production-confirm.webp)

| Risk | What Kommand does |
|---|---|
| The wrong cluster | Production has its own colour, and each confirmation names the cluster |
| Confirming by reflex | On production you type the object's name |
| A cluster nobody should touch | Read-only mode refuses changes, shells and port-forwards |
| An edit with side effects | Server dry run and diff first |
| Secrets on screen or on disk | Masked by default; their values never reach the history |
| A privileged agent in the cluster | There is none: your kubeconfig, your rights, your name in the audit log |

These rules live in the daemon, so no screen can skip them. Your own shell in the Terminal page is the exception: it is *your* shell. See the [production guide](docs/production.md) and the [security policy](SECURITY.md).

## Install

You need a Mac with Apple silicon, a kubeconfig and `kubectl`.

1. Download `Kommand-0.1.0-arm64.dmg` from the [releases](https://github.com/h4ckm1n-dev/kommand/releases).
2. Drag Kommand into Applications, then open it from there.
3. macOS blocks it the first time, because Apple has not notarized it yet: System Settings › Privacy & Security › **Open Anyway**.

Or build it, with Rust, Zig 0.16 and 4 GiB of free disk:

```sh
brew install zig@0.16
git clone https://github.com/h4ckm1n-dev/kommand.git
cd kommand
scripts/install.sh
open -a Kommand
```

The terminals need [herdr-core](docs/install.md#herdr-core), a separate program: if it is missing, the first window offers to install it.

To update, replace the app, or run `scripts/install.sh` again. Details, optional tools and removal: [install guide](docs/install.md).

**Try it on something broken**, on a test cluster:

```sh
kubectl --context my-test-cluster apply -f demo/broken.yaml
```

Five workloads fail, each for its own reason. Open Triage with `gi`.

## First keys

| Key | Does | Key | Does |
|---|---|---|---|
| `⌘K` | Go anywhere, or type an action | `l` `p` | Logs, logs before the crash |
| `gi` `ga` `gc` `gr` | Triage, Applications, Timeline, Resources | `s` | Shell |
| `j` `k` `↵` `Esc` | Down, up, open, back | `y` `d` `e` | YAML, describe, edit |
| `/` | Filter | `ctrl-z` | In a table, only what is wrong |
| `?` | The keys of this page | `⌘,` | Settings |

All of them: [keyboard reference](docs/keyboard.md).

## Kommand or k9s?

Keep **k9s** over SSH, on Linux or Windows, or when you want the lightest tool. It is excellent, and Kommand borrows its habits.

Choose **Kommand** when you want the cause and not only the status, a history of changes, an application seen whole, or guards enforced on production. The [full comparison](docs/compare.md) also covers Freelens and Radar.

## How it works

```text
Kommand.app                              your Mac
  ├─ interface and real terminals
  └─ HTTP + token, on 127.0.0.1 only
       └─ kommandd (Rust)
            ├─ watches, triage, policy, logs
            ├─ history.db (SQLite)
            └─ your kubeconfig
─────────────────────────────────────────────────
Kubernetes API                           nothing installed
```

The interface runs on [herdr-app](https://github.com/herdrdev/herdr-app), built from source with our patch. Its terminals live in herdr-core, a separate program. More in the [technical reference](docs/reference.md).

## Status

It works daily on k3s and OrbStack clusters. Before you rely on it, know that:

- EKS, GKE and AKS haven't been tried.
- A burst of hundreds of changes on a distant cluster hasn't been measured. 5,000 simulated pods on a local one load in under 0.2 s ([method](docs/spikes/2026-12-m0-latency.md)).
- Not every screen has been checked by hand since the last changes.
- The history records only while your Mac runs, and only clusters you opened in the last 7 days. Rebuilt hours can't show every manual change.
- A drain stops if the daemon stops; the node stays cordoned.
- Who-can is computed from RBAC, so it doesn't see a cloud provider's IAM.

**Next:** a tested list of Kubernetes distributions, then Linux.

## Contribute

Bug reports are the most useful thing today, above all from a distribution we haven't tried. Start with [CONTRIBUTING.md](CONTRIBUTING.md). For a vulnerability, follow [SECURITY.md](SECURITY.md).

## Licence

[Apache 2.0 with the Commons Clause](LICENSE). Use it, at work too, copy it, change it and share it. You may not sell it, or sell a service whose value comes mostly from it. That makes it source available, not open source in the OSI sense. [herdr-app](https://github.com/herdrdev/herdr-app) keeps its own Apache 2.0 licence.

The screenshots show a demo cluster: every name and password in it is made up.
