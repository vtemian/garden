import {test} from "node:test";
import assert from "node:assert/strict";
import {SignIn, loginPrompt, signRequest} from "../signin.js";
import type {WorkerInfo} from "../ui.js";

const worker: WorkerInfo = {id:"spark", name:"Spark", role:"build", runtime:"a".repeat(64),
  tools:["codex","claude"], arch:"arm64", slots:1, running:0, status:"active", signins:true,
  ready:[], online:true};
const challenge = {url:"https://claude.ai/oauth/authorize?request_id=example123"};

function panel() {
  return {innerHTML:"", replaceChildren(){}, querySelectorAll:()=>[], querySelector:()=>null,
    scrollIntoView(_options: ScrollIntoViewOptions){}};
}

test("login links cannot change origin or inject content", () => {
  const url = "https://auth.openai.com/codex/device", code = "DEMO-12345";
  assert.match(loginPrompt("codex", worker, {url,code}), /noopener noreferrer/);
  assert.throws(()=>loginPrompt("codex", worker, {url:url+".invalid", code}));
  assert.throws(()=>loginPrompt("codex", worker, {url,code:"<script>"}));
  assert.throws(()=>loginPrompt("claude", worker, {url:"https://claude.ai@evil.invalid/oauth/authorize"}));
  assert.match(loginPrompt("claude", worker, challenge), /type="password"/);
});

test("cancel drops pending challenges even if a stale poll reports success", async t => {
  const pending: {url:string; options:RequestInit; resolve:(result:Response)=>void}[] = [];
  const outcomes: boolean[] = [];
  t.mock.method(globalThis,"fetch",(url:string,options:RequestInit)=>new Promise<Response>(resolve =>
    pending.push({url,options,resolve})));
  const target = panel();
  const flow = new SignIn(target, worker, "codex", "login", ok=>outcomes.push(ok));
  const result = flow.request("login");
  flow.close();
  assert.equal(pending[0].url, "/api/signin");
  assert.equal(JSON.parse(String(pending[1].options.body)).action, "cancel");
  pending[0].resolve(Response.json({state:"success"}));
  await result;
  assert.deepEqual(outcomes, [false]);
});

test("manual responses stay in a private POST body and never enter a URL", async t => {
  const fetch = t.mock.method(globalThis,"fetch",async () => Response.json({state:"checking"}));
  await signRequest({worker:worker.id, provider:"claude", token:"mock"},"respond","mock-response");
  const [url, options] = fetch.mock.calls[0].arguments;
  assert.equal(url,"/api/signin");
  assert.equal(options?.method,"POST");
  assert.equal(options?.cache,"no-store");
  assert.equal(JSON.parse(String(options?.body)).code, "mock-response");
});

test("bring the expanded challenge into view once without disturbing later input",()=>{
  const calls: string[] = [];
  const target = {
    ...panel(),
    scrollIntoView:(o: ScrollIntoViewOptions)=>calls.push(o.block ?? "")
  };
  const flow = new SignIn(target,worker,"claude","login",()=>{});
  flow.show({state:"starting"});
  flow.show({state:"waiting",...challenge});
  flow.show({state:"waiting",...challenge});
  assert.deepEqual(calls,["nearest"]);
});
