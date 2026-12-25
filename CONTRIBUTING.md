# Contributing

Thank you. The most useful help today:

1. **Try it on a cluster we haven't**: EKS, GKE, AKS, OpenShift, or a big one. Tell us what broke, or that nothing did.
2. **Report a wrong cause in Triage.** A wrong explanation is worse than none. Add the raw status (`r`).
3. **Propose a rule**, with the YAML of an object that shows the problem.

For a new feature, open an issue first. Kommand stays narrow: running clusters, by keyboard, starting from problems.

## Set up

```sh
scripts/install.sh      # the app, once
cargo test              # the daemon
node --test 'mods/kommand/test/*.test.js'   # the interface, needs Node 22
```

Install once, then rebuild only what you change:

| You change | Do |
|---|---|
| `mods/kommand/` | No build. The app reloads a mod when its files change: `rsync -a --delete mods/kommand/ ~/.config/kommand/mods/kommand/` |
| `kommandd/` | Build and restart the daemon alone |
| `app/patches/` | `scripts/install.sh`, the only case that rebuilds the app |

`kubectl apply -f demo/broken.yaml` on a test cluster gives you five problems to look at.

## Make a release

1. Set the version in `Cargo.toml`, date it in `CHANGELOG.md`, and commit: the app says which commit it was built from.
2. Once, save your Apple login: `xcrun notarytool store-credentials kommand`.
3. `KOMMAND_NOTARY_PROFILE=kommand scripts/make-dmg.sh` builds, signs, has Apple check it, and writes `dist/`.
4. Try the image on another Mac, then attach it and its `.sha256` to a GitHub release.

## Before a pull request

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
node --test 'mods/kommand/test/*.test.js'
sh scripts/test-install.sh
```

The cluster tests create, change and delete objects. **Only on a throwaway cluster of your own machine**; they refuse any other:

```sh
KOMMAND_IT_CONTEXT=kind-kind cargo test -- --ignored
```

## Where things are

| Folder | Holds |
|---|---|
| `kommandd/` | The daemon, in Rust: API, rules, policy, history |
| `mods/kommand/logic/` | What the interface decides. Pure, tested |
| `mods/kommand/views/` | What it draws |
| `app/`, `layouts/`, `defaults/` | Icon, patch, window, default keys |
| `.trail/learnings/` | Decisions already made, and what was ruled out. Read those on your subject |

The [technical reference](docs/reference.md) explains the API and each module.

## Rules that don't bend

- Every change to a cluster goes through the policy check in the daemon.
- A Secret's value never reaches the disk, a log or the prompt.
- What could not be read is said. Unknown is never shown as healthy.
- Close in time is never called a cause.
- Everything clickable has a key.

By contributing, you agree that your work is under the same [licence](LICENSE) as Kommand: Apache 2.0 with the Commons Clause.
