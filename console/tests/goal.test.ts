import {test} from "node:test";
import assert from "node:assert/strict";
import {definitionView} from "../definition.js";
import {detail, routeMap, routePosition} from "../goal.js";
import type {JournalEntry, Task} from "../history.js";

const goal: Task = {
  id:"a", project:"parcel", stage:"review", created:0, updated:1, version:2,
  provider:"codex", attempts:0, repairs:0, profile:"zipci", goal:{intent:"test"}
};

test("the goal diagram waits for independent checks and cannot show approval as delivery", () => {
  assert.equal(routePosition({stage:"working",operation:"verify"}),2);
  assert.equal(routePosition({stage:"review"}),3);
  assert.equal(routePosition({stage:"landing"}),4);
  assert.equal(routePosition({stage:"landed"}),5);
});

test("the confirmed goal shows its build and verification zones until retry", () => {
  const event = (kind:string, data:Partial<Task> = {}): JournalEntry =>
    ({kind, data, seq:1, at:1, actor:"host", task:"a"});
  const log = [event("define"), event("claimed",{operation:"build", worker_name:"DraftOnly"}),
    event("confirm"), event("claimed",{operation:"build", worker_name:"Builder"}),
    event("claimed",{operation:"verify", worker_name:"Verifier"}), event("verified")];
  const map = routeMap(goal, log);
  assert.match(map, /Builder/);
  assert.match(map, /Verifier/);
  assert.doesNotMatch(map, /DraftOnly/);
  assert.doesNotMatch(routeMap(goal, [...log, event("retry")]), /Builder|Verifier/);
});

test("only a ready draft offers confirmation and exposes its human criterion", () => {
  const draft: Task = {...goal, stage:"clarify", question:"<input>", choices:["zero"],
    definition:{gates:[{kind:"human",check:"Review",evidence:"Read diff"}]}};
  assert.doesNotMatch(definitionView(draft), /Confirm goal|<input>/);
  draft.stage = "definition";
  const review = definitionView(draft);
  assert.match(review, /Confirm goal/);
  assert.match(review, /Read diff/);
});

test("the diff shows the actual file while escaping markup", () => {
  const task = {...goal, id:"new", candidate:"abc", diff:"--- a/title\n+++ b/<file>.rs\n"};
  assert.match(detail(task, []), /<summary>&lt;file&gt;\.rs<\/summary>/);
});
