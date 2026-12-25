# Security

Kommand holds the keys to clusters, so reports are welcome and taken seriously.

## Report a vulnerability

**Don't open a public issue.** Use [Report a vulnerability](https://github.com/h4ckm1n-dev/kommand/security/advisories/new) in the repository's Security tab.

Say what you did, what happened, and the version (`kommand_commit` in `Kommand.app/Contents/Resources/build-info.txt`). Leave out real credentials and cluster names.

Only the latest version on `main` gets fixes for now.

## What counts

- A change made without the confirmation that the cluster's policy asks for, or in read-only mode.
- A Secret's value on disk, in a log, or in the prompt to copy, without having been revealed.
- A way for a web page or another user of the Mac to reach the daemon.
- Text from the cluster that runs a command, or forges what is shown.

## How it is built

| Part | Protection |
|---|---|
| Daemon | Listens on loopback only; every request needs a token kept in the macOS Keychain |
| Changes | The policy is checked in the daemon, before anything is changed |
| Secrets | Masked by the daemon in YAML, diffs, Helm values and the prompt |
| History | A file only you can read; Secret values are never written |
| Your actions | No shell; a value that looks like an option is refused |

## Known limits

- A program that runs as you can do what you can, with your kubeconfig.
- Your own shell in the Terminal page isn't subject to Kommand's policy.
- Outside Secrets, masking goes by names and known shapes. It can miss a credential, in the history, in a prompt or in Helm values. A Secret's value that a chart copies into a ConfigMap is shown.
- A debug shell on a node is a privileged pod.
- The terminals run in herdr-core, a ready-made program we don't build.
