import {test} from "node:test";
import assert from "node:assert/strict";
import {controls, initEnrollment, metrics, workerStatus} from "../compute.js";
import type {WorkerInfo} from "../ui.js";

test("busy, draining, paused and offline are distinct", () => {
  const worker: Pick<WorkerInfo,"online"|"running"|"status"> = {online:true, running:1, status:"active"};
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
  const html = metrics({online:true, metrics:{ram:[2,4], cpu:42, cores:4, disk:[1,3], load:[2,3,4]}});
  assert.equal(html.match(/preserveAspectRatio="none"/g)?.length, 3);
  assert.equal(html.match(/<rect /g)?.length, 3*36);
  assert.match(html, /2\.0 \/ 3\.0 \/ 4\.0/);
});

test("an out-of-order pairing lookup cannot authorize another daemon", async t => {
  const code = {value:"abcd – 0001",oninput:async()=>{}};
  const form = {dataset:{request:"pair-test"},onsubmit:async (_e: {preventDefault:()=>void})=>{}};
  const nodes: Record<string,object> = {
    "#code":code, "#enroll form":form, "#enroll":{close(){}}, "#workerName":{value:"first"},
    "#register":{}, "#scope":{}, "#enroll .fail":{}, "#work":{addEventListener(){}}
  };
  Object.assign(globalThis, {document:{querySelector:(id:string)=>nodes[id]}});
  const pending: ((res:Response)=>void)[] = [];
  const post = t.mock.method(globalThis,"fetch", () => new Promise<Response>(resolve=>pending.push(resolve)));
  initEnrollment();
  const first = code.oninput();
  code.value = "abcd-0002";
  const second = code.oninput();
  const spec = {arch:"arm64", runtime:"a".repeat(64), role:"build", tools:["codex"], slots:1};
  pending[1](Response.json(spec));
  await second;
  pending[0](Response.json({...spec, arch:"amd64"}));
  await first;
  const result = form.onsubmit({preventDefault(){}});
  const body = JSON.parse(String(post.mock.calls[2].arguments[1]?.body));
  assert.equal(body.code, "ABCD0002");
  assert.deepEqual(body.spec, spec);
  pending[2](Response.json({worker:"one"}));
  await result;
});

test("worker controls track draining without a second pause or implicit revocation", () => {
  const worker: Pick<WorkerInfo, "id" | "name" | "status"> = {name:"one", id:"a", status:"active"};
  assert.match(controls(worker,true), /data-manage="drain"/);
  worker.status = "draining";
  const html = controls(worker,false);
  assert.match(html, /data-manage="resume"/);
  assert.doesNotMatch(html, /data-manage="drain"/);
  assert.match(html, /data-manage="revoke" data-id="a"/);
});
