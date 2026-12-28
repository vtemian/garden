const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm"), fs = require("node:fs");
function setup(providers) {
  const elements = {};
  const worker = {id:"host",role:"build",signins:true,online:true,status:"active",name:"Spark",
    tools:["codex","claude"],ready:providers};
  const c = {fleet:{workers:[worker]},data:{online:true,worker:{providers}},
    $:id=>elements[id]??={dataset:{},setAttribute(){}}, icon:k=>k, escape:x=>x, hardware:()=>"",
    toolName:p=>p};
  for (const file of ["signin","agents"]) vm.runInNewContext(fs.readFileSync("garden/static/"+file+".js","utf8"),c);
  return c;
}

test("a draft stays editable without signed in agents and cannot be submitted",()=>{
  const c = setup([]);
  c.$("#intent").value = "Charge seven per parcel";
  c.updateAgents();
  assert.equal(c.$("#defineGoal").disabled,true);
  assert.equal(c.picker().match(/data-operation="login"/g).length,2);
  assert.match(c.picker(), /Spark/);
  vm.runInNewContext('chosenAgent="claude"; chosenWorker="host"',c);
  c.data.worker.providers.push("claude");
  c.updateAgents();
  assert.equal(c.$("#defineGoal").disabled,false);
  assert.equal(c.$("#intent").value,"Charge seven per parcel");
  assert.match(c.picker(), /Signed in/);
});

test("losing the selected agent does not silently choose another",()=>{
  const c = setup(["codex"]);
  vm.runInNewContext('chosenAgent="claude"; chosenWorker="host"',c);
  assert.equal(vm.runInNewContext("agentAvailable()",c),false);
  c.fleet.workers[0].online = false;
  assert.match(c.picker(), /Offline/);
  assert.doesNotMatch(c.picker(), /Signed in/);
  c.fleet.workers[0].role = "verify";
  assert.doesNotMatch(c.picker(), /Sign in/);
});

test("choosing one of two identical agents submits only that worker",()=>{
  const c = setup(["codex"]);
  const host = {...c.fleet.workers[0],name:"Bastion",id:"other"};
  c.fleet.workers.push(host);
  let command;
  Object.assign(c,{crypto:{randomUUID:()=>"request"}, requestAnimationFrame(){},
    send(_,body){command=body;},document:{addEventListener(){}},window:{addEventListener(){}}});
  vm.runInNewContext(fs.readFileSync("garden/static/definition.js","utf8"),c);
  c.$("#worker").addEventListener = ()=>{};
  c.$("#intent").focus = ()=>{};
  c.initAgents();
  c.newGoal();
  assert.equal(c.$("#defineGoal").disabled,true);
  c.$("#agentMenu").onclick({target:{closest:s=>s==="[data-agent]" &&
    {dataset:{agent:"codex",operation:"choose",zone:"other"}}}});
  assert.equal(c.picker().match(/agent-row selected/g).length,1);
  c.$("#intent").value = "five per item";
  c.$("#create").onsubmit({preventDefault(){}});
  assert.equal(command.requested_builder,"other");
  host.ready = [];
  c.updateAgents();
  assert.equal(c.$("#defineGoal").disabled,true);
  assert.doesNotMatch(c.picker(),/agent-row selected/);
});

test("manage sign-ins is scoped to the enabled worker and survives sample refresh",()=>{
  const c = setup(["codex"]);
  const worker = c.fleet.workers[0];
  assert.match(c.picker(), /Manage sign-ins/);
  c.showWorkerAgents(worker);
  const target = c.$("#workerAgents");
  assert.match(target.innerHTML,/data-operation="logout"/);
  assert.match(target.innerHTML,/data-operation="login"/);
  vm.runInNewContext('authFlow = {target:$("#workerAgents")}',c);
  target.innerHTML = "active challenge";
  c.showWorkerAgents(worker);
  assert.equal(target.innerHTML,"active challenge");
  worker.signins = false;
  c.showWorkerAgents(worker);
  assert.equal(target.hidden,true);
  assert.doesNotMatch(c.picker(),/Manage sign-ins/);
});
