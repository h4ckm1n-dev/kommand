# Keyboard reference

`?` on any page lists the keys that work there. A key that can't act says why.

## Go somewhere

| Key | Goes to | Key | Goes to |
|---|---|---|---|
| `gi` | Triage | `gm` | Helm |
| `ga` | Applications | `gs` | Security |
| `gc` | Timeline | `gl` | Logs |
| `gr` | Resources | `gx` | Terminal |
| `ge` | Tools of this cluster | | |
| `gp` | Port-forwards | `gn` | Choose a namespace |
| `gb` `gB` | Previous page, forward again | `gt` `gT` | Next, previous tab |

| Key | Does |
|---|---|
| `⌘K` | Kommander: go anywhere, or type an action |
| `⌘L` | Sidebar, and back |
| `⌘,` | Settings |
| `gf` | Puts a letter on whatever only a click would reach |
| `gh` | Shows in full what the selection cuts |
| `gy` `gY` | Copies the name, or namespace/name |

## Move and leave

| Key | Does |
|---|---|
| `j` `k` `gg` `G` | Down, up, first, last |
| `ctrl-f` `ctrl-b` | Next, previous page |
| `ctrl-d` `ctrl-u` | Half a page, **only in text that is read**; in a table `ctrl-d` deletes, after a confirmation |
| `/` `n` `N` | Search in a text, next, previous |
| `Esc` `q` | One level back, or close |
| `:q` `:q!` `:w` | Close, drop an edit, check an edit |
| `space` | Enlarges a section; `Esc` gives the page back |

## Act on an object

In Resources, and on an application's objects. Triage has the reading keys (`↵` `y` `d` `l` `p` `s`) and its own `c`.

| Key | Does | On |
|---|---|---|
| `↵` | Opens what it holds, else its YAML | All |
| `gu` / `go` | What made it / its node (Resources only) | All / pod |
| `y` `d` `v` | YAML, describe, events | All |
| `l` / `p` | Logs / logs before the restart | Pod, workload / pod |
| `s` / `a` | Shell / attach | Pod, workload / pod |
| `e` | Edit, with a diff | All |
| `n` `ctrl-e` `ctrl-l` | Read, edit, logs in nvim | All; logs on pod, workload |
| `c` | Replicas | Whatever can scale |
| `ctrl-r` `h` `u` | Restart, rollout history, undo | Deployment, StatefulSet, DaemonSet |
| `f` | Port-forward | Pod, Service, workload |
| `m` | CPU and memory | Pod, node, workload |
| `b` | Debug | Pod, node |
| `o` `t` `ctrl-o` | Cordon or uncordon, taints, drain | Node |
| `i` | Rights | ServiceAccount |
| `ctrl-t` | Scan the images | Pod, workload |
| `ctrl-n` | Renew | Certificate |
| `ctrl-g` `=` | Refresh, differences | Argo CD application |
| `ctrl-k` | Seal | Secret |
| `!` | Your own actions | As configured |
| `ctrl-d` | Delete | All |

## Resources table

| Key | Does |
|---|---|
| `/` | Filter: a regex, `!regex` to exclude, `-f letters` loosely, `-l app=web` by label |
| `:` | Choose a resource |
| `ctrl-z` | Only what is wrong |
| `x` `ctrl-x` | Mark a row, or all rows up to it; then `ctrl-d`, `ctrl-r`, `c` or `o` |
| `⇧` + letter | Sort by a column |
| `w` `←` `→` | More columns, and those without room |
| `[` `]` | Previous, next page |
| `ctrl-y` | Create from YAML, a file or a folder |
| `⌘S` | Save as CSV |

## Pages with keys of their own

**Triage:** `c` copies a prompt to fix it, `r` the raw status, `gd` goes to the cause, `h` to the change before it.

**Applications:** `→` goes into the objects, `←` back; `l` logs, `ctrl-r` restarts all, `ctrl-s` syncs with Argo CD, `z` shows those with nothing running.

**Timeline:** `↑` `↓` choose the application, `←` `→` the change before or after, `z` goes back to the state before it, `=` compares two moments, `D` shows the differences from git, `-` `+` change the period.

**Helm:** `→` revisions, `↵` manifest, `ctrl-v` values, `=` differences, `e` upgrade, `u` roll back, `ctrl-d` uninstall, `ctrl-g` refresh.

**Tools:** `1` to `9` choose a table, `/` filters it, `→` goes into the detail, `↵` opens the object; the letters next to an object's name act on it, after a confirmation. In an action's options, `x` ticks and `a` takes all or none.

**Security:** `1` overview, `2` hygiene, `3` access, `4` policies, `5` images; `/` asks a question such as `get secrets`.

## Logs

| Key | Does |
|---|---|
| `/` `n` `N` | Search text or `/regex/`, next, previous |
| `f` `*` | Fuzzy search; search a value of the line |
| `a` | Everything, only matches, or matches with lines around |
| `i` | Level: all, errors and warnings, errors |
| `&` `!` `.` | Keep a text, hide a text, filter on a value of the line |
| `⌫` `X` | Remove the last filter, or all |
| `e` `E` | Next, previous error |
| `[` `]` | Previous, next bar of the chart |
| `:` | Go to a time (`:17:32`), back (`:-10m`), a range (`:17:30-17:40`) |
| `+` `-` `<` | Longer period, shorter, read further back |
| `ctrl-n` `ctrl-k` | Choose namespaces, choose pods and containers |
| `p` `I` | Add logs from before the restart, add init containers |
| `↵` `zz` `w` | Unfold a line, fold repeats, wrap |
| `t` `U` | Time format, local time or UTC |
| `m` + letter, `'` + letter | Mark a line, go back to it |
| `V` then `y` | Select lines, copy them |
| `⌘S` `l` `ctrl-l` | Save to a file, follow in a terminal, open in nvim |
| `⌘T` | Follow others in a new tab |
| `G` | Last line, and follow again |

## Terminals

| Key | Does |
|---|---|
| `⌘J` | Shows or hides terminals over the page |
| `⌘⇧J` | Opens or switches: this Mac, or any pod |
| `⌃⇥` | Next shell |
| `⌘W` | Closes the window; the shell goes on |
| `⌘⇧W` | Ends the shell |
| `⌘↑` `⌘↓` | Scroll |
| `⌘⇧Space`, then `⌘⇧↑` `⌘⇧↓` | Select |
| `⌘⇧U` | Lists the web addresses on screen |
| `⌘F` | Search |

## Panels

| Key | Does |
|---|---|
| `ctrl-w` then `h` `j` `k` `l` | Go to the panel on that side |
| `ctrl-w` then `w` | Sidebar, or back |
| `ctrl-w` then `<` `>` `+` `-` `=` | Resize sections |
| `ctrl-w` then `c` | Close |
| `⌥` + arrow, `⌥⌫` | Move a divider, reset the page |
| `⌘⌥` + arrow | The same as `ctrl-w` and a direction, from a terminal |

Change the app's own shortcuts in `~/.config/kommand/keys.json`.
