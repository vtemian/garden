import {test} from "node:test";
import assert from "node:assert/strict";
import {data, fleet, type WorkerInfo} from "../ui.js";
import type {Provider} from "../history.js";
import {initAgents, newGoal, picker, selection, showWorkerAgents, updateAgents} from "../agents.js";

class ElementStub {
  value = "";
  hidden = false;
  disabled = false;
  innerHTML = "";
  dataset: Record<string,string> = {};
  onclick?: (e:{target:ElementStub; currentTarget:ElementStub})=>void;
  onsubmit?: (e:{preventDefault:()=>void})=>void;
  focus() {}
  setAttribute() {}
  addEventListener() {}
  querySelector() { return null; }
  querySelectorAll() { return []; }
  scrollIntoView() {}
  closest(selector:string) { return selector === "[data-agent]" ? this : null; }
}

function setup(providers:Provider[]) {
  const elements = new Map<string,ElementStub>();
  function $(id:string) {
    const node = elements.get(id) ?? new ElementStub();
    elements.set(id,node);
    return node;
  }
  const worker: WorkerInfo = {id:"host",role:"build",signins:true,online:true,status:"active",name:"Spark",
    tools:["codex","claude"],ready:providers,arch:"arm64",runtime:"abc",slots:1,running:0};
  data.online = true;
  data.worker.providers = providers;
  fleet.workers = [worker];
  Object.assign(globalThis, {document:{querySelector:$,addEventListener(){}},
    window:{addEventListener(){}}, requestAnimationFrame(){}, Element:ElementStub, HTMLElement:ElementStub});
  initAgents(()=>{},()=>{});
  return {$,worker};
}

function click(target:ElementStub, provider:Provider, worker:WorkerInfo, operation:string) {
  const row = new ElementStub();
  row.dataset = {agent:provider, operation, zone:worker.id};
  target.onclick?.({target:row,currentTarget:target});
}

test("a draft stays editable without signed in agents and cannot be submitted",()=>{
  const {$,worker} = setup([]);
  newGoal();
  $("#intent").value = "Charge seven per parcel";
  assert.equal($("#defineGoal").disabled,true);
  assert.equal(picker().match(/data-operation="login"/g)?.length,2);
  assert.match(picker(), /Spark/);
  data.worker.providers.push("claude");
  click($("#agentMenu"),"claude",worker,"choose");
  assert.equal($("#defineGoal").disabled,false);
  assert.equal($("#intent").value,"Charge seven per parcel");
  assert.match(picker(), /Signed in/);
});

test("losing the selected agent does not silently choose another",()=>{
  const {worker} = setup(["claude","codex"]);
  newGoal();
  worker.ready = ["codex"];
  assert.equal(selection(),undefined);
  worker.online = false;
  assert.match(picker(), /Offline/);
  assert.doesNotMatch(picker(), /Signed in/);
  worker.role = "verify";
  assert.doesNotMatch(picker(), /Sign in/);
});

test("choosing one of two identical agents submits only that worker",t=>{
  const {$,worker} = setup(["codex"]);
  const host = {...worker,name:"Bastion",id:"other"};
  fleet.workers.push(host);
  const post = t.mock.method(globalThis,"fetch", () => new Promise(()=>{}));
  newGoal();
  assert.equal($("#defineGoal").disabled,true);
  click($("#agentMenu"),"codex",host,"choose");
  assert.equal(picker().match(/agent-row selected/g)?.length,1);
  $("#intent").value = "five per item";
  $("#create").onsubmit?.({preventDefault(){}});
  const body = JSON.parse(String(post.mock.calls[0].arguments[1]?.body));
  assert.equal(body.requested_builder,"other");
  host.ready = [];
  updateAgents();
  assert.equal($("#defineGoal").disabled,true);
  assert.doesNotMatch(picker(),/agent-row selected/);
});

test("manage sign-ins is scoped to the enabled worker and survives sample refresh",t=>{
  const {$,worker} = setup(["codex"]);
  t.mock.method(globalThis,"fetch", () => new Promise(()=>{}));
  assert.match(picker(), /Manage sign-ins/);
  showWorkerAgents(worker);
  const panel = $("#workerAgents");
  assert.match(panel.innerHTML,/data-operation="logout"/);
  assert.match(panel.innerHTML,/data-operation="login"/);
  click(panel,"claude",worker,"login");
  showWorkerAgents(worker);
  assert.match(panel.innerHTML,/Starting sign-in/);
  worker.signins = false;
  showWorkerAgents(worker);
  assert.equal(panel.hidden,true);
  assert.doesNotMatch(picker(),/Manage sign-ins/);
});
