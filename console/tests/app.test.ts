import {test} from "node:test";
import assert from "node:assert/strict";
import type {Fleet} from "../ui.js";
import type {Page} from "../history.js";

class NodeStub {
  value = "";
  textContent = "";
  innerHTML = "";
  hidden = false;
  disabled = false;
  dataset = {};
  classList = {toggle() {}};
  addEventListener() {}
  setAttribute() {}
  querySelector() { return null; }
}

test("bootstrap joins the independent journal and fleet endpoints across route changes", async t => {
  const log = t.mock.method(console, "error");
  const elements = new Map<string, NodeStub>();
  function querySelector(id:string) {
    const element = elements.get(id) ?? new NodeStub();
    elements.set(id, element);
    return element;
  }
  const route = {hash:"#compute"};
  const browser = {addEventListener(){}, onhashchange: async () => {}};
  Object.assign(globalThis, {document:{querySelector, querySelectorAll:()=>[], addEventListener(){}},
    window:browser, location:route, requestAnimationFrame(){}});
  t.mock.method(globalThis, "setInterval", () => {});
  const page: Page = {
    events:[{task:"g1", seq:1, at:5, kind:"define", actor:"operator", data:{
      stage:"queued", provider:"codex", project:"parcel", goal:{draft:true,intent:"Charge five"}
    }}],
    cursor:1, more:false, reset:false, now:10, online:true, revision:"abcd",
    worker:{providers:["codex"]}, budget:{turns:8, repairs:2, seconds:180}
  };
  const fleet: Fleet = {now:10, environments:[], workers:[
    {id:"host",name:"Bastion",arch:"amd64",role:"build",runtime:"abc",tools:["codex"],
      slots:1,running:0,signins:true,ready:["codex"],status:"active",online:true}
  ]};
  const urls: string[] = [];
  t.mock.method(globalThis,"fetch", async (url:string) => {
    urls.push(url);
    return Response.json(url === "/api/compute" ? fleet : page);
  });
  await import("../app.js");
  await new Promise(resolve=>setImmediate(resolve));
  assert.match(querySelector("#work").innerHTML,/Bastion/);
  assert.equal(querySelector("#zones").textContent,"1 online");
  route.hash = "#all";
  await browser.onhashchange();
  assert.match(querySelector("#activity").innerHTML,/Charge five/);
  route.hash = "#g1";
  await browser.onhashchange();
  assert.ok(urls.includes("/api/changes?since=0&goal=g1"));
  assert.match(querySelector("#work").innerHTML,/id="definition"/);
  route.hash = "#new";
  await browser.onhashchange();
  assert.equal(querySelector("#defineGoal").disabled,false);
  assert.match(querySelector("#provider").innerHTML,/Codex/);
  assert.equal(log.mock.callCount(),0);
});
