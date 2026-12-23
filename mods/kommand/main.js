// Kommand: one mod, one copy per region, the region chosen by props().view.
// Each view module exports init(self, cx) and render(self, cx), optionally command(self, c, cx) for the
// mod's commands ("kommand.<command>") and close(self, cx); its keys and its way out go through views/frame.js. A view not built yet shows what it will be.
import { View, div } from "gpui-kit";
import { v_flex } from "gpui-base";
import { props, theme, nextCommand } from "herdr";
import * as side from "./views/side.js";
import * as bar from "./views/bar.js";
import * as picker from "./views/picker.js";
import * as resources from "./views/resources.js";
import * as confirm from "./views/confirm.js";
import * as detail from "./views/detail.js";
import * as triage from "./views/triage.js";
import * as apps from "./views/apps.js";
import * as history from "./views/history.js";
import * as edit from "./views/edit.js";
import * as forwards from "./views/forwards.js";
import * as drain from "./views/drain.js";
import * as metrics from "./views/metrics.js";
import * as helm from "./views/helm.js";
import * as upgrade from "./views/upgrade.js";
import * as security from "./views/security.js";
import * as tool from "./views/tool.js";
import * as choose from "./views/choose.js";
import * as text from "./views/text.js";
import * as seal from "./views/seal.js";
import * as custom from "./views/custom.js";
import * as themes from "./views/themes.js";
import * as settings from "./views/settings.js";
import { syncLook } from "./views/look.js";
import * as help from "./views/help.js";
import * as frame from "./views/frame.js";
import * as links from "./views/links.js";
import * as logs from "./views/logtabs.js";
import * as runs from "./views/run.js";
import * as term from "./views/term.js";
import * as pane from "./views/pane.js";
import * as containers from "./views/containers.js";
import * as files from "./views/files.js";

const VIEWS = { side, bar, picker, resources, confirm, detail, triage, apps, history, edit, forwards, drain, metrics, helm, upgrade, security, tool, choose, text, seal, custom, help, logs, themes, settings, run: runs, term, terminal: term, pane, containers, files };

export default class Kommand extends View {
  init(_props, cx) {
    const p = props() ?? {};
    this.view = VIEWS[p.view] ?? null;
    if (this.view?.bare) return;
    this.handle = cx.focus_handle();
    cx.spawn(async (cx) => {
      for (;;) {
        const c = await nextCommand();
        if (c === "focus") this.handle.focus();
        if (c === "mail") frame.receive(this, cx);
        this.view?.command?.(this, c, cx);
        cx.notify();
      }
    });
    if (this.view) frame.init(this, p.view, this.view, cx);
    this.view?.init?.(this, cx);
  }

  render(cx) {
    syncLook(); // the accents of the theme shown
    if (this.view?.bare) return this.view.render(this, cx);
    if (this.view) return frame.around(this, this.view, links.draw(this, () => this.view.render(this, cx))).track_focus(this.handle);
    const t = theme(), name = props()?.view ?? "Kommand";
    return v_flex().size_full().items_center().justify_center().gap(4).bg(t.background).text_size(12)
      .child(div().text_color(t.foreground).child(name))
      .child(div().text_color(t.dim).child("coming soon"));
  }

  async close(cx) {
    if (this.view?.bare) return;
    if (this.view) frame.close(this);
    await this.view?.close?.(this, cx);
  }
}
