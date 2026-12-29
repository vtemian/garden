import {test} from "node:test";
import assert from "node:assert/strict";
import {sidebar} from "../navigation.js";
import type {Task} from "../history.js";

test("long projects keep the selected goal visible when folded to eight titles", () => {
  const count = {textContent:""}, links = {innerHTML:""}, query = {value:""};
  const elements = new Map<string, object>([["#count",count], ["#goals",links], ["#find",query]]);
  Object.assign(globalThis, {document:{querySelector:(id:string) => elements.get(id)}});
  const goals = Array.from({length:1000}, (_,j): Task => ({
    id:"goal"+j, project:"parcel", stage:"queued", created:0, updated:0, version:1,
    provider:"codex", attempts:0, repairs:0, goal:{intent:"Goal "+j}
  }));
  sidebar(goals, "goal0");
  assert.equal(count.textContent, "1000");
  assert.equal(links.innerHTML.match(/<a href/g)?.length, 9);
  query.value = "goal415";
  sidebar(goals);
  assert.match(links.innerHTML, /#goal415/);
  assert.doesNotMatch(links.innerHTML, /#goal414/);
});
