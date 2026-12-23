# FAQ

### Does it install anything in my cluster?

No. No agent, no operator, no custom resource. It reads and acts through the Kubernetes API with your kubeconfig. Two things you may ask for do create something: a debug shell on a node creates a **privileged** pod that shares the host's namespaces and mounts its disk, and a debug container is added to a pod.

### Does anything leave my Mac?

Kommand has no server, no account and no telemetry. It talks to your clusters. It runs your own `git` and `gh` to read the commits of repositories Argo CD deploys from; `git = false` stops that. An image scan uses your `trivy` or `grype`, which fetch what they need.

The app is built on herdr-app, which can report anonymous usage in its official builds. Kommand isn't built that way, so it sends none. The terminals run in [herdr-core](install.md#herdr-core), a ready-made program from the same project that we don't build and haven't audited.

### Is there AI in it?

No. The rules are fixed. Triage can copy a prompt for the coding agent you use, and you decide where it goes.

### Can I use it on production?

It is made for that, and it is young. Start in read-only mode, with a read-only role in the cluster. Then read the [production guide](production.md) and [what isn't proven yet](../README.md#status).

### Which clusters work?

It runs daily on k3s and OrbStack. Nothing in it is specific to them, but EKS, GKE and AKS haven't been tried. Logins through a command in the kubeconfig are supported. If you try one, tell us how it went.

### Do I need Argo CD, Helm, Prometheus or cert-manager?

No. Each adds something when it is there.

### Is my history safe?

It is a file on your Mac that only you can read. Secret values never reach it. Credentials elsewhere are masked by the name of their field, so one with an odd name can be kept in clear: treat the file as sensitive. See [your data](production.md#your-data).

### Why only macOS? Why build it myself?

It started as a tool for one team's Macs. Linux comes after signed builds, which need an Apple developer account and a release process.

### How heavy is it on the API server?

Recording the history takes at most 24 watches per cluster and one small request every 15 seconds. Open pages add their own: a watch per table, metrics every 30 seconds, and a stream per container whose logs you read. See [what it costs](production.md#what-it-costs-the-cluster).

### Can I extend it?

Yes, with your own actions, columns, aliases and jumps, in [one file](configuration.md). A product Kommand doesn't know gets its own page from [a plugin](plugins.md): one file that says what to read and show, and holds no code.
