const $ = selector => document.querySelector(selector);
const escape = text => String(text ?? "").replace(/[&<>"']/g, char =>
  ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"})[char]);
const short = sha => sha?.slice(0, 8) || "—";
const when = t => new Date(t * 1000).toLocaleTimeString([], {hour12: false});
const title = t => `${t.goal.unit} per item + ${t.goal.fee} fee`;
const labels = {working: "Building", repair: "Repair", waiting: "Question", review: "Review",
  queued: "Queued", checking: "Verifying", landed: "Landed", landing: "Landing", stale: "Outdated",
  failed: "Failed", rejected: "Rejected", cancelled: "Cancelled"};
const commands = {approve: "Approve & land", reject: "Reject", retry: "Retry", answer: "Answer", cancel: "Cancel"};
const badge = stage => `<span class="badge ${stage}">${labels[stage]}</span>`;
let data, current, decision, lastRender, busy;
const overview = new HistoryFeed();
let focusFeed, refreshing = false;

async function send(form, body) {
  if (busy) return;
  busy = true;
  const dialog = form.closest("dialog");
  try {
    const response = await fetch("/api/command", {method: "POST",
      headers: {"Content-Type": "application/json", "X-Garden": "operator"},
      body: JSON.stringify({...body, request: form.dataset.request})});
    const result = await response.json();
    if (response.status === 503) throw Error(result.error);
    if (!response.ok) {
      dialog.close();
      throw Error(result.error);
    }
    dialog.close();
    form.reset();
    location.hash = result.task;
  } catch (error) {
    if (dialog.open) {
      const alert = dialog.querySelector("[role=alert]");
      alert.textContent = "No confirmation received. Submit again to retry the same request.";
      return;
    }
    $("#error").textContent = error.message;
    $("#error").hidden = false;
    setTimeout(() => $("#error").hidden = true, 6000);
  } finally { busy = false; }
}

function openForm(id) {
  $(id + " [role=alert]").textContent = "";
  $(id + " form").dataset.request = crypto.randomUUID();
  $(id).showModal();
}
document.querySelectorAll(".close").forEach(button => button.onclick = () => button.closest("dialog").close());
$("#new").onclick = () => {
  $("#after").innerHTML = '<option value="">No dependency</option>' + data.tasks.map(t =>
    `<option value="${t.id}">${short(t.id)} · ${title(t)} · ${labels[t.stage]}</option>`).join("");
  $("#provider").innerHTML = ["codex", "claude"].map(p => {
    const enabled = data.worker.providers.includes(p);
    return `<option value="${p}" ${enabled ? "" : "disabled"}>${p === "codex" ? "Codex" : "Claude Code"}${enabled ? "" : " · offline"}</option>`;
  }).join("");
  openForm("#create");
};
$("#create form").onsubmit = event => {
  event.preventDefault();
  const form = event.target, v = new FormData(form);
  send(form, {action: "start", unit: +v.get("unit"), fee: +v.get("fee"), after: v.get("after") || null,
    note: v.get("note"), provider: v.get("provider")});
};
$("#decision form").onsubmit = event => {
  event.preventDefault();
  send(event.target, {...decision, text: event.target.elements.text.value});
};
$("#work").onclick = event => {
  const action = event.target.closest("button")?.dataset.action;
  if (!action) return;
  const t = current;
  decision = {action, version: t.version, task: t.id, proof: t.proof?.id};
  $("#decision-title").textContent = commands[action] + " this goal?";
  $("#context").textContent = action === "approve" ? `Fast-forward main to verified commit ${t.candidate}.` :
    action === "answer" ? t.question : title(t);
  $("#response").hidden = ["approve", "retry"].includes(action);
  $("#response textarea").required = action === "answer";
  $("#response textarea").value = "";
  $("#confirm").textContent = commands[action];
  openForm("#decision");
};

function graph(t) {
  const lineage = [t];
  while (lineage[0].after) lineage.unshift(data.tasks.find(item => item.id === lineage[0].after));
  const next = data.tasks.filter(item => item.after === t.id);
  if (lineage.length === 1 && !next.length) return "";
  const node = item => `<a href="#${item.id}" class="${item.id === t.id ? "here" : ""}">${short(item.id)} · ${labels[item.stage]}</a>`;
  return `<section class="graph"><h3>Dependencies</h3>
    <div>${lineage.map(node).join(" → ")}${next.length ? " → " + next.map(node).join(" / ") : ""}</div></section>`;
}

function detail(t, events) {
  const actions = {review: ["reject", "approve"], waiting: ["cancel", "answer"], queued: ["cancel"],
    repair: ["cancel"], checking: ["cancel"], working: ["cancel"], landed: [], landing: []}[t.stage] || ["retry"];
  const flow = ["Queued", "Build", "Verify", "Review", "Land"];
  const position = {queued:0, working:1, repair:1, waiting:1, checking:2, review:3, landing:4, landed:5}[phase(t)];
  const parent = data.tasks.find(item => item.id === t.after);
  const links = parent ? `<a href="#${parent.id}">${short(parent.id)} · ${labels[parent.stage]}</a> → ` : "";
  const usage = events.flatMap(e => e.data.usage ? [e.data.usage] : []);
  const cost = usage.reduce((sum, u) => sum + u.cost, 0);
  const log = events.slice().reverse().map(e => {
    const d = e.data;
    const message = d.log || d.question || d.answer || d.runtime || d.landed?.slice(0,8) ||
      (d.proof && `${outcome(d.proof)} · ${short(d.candidate)}${d.reason ? " · " + d.reason : ""}`) ||
      d.reason ||
      (d.usage && `${d.usage.outcome} · ${d.usage.tokens ?? "—"} tokens`) ||
      (d.stage === e.kind ? "" : d.stage);
    const name = e.kind === "verified" ? "Gate" : e.kind;
    const artifact = d.proof ? `<details><summary>Inspect attempt</summary><pre>${escape(d.diff)}\n${escape(JSON.stringify(d.proof,null,2))}</pre></details>` : "";
    return `<li><small>${when(e.at)} · ${e.actor}</small><b>${name}</b> ${escape(message)}${artifact}</li>`;
  }).join("");
  return `<div class="case"><div class="row"><small>${links}GOAL / ${short(t.id)}</small>${badge(phase(t))}</div>
    <h1>${title(t)}</h1>
    <div class="row"><span>${escape(t.runtime || t.provider)} · Run ${t.run}</span>
    <div>${actions.map(a => `<button data-action="${a}" class="${["approve","answer","retry"].includes(a) ? "primary" : ""}">${commands[a]}</button>`).join("")}</div></div>
    ${parent && parent.stage !== "landed" && t.stage === "queued" ? `<p class="notice">Waiting for <a href="#${parent.id}">${title(parent)}</a> to land.</p>` : ""}
    ${t.question || t.reason ? `<p class="notice">${escape(t.question || t.reason)}</p>` : ""}
    ${position == null ? "" : `<ol>${flow.map((step,i) => `<li class="${i < position ? "done" : i === position ? "now" : ""}">${i < position ? "✓ " : ""}${step}</li>`).join("")}</ol>`}
    <div class="columns"><div>
      <section><h3>Change <code>price.py</code></h3>${evidence(t)}</section>
      ${graph(t)}
      <section><h3>Execution</h3>
      <p>Turns ${t.attempts}/${data.budget.turns} · Repairs ${t.repairs}/${data.budget.repairs} · Limit ${data.budget.seconds}s per turn</p>
      <p><span id="elapsed">${Math.round(t.updated-t.created)}s to last event</span> · ${usage.length ? "$"+cost.toFixed(3) : "—"} reported API cost</p>
      ${t.goal.note ? `<p>First attempt · ${escape(t.goal.note)}</p>` : ""}
      <details><summary>Event history · ${events.length}</summary><pre>${escape(JSON.stringify(events, null, 2))}</pre></details>
      </section></div>
      <section><h3>Activity <small>Latest first</small></h3><ul>${log}</ul></section>
    </div></div>`;
}

function evidence(t) {
  const p = t.proof;
  if (!p) return "<p>Waiting for a committed change and independent checks.</p>";
  const diff = t.diff.split("\n").slice(5).map(line =>
    `<span class="${line.startsWith("+") ? "plus" : line.startsWith("-") ? "minus" : ""}">${escape(line)}</span>`).join("");
  return `<code>${short(t.base)} → ${t.candidate}</code><pre class="diff">${diff}</pre>
    <h3>${t.stage === "stale" ? "Expired verdict" : "Verification"} <small>${escape(p.adapter)}</small></h3>
    ${Object.entries(p.results).map(([name, ok]) => `<div class="row gate">${escape(name)}<b class="${ok ? "pass" : ok === null ? "" : "fail"}">${ok ? "✓ Passed" : ok === null ? "Pending" : "× Failed"}</b></div>`).join("")}
    <details><summary>Verdict · ${short(p.id)}</summary><pre>${escape(JSON.stringify(p,null,2))}</pre></details>`;
}

function render() {
  $("#connection").textContent = data.online ? "●  Connected" : "○  Scheduler offline";
  $("#new").disabled = !data.online || !data.worker.providers.length;
  $("#build").textContent = "Private staging · " + short(data.revision);
  const compute = location.hash === "#compute";
  const all = !current && !compute;
  $("#all").classList.toggle("active", all);
  $("#timeline").hidden = !all;
  $("header").hidden = $("#work").hidden = all;
  $("#computeLink").classList.toggle("active", compute);
  $("#branch").textContent = compute ? $("#zones").textContent : "main";
  if (all) {
    if (lastRender !== "all-"+overview.cursor) sidebar(data.tasks);
    lastRender = "all-"+overview.cursor;
    updateTimeline();
    return;
  }
  if (compute) {
    if (lastRender !== sampled) {
      sidebar(data.tasks);
      $("#work").innerHTML = computePage();
      lastRender = sampled;
    }
    return;
  }
  const key = current?.id + "/" + current?.version + "/" + overview.cursor;
  if (key === lastRender) return;
  lastRender = key;
  sidebar(data.tasks, current?.id);
  $("#work").innerHTML = current ? detail(current, data.events.filter(e => e.task === current.id)) :
    '<div class="case"><h1>Parcel pricing</h1><p>Start a goal to update the Python sample. You review the diff before it lands.</p></div>';
}
$("#new").disabled = true;
initNavigation();
initEnrollment();
initControls();
initTimeline();
window.onhashchange = refresh;
setInterval(() => {
  if ($("#elapsed") && current?.stage === "working" && data.online) {
    $("#elapsed").textContent = Math.max(0, Math.round(Date.now()/1000 - current.stamp)) + "s this turn";
  }
}, 1000);

async function refresh() {
  if (refreshing) return;
  refreshing = true;
  const route = location.hash.slice(1);
  try {
    const page = await overview.poll();
    await sampleFleet();
    const view = replay(overview.events);
    const id = view.jobs.get(route)?.id;
    if (id !== focusFeed?.goal) focusFeed = id ? new HistoryFeed(id) : null;
    if (focusFeed && focusFeed.cursor !== overview.cursor) await focusFeed.poll();
    if (location.hash.slice(1) !== route) return;
    const events = focusFeed?.events || [];
    current = replay(events).jobs.get(id);
    data = {...page, ...view, events};
    render();
  } catch (error) {
    $("#new").disabled = true;
    $("#connection").textContent = "Reconnecting…";
    console.error(error);
  } finally {
    refreshing = false;
    if (location.hash.slice(1) !== route) refresh();
  }
}
setInterval(refresh, 1500);
refresh();
