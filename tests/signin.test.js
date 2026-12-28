const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm"), fs = require("node:fs");
function setup(extra = {}) {
  const c = {crypto, setTimeout, clearTimeout, AbortSignal, escape:s=>s, icon:k=>k, ...extra};
  vm.runInNewContext(fs.readFileSync("garden/static/signin.js","utf8")+";this.Client=SignIn", c);
  return c;
}

test("login links cannot change origin or inject content", () => {
  const {loginPrompt} = setup();
  const url = "https://auth.openai.com/codex/device", code = "DEMO-12345";
  assert.match(loginPrompt("codex", {}, {url,code}), /noopener noreferrer/);
  assert.throws(()=>loginPrompt("codex", {}, {url:url+".invalid", code}));
  assert.throws(()=>loginPrompt("codex", {}, {url,code:"<script>"}));
  assert.throws(()=>loginPrompt("claude", {}, {url:"https://claude.ai@evil.invalid/oauth/authorize"}));
  assert.match(loginPrompt("claude", {name:"Spark"},
    {url:"https://claude.ai/oauth/authorize?request_id=example123"}), /type="password"/);
});

test("cancel drops pending challenges even if a stale poll reports success", async () => {
  const pending = [], outcomes = [];
  const c = setup({fetch:(url, opts)=>new Promise(resolve=>pending.push({url,opts,resolve}))});
  const flow = new c.Client({replaceChildren(){}},{id:"spark"},"codex","login",ok=>outcomes.push(ok));
  const result = flow.request("login");
  flow.close();
  assert.equal(pending[0].url, "/api/signin");
  assert.equal(JSON.parse(pending[1].opts.body).action, "cancel");
  pending[0].resolve({ok:true,json:async()=>({state:"success"})});
  await result;
  assert.deepEqual(outcomes, [false]);
});

test("manual responses stay in a private POST body and never enter a URL", async () => {
  let request;
  const c = setup({fetch:async(url, opts)=>{
    request = {url,opts};
    return {ok:true,json:async()=>({state:"checking"})};
  }});
  await c.signRequest({provider:"claude"},"respond","mock-response");
  assert.equal(request.url,"/api/signin");
  assert.equal(request.opts.method,"POST");
  assert.equal(request.opts.cache,"no-store");
  assert.equal(JSON.parse(request.opts.body).code, "mock-response");
});

test("bring the expanded challenge into view once without disturbing later input",()=>{
  const c = setup({hardware:()=>"",toolName:p=>p});
  const calls = [];
  const target = {querySelectorAll:()=>[],querySelector:()=>null,scrollIntoView:o=>calls.push(o.block)};
  const flow = new c.Client(target,{name:"Example",id:"one"},"claude","login",()=>{});
  const result = {url:"https://claude.ai/oauth/authorize?request_id=example123"};
  flow.show("starting");
  flow.show("waiting",result);
  flow.show("waiting",result);
  assert.deepEqual(calls,["nearest"]);
});
