import {phase, replay, type JournalEntry, type Task, type Run, type Snapshot, type Tool} from "./history.js";
import {closed, duration, hardware, icon, toolName} from "./navigation.js";
import {$, data, escape, fleet, labels, overview, title, when} from "./ui.js";

let span = 1800, paused: number | null = null, filter: Tool | "" = "", moreRuns = 24;
const markedTime = () => paused ?? data.now;
export function partition(view: Snapshot, start: number, end: number, tool: Tool | "") {
  const match = (t: Task) => !tool || t.provider === tool || (tool === "zipci" && t.operation === "verify");
  const needs = [], queue = [], finished = [];
  for (const t of view.tasks.slice().reverse()) {
    if (!match(t)) continue;
    if (["waiting","clarify","definition","review","failed","stale"].includes(t.stage)) needs.push(t);
    else if (!closed.has(t.stage) && t.stage !== "working") queue.push(t);
    else if (closed.has(t.stage) && t.updated >= start) finished.push(t);
  }
  const tracks = view.runs.filter(run => (!tool || run.tool === tool) && run.start <= end && (run.end ?? end) >= start);
  tracks.sort((a,b) => Number(!!a.end)-Number(!!b.end) || (b.end || a.start)-(a.end || b.start));
  return {needs, queue, tracks, finished};
}

function decisions(list: Task[]) {
  return list.map(t => {
    const question = ["waiting","clarify"].includes(t.stage);
    const hint = question ? t.question : t.stage === "review" ? "Checks passed" : labels[t.stage];
    return `<a class="attention" href="#${t.id}">${icon(question ? "question" : "eye")}
      <span>${escape(t.project)}</span><strong>${title(t)}</strong><span>${escape(hint)}</span>
      <code>${duration(markedTime()-t.updated)} ago</code>
      <b>${question ? "Answer" : "Review"} ${icon("arrow",16)}</b></a>`;
  }).join("");
}

function track(run: Run, t: Task, from: number, to: number) {
  const start = Math.max(run.start, from), end = Math.min(run.end ?? to, to);
  const x = 100*(start-from)/(to-from), width = Math.max(.5,100*(end-start)/(to-from));
  const result = run.result ? labels[run.result] : "Working";
  const label = `${title(t)} · ${result} · ${duration(end-run.start)}`;
  const state = !run.end ? "live" : ["review","checking","landed"].includes(run.result ?? "") ? "past" : "stopped";
  return `<a href="#${t.id}" class="track ${state}" title="${label}" aria-label="${label}">
    <svg viewBox="0 0 100 35" preserveAspectRatio="none" aria-hidden="true">
      <rect x="${x}" width="${width}" height="35"/>
      <path d="M${x} 0v35" vector-effect="non-scaling-stroke" stroke-width="4"/>
    </svg>
    <span><span>${escape(t.project)}</span> <b>${title(t)}</b></span>
    <code>${run.end ? result+" · " : ""}${duration(end-run.start)}</code></a>`;
}

function lanes(view: Snapshot, tracks: Run[], from: number, to: number) {
  const groups = new Map<string, Run[]>();
  for (const run of tracks.slice(0,moreRuns)) {
    const key = run.tool + "/" + run.zone;
    const group = groups.get(key) ?? [];
    group.push(run);
    groups.set(key, group);
  }
  let html = "";
  for (const group of groups.values()) {
    const first = group[0], w = first.zone && fleet.workers.find(worker =>
      worker.id === first.zone || worker.verifier === first.zone);
    html += `<div class="lane"><div><b>${toolName(first.tool)}</b> <code>${group.filter(r=>!r.end).length}</code>
      <p>${w ? hardware(w.arch) : ""} ${escape(first.worker || "Legacy")}</p></div>
      <div class="runs">${group.map(run => track(run,view.jobs.get(run.task)!,from,to)).join("")}</div></div>`;
  }
  return html + (tracks.length > moreRuns ? `<button id="moreRuns">Show more · ${tracks.length-moreRuns}</button>` : "");
}

function waveform(events: JournalEntry[], from: number, to: number) {
  const bins = Array<number>(160).fill(0);
  for (const e of events) {
    if (e.at >= from && e.at <= to && e.data.stage) bins[Math.min(159, Math.floor(160*(e.at-from)/(to-from)))]++;
  }
  const peak = Math.max(1,...bins);
  return `<svg viewBox="0 0 960 36" preserveAspectRatio="none" aria-hidden="true">${bins.map((n,j) =>
    `<path d="M${j*6+3} 35v-${3+n*30/peak}" stroke-width="3" stroke="${n ? "#568875":"#bdcec5"}"/>`).join("")}</svg>`;
}

