import {showWorkerAgents} from "./agents.js";
import {duration, hardware, icon, toolName, type Icon} from "./navigation.js";
import {$, escape, fleet, message, openForm, refresh, short, type Fleet, type WorkerInfo, type WorkerScope} from "./ui.js";

export let sampled = 0;
export function invalidateFleet() { sampled = 0; }
const fingerprint = (w: WorkerScope) => w.runtime.slice(0,8) + "…" + w.runtime.slice(-8);

export function workerStatus(w: Pick<WorkerInfo, "online" | "running" | "status">) {
  if (!w.online) return "Offline";
  if (w.status === "draining") return w.running ? "Draining" : "Paused";
  return w.running ? "Working" : "Available";
}

function meter(label: string, percent: number, text: string) {
  let blocks = "";
  for (let j = 0; j < 36; j++) {
    const color = j >= Math.round(percent * .36) ? "#dce6e1" : j >= 30 ? "#b96826" : "#227653";
    blocks += `<rect x="${5*j}" width="3.5" height="12" fill="${color}"/>`;
  }
  return `<b>${label}</b><svg viewBox="0 0 180 12" preserveAspectRatio="none" aria-hidden="true">${blocks}</svg><span>${text}</span>`;
}

function storage(label: string, [used,total]: [number, number]) {
  const scale = total >= 2**40 ? 40 : 30;
  const format = (bytes: number) => (bytes / 2**scale).toFixed(scale === 40 ? 1 : 0);
  return meter(label, 100*used/total, `${format(used)} / ${format(total)} ${scale === 40 ? "TiB" : "GiB"}`);
}

export function metrics(w: Pick<WorkerInfo, "online" | "metrics">) {
  const m = w.metrics;
  if (!m || !w.online) return "<small>No live sample</small>";
  return `<div class="metrics">${storage("RAM",m.ram)}
    ${meter("CPU",m.cpu,Math.round(m.cpu)+"% · "+m.cores+" cores")}${storage("Disk",m.disk)}
    <b>Load</b><span>${m.load.map(v => v.toFixed(1)).join(" / ")}</span><span>1 / 5 / 15 min</span></div>`;
}

function identity(w: WorkerInfo) {
  return `<span class="machine">${hardware(w.arch)}<span><b>${escape(w.name)}</b>
    <small>Linux · ${w.arch.toUpperCase()}</small></span></span>`;
}
const statusMark = (w: WorkerInfo) => `<span class="badge ${workerStatus(w).toLowerCase()}">●  ${workerStatus(w)}</span>`;

export function computePage() {
  const workers = fleet.workers.map(w => `<div class="zone">
    <button class="identity" data-worker="${w.id}">${identity(w)}</button>
    <div>${statusMark(w)}<small>Slots  ${w.running}/${w.slots}</small></div>
    ${metrics(w)}${controls(w, true)}</div>`);
  const envs = fleet.environments.map(e => {
    const w = fleet.workers.find(worker => worker.id === e.worker);
    if (!w) return "";
    return `<div class="env"><div><b>${escape(e.project)} · ${short(e.id)}</b>
      <small title="${escape(e.base)}">${icon("branch",14)} ${escape(e.branch)}</small></div>
      <span>${toolName(e.agent)}</span><span>${hardware(w.arch)} ${escape(w.name)}</span>
      <span>${e.services.map(escape).join(" · ") || "—"}</span><small>${duration(fleet.now-e.started)}</small></div>`;
  });
  return `<div class="compute">
    <div class="row"><h1>Compute</h1><button id="pair" class="primary">${icon("plus")} Connect worker</button></div>
    <div class="zone headings"><span>Zone</span><span>Status</span><span>System metrics</span></div>
    ${workers.join("") || "<p>No workers connected.</p>"}
    <h2>Managed environments</h2>
    <div class="env headings"><span>Environment</span><span>Agent</span><span>Zone</span><span>Services</span><span>Uptime</span></div>
    ${envs.join("") || "<p>No active environments.</p>"}</div>`;
}

export async function sampleFleet() {
  if (Date.now() - sampled < 4500) return;
  const response = await fetch("/api/compute", {signal:AbortSignal.timeout(8000)});
  if (!response.ok) throw Error("Fleet unavailable");
  const sample: Fleet = await response.json();
  Object.assign(fleet, sample);
  sampled = Date.now();
  if ($<HTMLDialogElement>("#worker").open) workerPanel();
  $("#zones").textContent = fleet.workers.filter(w => w.online).length + " online";
}

type Management = "drain" | "resume" | "revoke";
interface Registration {
  code: string;
  spec: WorkerScope;
}
type Change =
  | {action:Management; worker:string; request:string}
  | (Registration & {action:"register"; name:string; request:string});
type Lookup = {action:"lookup"; code:string};

async function manageWorker(body: Lookup): Promise<WorkerScope>;
async function manageWorker(body: Change): Promise<{worker:string}>;
async function manageWorker(body: Change | Lookup): Promise<WorkerScope | {worker:string}> {
  const response = await fetch("/api/fleet", {method:"POST", signal:AbortSignal.timeout(10000),
    headers:{"Content-Type":"application/json","X-Garden":"operator"}, body:JSON.stringify(body)});
  if (!response.ok) {
    const result: {error:string} = await response.json();
    throw Error(result.error);
  }
  return response.json();
}

