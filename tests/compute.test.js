const {test} = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const fs = require("node:fs");
function setup() {
  const elements = {};
  const context = {$:id=>elements[id] ??= {dataset:{},addEventListener(){}},
    icon:()=>"", toolName:s=>s, AbortSignal, refresh(){}};
  vm.runInNewContext(fs.readFileSync("garden/static/compute.js","utf8"), context);
  return context;
}

test("busy, draining, paused and offline are distinct", () => {
  const {workerStatus, metrics} = setup();
  const worker = {online:true, running:1};
  assert.equal(workerStatus(worker), "Working");
  worker.status = "draining";
  assert.equal(workerStatus(worker), "Draining");
  worker.running = 0;
  assert.equal(workerStatus(worker), "Paused");
  worker.online = false;
  assert.equal(workerStatus(worker), "Offline");
  assert.doesNotMatch(metrics(worker), /NaN|undefined/);
});

test("segmented meters fill the same column at any viewport width", () => {
  const {metrics} = setup();
  const html = metrics({online:true, metrics:{ram:[2,4], cpu:42, cores:4, disk:[1,3], load:[2,3,4]}});
  assert.equal(html.match(/preserveAspectRatio="none"/g).length, 3);
  assert.equal(html.match(/<rect /g).length, 3*36);
  assert.match(html, /2\.0 \/ 3\.0 \/ 4\.0/);
});

test("an out-of-order pairing lookup cannot authorize another daemon", async () => {
  const c = setup(), $ = c.$, pending = [];
  c.manageWorker = body => new Promise(resolve => pending.push({body, resolve}));
  c.initEnrollment();
  const code = $("#code"), form = $("#enroll form");
  form.dataset.request = "pair-test";
  $("#workerName").value = "first";
  code.value = "abcd – 0001";
  const first = code.oninput();
  code.value = "abcd-0002";
  const second = code.oninput();
  const spec = {arch:"arm64", runtime:"a".repeat(64), tools:["codex"], slots:1};
  pending[1].resolve(spec);
  await second;
  pending[0].resolve({...spec, arch:"amd64"});
  await first;
  $("#enroll").close = () => {};
  const result = form.onsubmit({preventDefault(){}});
  assert.equal(pending[2].body.code, "ABCD0002");
  assert.equal(pending[2].body.spec, spec);
  pending[2].resolve({});
  await result;
});

test("worker controls track draining without a second pause or implicit revocation", () => {
  const c = setup();
  c.escape = x => x;
  const worker = {name:"one", id:"a", status:"active"};
  assert.match(c.controls(worker,true), /data-manage="drain"/);
  worker.status = "draining";
  const controls = c.controls(worker,false);
  assert.match(controls, /data-manage="resume"/);
  assert.doesNotMatch(controls, /data-manage="drain"/);
  assert.match(controls, /data-manage="revoke" data-id="a"/);
});
