import {gates} from "./definition.js";
import {outcome, phase, type Stage, type Task, type JournalEntry} from "./history.js";
import {closed, hardware, icon, toolName, type Icon} from "./navigation.js";
import {commands, data, escape, fleet, labels, short, title, when, type Decision} from "./ui.js";

type Tab = "Activity" | "Logs" | "Changes" | "Checks";
let activeTab: Tab = "Activity", lastGoal: string | undefined;
export function selectTab(tab: string) {
  if (tab === "Activity" || tab === "Logs" || tab === "Changes" || tab === "Checks") activeTab = tab;
}
export function routePosition(t: Pick<Task, "stage" | "operation" | "proof"> & {attempts?:number}) {
  const phaseIndex: Partial<Record<Stage, number>> = {queued:0, repair:1, waiting:1, working:1, checking:2, review:3, rejected:3, landing:4, landed:5};
  return phaseIndex[phase(t)] ?? (t.proof ? 2 : t.attempts ? 1 : 0);
}

export function routeMap(t: Task, events: JournalEntry[]) {
  const position = routePosition(t);
  const boundary = events.findLastIndex(e => ["start","define","confirm","retry"].includes(e.kind));
  const recent = events.slice(Math.max(0, boundary));
  function zone(operation: "build" | "verify") {
    const run = recent.findLast(e => e.kind === "claimed" && e.data.operation === operation);
    if (!run) return "";
    const w = fleet.workers.find(item => item.id === run.data.worker || item.verifier === run.data.worker);
    return (w ? hardware(w.arch)+" " : "") + escape(run.data.worker_name);
  }
  const stages: [string, Icon, string, Tab][] = [
    ["Goal","goal",when(t.created),"Activity"],
    [toolName(t.provider),"code",zone("build"),"Logs"],
    [t.profile ? "ZipCI" : "Checks","shield",zone("verify"),"Checks"],
    ["Review","eye",t.stage === "review" ? "Needs you" : "","Changes"],
    ["Land","branch","main","Activity"]
  ];
  const loop = t.repairs ? `<button class="loop" data-tab="Activity">
    ${icon("retry",16)} ${t.repairs} repair${t.repairs===1?"":"s"} ${icon("down",14)}</button>` : "";
  return `<div class="diagram"><div class="route">${loop}
    ${stages.map(([label,mark,sub,tab],j) => {
      const state = j < position ? "done" : j > position ? "" : closed.has(t.stage) ? "halted" :
        ["working","landing"].includes(t.stage) ? "running" : "here";
      return `<button class="stop ${state}" data-tab="${tab}">
        <span>${icon(mark,26)}</span>${label}<small>${sub}</small></button>`;
    }).join("")}</div>
    <div>${t.stage === "landed" ? "Landed" : labels[phase(t)]} · ${title(t)}</div>
  </div>`;
}

function goalView(t: Task, events: JournalEntry[], parent: Task | undefined, actions: Decision[], log: string, execution: string) {
  if (lastGoal !== t.id) {
    activeTab = t.candidate ? "Changes" : "Activity";
    lastGoal = t.id;
  }
  const proof = t.proof;
  const checks = Object.entries(proof?.results || {});
  const logs = events.filter(e => e.data.log).map(e => when(e.at)+"  "+e.data.log).join("\n");
  const filename = t.diff?.match(/^\+\+\+ b\/(.+)$/m)?.[1] ?? "price.rs";
  const diff = (t.diff || "").split("\n").slice(5);
  const tabs: Record<Tab, string | number> = {Changes:t.diff ? 1 : 0, Checks:checks.length, Activity:events.length, Logs:""};
  const detail: Record<Tab, string> = {
    Activity: `${execution}${graph(t)}<ul>${log}</ul>`,
    Logs: `<pre>${escape(logs || "No output yet.")}</pre>`,
    Checks: evidence(t) + (t.goal.gates ? gates(t.goal.gates) : ""),
    Changes: !t.diff ? "<p>Waiting for a committed change.</p>" :
      `<details open><summary>${escape(filename)}</summary><pre class="diff">${diff.map(line =>
        `<span class="${line.startsWith("+") ? "plus" : line.startsWith("-") ? "minus" : ""}">${escape(line)}</span>`).join("")}</pre></details>`
  };
  const verdict = !proof ? "" : t.stage === "stale" ? "Expired verdict" : proof.passed ?
    `${icon("check")} ${checks.length} checks passed` : outcome(proof);
  return `${routeMap(t,events)}<div class="reviewBody">
    ${parent && parent.stage !== "landed" && t.stage === "queued" ? `<p>Waiting for <a href="#${parent.id}">${title(parent)}</a> to land.</p>` : ""}
    ${t.question || t.reason ? `<p class="notice">${escape(t.question || t.reason)}</p>` : ""}
    <div class="row revision"><span>${icon("branch")} proposal   →   main   <code title="${t.candidate || ""}">${short(t.candidate)}</code></span>
      <button data-tab="Checks">${verdict}</button></div>
    <div class="tabs">${Object.entries(tabs).map(([name,n]) =>
      `<button data-tab="${name}" aria-pressed="${name === activeTab}">${name} <code>${n}</code></button>`).join("")}</div>
    <div class="evidence">${detail[activeTab]}</div>
    <div class="row verdict"><span>${proof?.passed && t.stage === "review" ? "Verified revision" : "Goal"}  
      <code>${short(t.stage === "review" ? t.candidate : t.id)}</code></span><div>
      ${actions.map(a => `<button data-action="${a}" class="${["approve","answer","retry"].includes(a) ? "primary" : ""}">${commands[a]}</button>`).join("")}
    </div></div></div>`;
}