const normalizeCode = (value: string) => value.toUpperCase().replace(/[\s–-]/g, "");
export function initEnrollment() {
  const dialog = $<HTMLDialogElement>("#enroll"), form = $<HTMLFormElement>("#enroll form");
  const code = $<HTMLInputElement>("#code");
  const button = $<HTMLButtonElement>("#register"), alert = $("#enroll .fail");
  let lookup = 0, ready: Registration | null = null;
  function clear() {
    lookup++;
    ready = null;
    $("#scope").innerHTML = alert.textContent = "";
    button.disabled = true;
  }
  $("#work").addEventListener("click", event => {
    if (event.target instanceof Element && event.target.closest("#pair")) {
      form.reset();
      clear();
      openForm("#enroll");
    }
  });
  code.oninput = async () => {
    clear();
    const version = lookup, key = normalizeCode(code.value);
    if (!/^[A-F0-9]{8}$/.test(key)) return;
    try {
      const spec = await manageWorker({action:"lookup", code:key});
      if (version !== lookup) return;
      $("#scope").innerHTML = `<div class="machine">${hardware(spec.arch)}
        <div><b>Linux · ${spec.arch.toUpperCase()}</b><br>${spec.tools.map(toolName).join(", ")} ·
        ${spec.slots} slot${spec.slots === 1 ? "" : "s"}</div></div>
        <div class="row"><span>${icon("shield",16)} Runtime</span>
        <code title="${spec.runtime}">${fingerprint(spec)}</code></div>`;
      ready = {code:key, spec};
      button.disabled = false;
    } catch (error) {
      if (version === lookup) alert.textContent = message(error);
    }
  };
  form.onsubmit = async event => {
    event.preventDefault();
    if (!ready || !form.dataset.request || button.disabled || normalizeCode(code.value) !== ready.code) return;
    const version = lookup;
    button.disabled = true;
    try {
      await manageWorker({...ready, action:"register", name:$<HTMLInputElement>("#workerName").value, request:form.dataset.request});
      if (version === lookup) dialog.close();
      sampled = 0;
      refresh();
    } catch (error) {
      if (version === lookup) {
        alert.textContent = message(error);
        button.disabled = false;
      }
    }
  };
}

export function controls(w: Pick<WorkerInfo, "status" | "name" | "id">, compact: boolean) {
  const drain = w.status !== "draining";
  const button = (action: Management, symbol: Icon, label: string) =>
    `<button data-manage="${action}" data-id="${w.id}" title="${label}" aria-label="${label} ${escape(w.name)}">
      ${icon(symbol)}${compact ? "" : " " + label}</button>`;
  return `<div class="manage">${drain ? button("drain","pause","Pause worker") : button("resume","play","Resume worker")}
    ${button("revoke","ban","Disconnect")}</div>`;
}

export function workerPanel() {
  const dialog = $<HTMLDialogElement>("#worker"), w = fleet.workers.find(item => item.id === dialog.dataset.id);
  if (!w) return dialog.close();
  const envs = fleet.environments.filter(e => e.worker === w.id);
  $("#workerInfo").innerHTML = `<div class="row">${identity(w)}${statusMark(w)}</div>
    <p>${w.running} of ${w.slots} slots in use</p>
    <h3>System metrics <small>${w.online ? "Live" : "Offline"}</small></h3>
    ${metrics(w)}`;
  showWorkerAgents(w);
  $("#workerEnvs").innerHTML = `<h3>Managed environments</h3>
    ${envs.map(e => `<div class="row gate"><b>${escape(e.project)} · ${short(e.id)}</b>${toolName(e.agent)}</div>`).join("") || "<p>No active environments.</p>"}
    <div class="row gate"><span>${icon("shield")} Runtime</span><code title="${w.runtime}">${fingerprint(w)}</code></div>`;
  $("#workerControls").innerHTML = controls(w, false) + (w.status === "draining"
    ? "<p>Resume to accept new work.</p>" : "<p>Current work will finish before the pause.</p>");
}

export function initControls() {
  const dialog = $<HTMLDialogElement>("#worker");
  let pending = false;
  document.addEventListener("click", async event => {
    if (!(event.target instanceof Element)) return;
    const row = event.target.closest<HTMLElement>("[data-worker]");
    if (row?.dataset.worker) {
      dialog.dataset.id = row.dataset.worker;
      workerPanel();
      dialog.showModal();
      return;
    }
    const button = event.target.closest<HTMLElement>("[data-manage]");
    if (!button || pending) return;
    const {id, manage} = button.dataset, worker = fleet.workers.find(w => w.id === id);
    if (!worker || !id || (manage !== "revoke" && manage !== "drain" && manage !== "resume")) return;
    if (manage === "revoke" &&
        !confirm(`Disconnect ${worker.name}? Running work will be interrupted and the worker must pair again.`)) return;
    pending = true;
    try {
      await manageWorker({action:manage, worker:id, request:crypto.randomUUID()});
    } catch (error) {
      alert(message(error));
    } finally {
      pending = false;
      sampled = 0;
      refresh();
    }
  });
  window.addEventListener("hashchange", () => dialog.close());
}