function timeline() {
  const to = markedTime(), from = to-span, history = overview.events;
  const view = paused === null ? data : replay(history, to);
  const {needs, queue, tracks, finished} = partition(view,from,to,filter);
  const latest = history.findLast(e => e.at <= to && e.data.stage && view.jobs.has(e.task));
  const ticks = Array.from({length:7},(_,j) =>
    `<code>${j === 6 && paused === null ? "Now" : when(from+span*j/6).slice(0,5)}</code>`).join("");
  const links = (items: Task[]) => items.map(t =>
    `<a href="#${t.id}">${icon(t.stage === "landed" ? "branch" : "clock",15)} ${title(t)}
    ${t.stage !== "queued" ? " · "+labels[t.stage] : ""}</a>`).join("");
  const section = (name: string, list: Task[]) => list.length ? `<div class="lane queue"><h3>${name} <code>${list.length}</code></h3>
    <div>${links(list)}</div></div>` : "";
  $("#activity").innerHTML = `${needs.length ? `<div class="needs"><h3>Needs you <code>${needs.length}</code></h3>
    ${decisions(needs)}</div>` : ""}
    <div class="lane axis"><h3>Working <code>${tracks.filter(r=>!r.end).length}</code></h3>
      <div>${ticks}</div></div>
    ${lanes(view,tracks,from,to) || "<p>No runs in this interval.</p>"}
    ${section("Queued",queue)}${section("Closed",finished)}`;
  const job = latest && view.jobs.get(latest.task);
  $("#latest").innerHTML = latest && job ?
    `<code>${when(latest.at)}</code> <a href="#${latest.task}">${title(job)} · ${labels[phase(job)]} ${icon("arrow",16)}</a>` :
    "Start a goal to see its progress.";
  $("#pause").innerHTML = icon(paused === null ? "pause" : "play");
  $("#pause").ariaLabel = paused === null ? "Pause timeline" : "Resume live timeline";
  $("#live").textContent = paused === null ? "● Live" : "Replay · "+when(to);
}

export function initTimeline() {
  $("#timeline").innerHTML = `<div class="row"><h2>All goals <span id="live"></span></h2>
    <div class="tools">${icon("filters")}<select id="tool" aria-label="Filter runs">
    <option value="">Filters</option><option value="codex">Codex</option><option value="claude">Claude Code</option>
    <option value="zipci">ZipCI</option></select>${icon("clock")}
    <select id="range" aria-label="Time range"><option value="300">Last 5 min</option>
    <option value="1800" selected>Last 30 min</option><option value="3600">Last hour</option>
    <option value="86400">Last day</option></select></div></div>
    <div id="activity"></div>
    <div id="replay"><div class="tools"><button id="pause"></button><span id="latest"></span></div>
    <div class="lane"><label for="seek">${icon("retry",16)} Replay</label>
    <div class="scrub"><div id="wave"></div><input id="seek" type="range" min="0" max="1000" value="1000"></div>
    </div></div>`;
  const tool = $<HTMLSelectElement>("#tool");
  tool.onchange = () => {
    const value = tool.value;
    if (value !== "" && value !== "claude" && value !== "codex" && value !== "zipci") return;
    filter = value;
    moreRuns = 24;
    timeline();
  };
  const range = $<HTMLSelectElement>("#range");
  range.onchange = () => { span = +range.value; paused = null; updateTimeline(); };
  $("#pause").onclick = () => { paused = paused === null ? data.now : null; updateTimeline(); };
  $("#activity").onclick = e => { if (e.target instanceof Element && e.target.id === "moreRuns") { moreRuns += 24; timeline(); } };
  const seek = $<HTMLInputElement>("#seek");
  seek.oninput = () => {
    paused = +seek.value === 1000 ? null : Number(seek.dataset.end) - span*(1-Number(seek.value)/1000);
    timeline();
  };
}

export function updateTimeline() {
  if (paused !== null) return timeline();
  $("#seek").dataset.end = String(data.now);
  $<HTMLInputElement>("#seek").value = "1000";
  $("#wave").innerHTML = waveform(overview.events, data.now-span, data.now);
  timeline();
}
