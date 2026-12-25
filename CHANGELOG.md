# Changelog

## 0.1.0, 25 December 2026

The first public version. For Macs with Apple silicon, as a disk image or built from source.

- **Install by dragging**: the app prepares its own settings and starts its daemon the first time it opens. It asks your shell for `PATH` and `KUBECONFIG`.
- **Triage**: 30 rules, among them nodes that restart, drop out or lack CPU, one time axis, the changes made before each problem, and a prompt to copy.
- **Applications**: from the host to the storage, grouped by Argo CD, Helm or labels.
- **Timeline**: changes kept 14 days as diffs, completed from Argo CD, git and Helm.
- **Resources**: live tables, filters, marks, YAML files, custom columns, CSV.
- **Logs** of up to 200 containers across namespaces, and **terminals** that outlive the window.
- **Nodes** with a drain plan, **Helm**, and **Security**.
- **Kommander**, `⌘K`: more than 60 commands.
- **Tools**: a page for each product found on the cluster, 19 of them known, and plugins to add others.
- Production, strict and read-only modes, enforced by the daemon.
- **One loading animation** on every page that is still reading, never red: red is for errors. It stands still with macOS' "Reduce motion".

### Known limits

- Signed, but not yet notarized by Apple: macOS asks you to allow it the first time ([how](docs/install.md#install)).
- No automatic update: download the new version and replace the app. Settings and history are kept.
- The terminals need herdr-core, which the first window offers to install.
- Intel Macs and Linux are not supported yet.
- [What isn't proven yet](README.md#status).
