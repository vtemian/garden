const $ = selector => document.querySelector(selector);
const escape = text => String(text ?? "").replace(/[&<>"']/g, char =>
  ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"})[char]);
const short = sha => sha?.slice(0, 8) || "—";
const when = t => new Date(t * 1000).toLocaleTimeString([], {hour12: false});
const title = t => t.goal.intent ? escape(t.goal.intent) : `${t.goal.unit} per item + ${t.goal.fee} fee`;
const labels = {definition:"Confirm goal", clarify:"Question", working: "Building", repair: "Repair", waiting: "Question", review: "Review",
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
      dialog?.close();
      throw Error(result.error);
    }
    dialog?.close();
    form.reset();
    location.hash = result.task;
    refresh();
  } catch (error) {
    if (dialog?.open) {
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
$("#new").onclick = () => { location.hash = "new"; };
$("#decision form").onsubmit = event => {
  event.preventDefault();
  send(event.target, {...decision, text: event.target.elements.text.value});
};
$("#work").onclick = event => {
  const tab = event.target.closest("[data-tab]")?.dataset.tab;
  if (tab && current) {
    activeTab = tab;
    $("#work").innerHTML = detail(current, data.events);
    return;
  }
  const action = event.target.closest("button")?.dataset.action;
  if (!action) return;
  const t = current;
  decision = {action, version: t.version, task: t.id, proof: t.proof?.id};
  $("#decision-title").textContent = commands[action] + " this goal?";
  $("#context").textContent = action === "approve" ? `${t.goal.gates?.find(g => g.kind === "human")?.evidence || ""} Fast-forward main to verified commit ${t.candidate}.` :
    action === "answer" ? t.question : t.goal.intent || title(t);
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
  const parent = data.jobs.get(t.after);
  const usage = events.flatMap(e => e.data.usage ? [e.data.usage] : []);
  const cost = usage.length && usage.every(u => Number.isFinite(u.cost)) ?
    "$" + usage.reduce((sum, u) => sum + u.cost, 0).toFixed(3) : "—";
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
  const execution = `
      <p>Turns ${t.attempts}/${data.budget.turns} · Repairs ${t.repairs}/${data.budget.repairs} · Limit ${data.budget.seconds}s per turn</p>
      <p><span id="elapsed">${Math.round(t.updated-t.created)}s to last event</span> · ${cost} reported API cost</p>
      ${t.goal.note ? `<p>First attempt · ${escape(t.goal.note)}</p>` : ""}
      <details><summary>Event history · ${events.length}</summary><pre>${escape(JSON.stringify(events, null, 2))}</pre></details>
  `;
  return goalView(t, events, parent, actions, log, execution);
}

function evidence(t) {
  const p = t.proof;
  if (!p) return "<p>Waiting for a committed change and independent checks.</p>";
  return `<code>${short(t.base)} → ${t.candidate}</code>
    <h3>${t.stage === "stale" ? "Expired verdict" : "Verification"} <small>${escape(p.adapter)}</small></h3>
    ${Object.entries(p.results).map(([name, ok]) => `<div class="row gate">${escape(name)}<b class="${ok ? "pass" : ok === null ? "" : "fail"}">${ok ? "✓ Passed" : ok === null ? "Pending" : "× Failed"}</b></div>`).join("")}
    <details><summary>Verdict · ${short(p.id)}</summary><pre>${escape(JSON.stringify(p,null,2))}</pre></details>`;
}

function render() {
  $("#connection").textContent = data.online ? "●  Connected" : "○  Scheduler offline";
  $("#new").disabled = !data.online;
  $("#build").textContent = "Private staging · " + short(data.revision);
  const compute = location.hash === "#compute";
  const creating = location.hash === "#new";
  const all = !creating && !current && !compute;
  $("#newGoal").hidden = !creating;
  $("#new").classList.toggle("active", creating);
  $("#all").classList.toggle("active", all);
  $("#timeline").hidden = !all;
  $("header").hidden = all;
  $("#work").hidden = all || creating;
  $("#computeLink").classList.toggle("active", compute);
  if (creating) {
    if (lastRender !== "new") {
      $("#crumb").innerHTML = `<a href="#all" aria-label="All goals">${icon("left")}</a> <b>New goal</b>`;
      $("#branch").textContent = "Parcel / main";
      sidebar(data.tasks);
      newGoal();
      lastRender = "new";
    }
    updateAgents();
    return;
  }
  if (!all) {
    $("#crumb").innerHTML = compute ? "All projects" :
      `<a href="#all" aria-label="All goals">${icon("left")}</a> ${escape(current.project)} / <b>${current.goal.draft ? "Define goal" : title(current)}</b>`;
    $("#branch").textContent = compute ? $("#zones").textContent :
      duration((closed.has(current.stage) ? current.updated : data.now) - current.created);
  }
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
  const key = current.id + "/" + current.version;
  if (key === lastRender) return;
  lastRender = key;
  sidebar(data.tasks, current?.id);
  $("#work").innerHTML = current.goal.draft ? definitionView(current) : detail(current, data.events);
  if (current.goal.draft) bindDefinition(current);
}
$("#new").disabled = true;
initNavigation();
initEnrollment();
initAgents();
initControls();
initTimeline();
window.onhashchange = refresh;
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
