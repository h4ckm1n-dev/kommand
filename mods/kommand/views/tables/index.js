// What each kind adds to the table of Resources (views/resources.js), one file a kind; a kind that isn't here
// gets the plain table. A look is any of:
//   tick(self, cx, q)            on the table's pace: reads what its strip needs, on its own pace, into self.look
//   columns(cols, width)         the server's columns in the order wanted (those that don't fit go from the end); `w` sets a width,
//                                `priority` 0 shows it without the `w` key
//   cell(self, t, c, r)          a cell's content, or null for the plain text
//   strip(self, t, width, rows)  {h, el} above the column heads, or null
// self.look is emptied when the context, resource or namespace changes. No handler in cell(): a virtual list draws it.
import { pods } from "./pods.js";
import { nodes } from "./nodes.js";

const LOOKS = { "v1/pods": pods, "v1/nodes": nodes };
export const lookOf = (res) => LOOKS[res.id] ?? {};
