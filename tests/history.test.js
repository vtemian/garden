const {test} = require("node:test");
const assert = require("node:assert/strict");
const {replay, phase, outcome, HistoryFeed} = require("../garden/static/history.js");

const events = [
  {stage:"queued", provider:"codex"},
  {stage:"working", operation:"build", worker:"a", expires:30},
  {expires:40},
  {stage:"queued"},
  {stage:"working", operation:"build", worker:"b"},
  {stage:"checking"},
  {stage:"working", operation:"verify", worker:"c"},
  {stage:"review"}
].map((data, i) => ({task:"job", seq:i+1, at:i+1, data}));

test("one goal keeps distinct assignments through recovery and independent verification", () => {
  const {tasks, runs} = replay(events);
  assert.equal(tasks.length, 1);
  assert.equal(tasks[0].version, 8);
  assert.deepEqual(runs.map(r => [r.zone, r.tool, r.start, r.end]), [
    ["a", "codex", 2, 4], ["b", "codex", 5, 6], ["c", "zipci", 7, 8]
  ]);
  assert.equal(runs[0].expires, 40);
  assert.equal(replay(events, 3).runs[0].end, undefined);
  assert.equal(phase(replay(events, 7).tasks[0]), "checking");
  assert.equal(outcome({results:{ZipCI:null}, passed:false}), "Pending");
});

test("reconnect follows the server cursor across filtered events and shorter restores", async t => {
  const feed = new HistoryFeed("goal");
  const pages = [{events, cursor:8, more:true}, {events:[], cursor:14},
    {events:events.slice(0, 1), reset:true, cursor:1}];
  const urls = [];
  t.mock.method(globalThis, "fetch", async url => {
    urls.push(url);
    return {ok:true, json:async () => pages.shift()};
  });
  await feed.poll();
  assert.equal(feed.cursor, 14);
  await feed.poll();
  assert.equal(feed.events.length, 1);
  assert.equal(urls[2], "/api/changes?since=14&goal=goal");
});

test("long projects keep the selected goal visible when folded to eight titles", () => {
  const elements = {"#count":{}, "#goals":{}, "#find":{value:""}};
  const context = {$:id=>elements[id], title:t=>t.id, short:s=>s, escape:s=>s, phase, labels:{queued:"Queued"}};
  const goals = Array.from({length:1000}, (_,j) => ({id:"goal"+j, project:"parcel", stage:"queued"}));
  require("node:vm").runInNewContext(require("node:fs").readFileSync("garden/static/navigation.js","utf8"), context);
  context.sidebar(goals, "goal0");
  assert.equal(elements["#count"].textContent, 1000);
  assert.equal(elements["#goals"].innerHTML.match(/<a href/g).length, 9);
  elements["#find"].value = "goal415";
  context.sidebar(goals);
  assert.match(elements["#goals"].innerHTML, /#goal415/);
  assert.doesNotMatch(elements["#goals"].innerHTML, /#goal414/);
});

test("timeline clips old runs and partitions the past without counting a future review", () => {
  const context = {closed:new Set(["landed"])};
  require("node:vm").runInNewContext(require("node:fs").readFileSync("garden/static/timeline.js","utf8"), context);
  const review = context.partition(replay(events),5,8,"");
  assert.equal(review.needs.length,1);
  assert.equal(review.tracks.length,2);
  const past = context.partition(replay(events,7),1,7,"zipci");
  assert.equal(past.needs.length,0);
  assert.equal(past.tracks.length,1);
  assert.equal(past.tracks[0].end,undefined);
  assert.equal(context.partition(replay(events,4),1,4,"").queue.length,1);
});

test("the goal diagram waits for independent checks and cannot show approval as delivery", () => {
  const context = {phase};
  require("node:vm").runInNewContext(require("node:fs").readFileSync("garden/static/goal.js","utf8"), context);
  assert.equal(context.routePosition({stage:"working",operation:"verify"}),2);
  assert.equal(context.routePosition({stage:"review"}),3);
  assert.equal(context.routePosition({stage:"landing"}),4);
  assert.equal(context.routePosition({stage:"landed"}),5);
});

test("the confirmed goal shows its build and verification zones until retry", () => {
  const c = {phase, fleet:{workers:[]}, icon:()=>"", when:()=>"", title:()=>"",
    labels:{review:"Review"}, toolName:()=>"Codex", escape:s=>s, closed:new Set()};
  require("node:vm").runInNewContext(require("node:fs").readFileSync("garden/static/goal.js","utf8"), c);
  const t = {stage:"review", profile:"zipci"};
  const claim = (operation, worker_name) => ({kind:"claimed", data:{operation, worker_name}});
  const log = [{kind:"define"}, claim("build","DraftOnly"), {kind:"confirm"},
    claim("build","Builder"), claim("verify","Verifier"), {kind:"verified"}];
  const map = c.routeMap(t, log);
  assert.match(map, /Builder/);
  assert.match(map, /Verifier/);
  assert.doesNotMatch(map, /DraftOnly/);
  assert.doesNotMatch(c.routeMap(t, [...log, {kind:"retry"}]), /Builder|Verifier/);
});

test("only a ready draft offers confirmation and exposes its human criterion", () => {
  const c = {labels:{}, crypto, icon:()=>"", title:t=>t.goal.intent, escape:v=>String(v).replaceAll("<","&lt;"),
    toolName:()=>"Codex", closed:new Set()};
  require("node:vm").runInNewContext(require("node:fs").readFileSync("garden/static/definition.js","utf8"), c);
  const draft = {goal:{intent:"test"}, stage:"clarify", question:"<input>", choices:["zero"],
    definition:{gates:[{kind:"human",check:"Review",evidence:"Read diff"}]}};
  assert.doesNotMatch(c.definitionView(draft), /Confirm goal|<input>/);
  draft.stage = "definition";
  const review = c.definitionView(draft);
  assert.match(review, /Confirm goal/);
  assert.match(review, /Read diff/);
});