function graph(t: Task) {
  const lineage = [t];
  while (lineage[0].after) {
    const parent = data.jobs.get(lineage[0].after);
    if (!parent || lineage.includes(parent)) break;
    lineage.unshift(parent);
  }
  const next = data.tasks.filter(item => item.after === t.id);
  if (lineage.length === 1 && !next.length) return "";
  const node = (item: Task) => `<a href="#${item.id}" class="${item.id === t.id ? "here" : ""}">${short(item.id)} · ${labels[item.stage]}</a>`;
  return `<section class="graph"><h3>Dependencies</h3>
    <div>${lineage.map(node).join(" → ")}${next.length ? " → " + next.map(node).join(" / ") : ""}</div></section>`;
}

export function detail(t: Task, events: JournalEntry[]) {
  const byStage: Partial<Record<Stage, Decision[]>> = {review: ["reject", "approve"], waiting: ["cancel", "answer"], queued: ["cancel"],
    repair: ["cancel"], checking: ["cancel"], working: ["cancel"], landed: [], landing: []};
  const actions: Decision[] = byStage[t.stage] ?? ["retry"];
  const parent = t.after ? data.jobs.get(t.after) : undefined;
  const usage = events.flatMap(e => e.data.usage ? [e.data.usage] : []);
  const cost = usage.length && usage.every(u => Number.isFinite(u.cost)) ?
    "$" + usage.reduce((sum, u) => sum + (u.cost ?? 0), 0).toFixed(3) : "—";
  const log = events.slice().reverse().map(e => {
    const d = e.data;
    const message = d.log || d.question || d.answer || d.runtime || d.landed?.slice(0,8) ||
      (d.proof && `${outcome(d.proof)} · ${short(d.candidate)}${d.reason ? " · " + d.reason : ""}`) ||
      d.reason ||
      (d.usage && `${d.usage.outcome} · ${d.usage.tokens ?? "—"} tokens`) ||
      (d.stage === e.kind ? "" : d.stage);
    const name = e.kind === "verified" ? "Gate" : e.kind;
    const artifact = d.proof ? `<details><summary>Inspect attempt</summary><pre>${escape(d.diff)}\n${escape(JSON.stringify(d.proof,null,2))}</pre></details>` : "";
    return `<li><small>${when(e.at)} · ${escape(e.actor)}</small><b>${escape(name)}</b> ${escape(message)}${artifact}</li>`;
  }).join("");
  const execution = `
      <p>Turns ${t.attempts}/${data.budget.turns} · Repairs ${t.repairs}/${data.budget.repairs} · Limit ${data.budget.seconds}s per turn</p>
      <p><span id="elapsed">${Math.round(t.updated-t.created)}s to last event</span> · ${cost} reported API cost</p>
      ${t.goal.note ? `<p>First attempt · ${escape(t.goal.note)}</p>` : ""}
      <details><summary>Event history · ${events.length}</summary><pre>${escape(JSON.stringify(events, null, 2))}</pre></details>
  `;
  return goalView(t, events, parent, actions, log, execution);
}

function evidence(t: Task) {
  const p = t.proof;
  if (!p) return "<p>Waiting for a committed change and independent checks.</p>";
  return `<code>${short(t.base)} → ${t.candidate}</code>
    <h3>${t.stage === "stale" ? "Expired verdict" : "Verification"} <small>${escape(p.adapter)}</small></h3>
    ${Object.entries(p.results).map(([name, ok]) => `<div class="row gate">${escape(name)}<b class="${ok ? "pass" : ok === null ? "" : "fail"}">${ok ? "✓ Passed" : ok === null ? "Pending" : "× Failed"}</b></div>`).join("")}
    <details><summary>Verdict · ${short(p.id)}</summary><pre>${escape(JSON.stringify(p,null,2))}</pre></details>`;
}
