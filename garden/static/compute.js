let fleet = {workers: [], environments: []}, sampled = 0;
const fingerprint = w => w.runtime.slice(0,8) + "…" + w.runtime.slice(-8);
const hardware = arch => arch === "arm64" ?
  '<svg width="40" height="40" viewBox="0 0 40 40"><path d="M2 17L10 7Q11 6 13 6H29Q31 6 32 7L38 17" fill="#D3DDD9" stroke="#264C43" stroke-width="1.8" stroke-linejoin="round"/><rect x="1" y="16" width="38" height="15" rx="3" fill="#264C43"/><path stroke="#D8E6E0" stroke-width="1.4" d="M5 20v7 M8 20v7 M11 20v7 M14 20v7 M17 20v7 M20 20v7 M23 20v7"/><circle cx="33" cy="24" r="1.5" fill="#D3E5D7"/></svg>' :
  '<svg width="40" height="40" viewBox="0 0 40 40"><rect x="2" y="6" width="36" height="12" rx="1.5" fill="#394858"/><path stroke="#F3F6F7" stroke-width="2" d="M5 12h3 M10 12h3"/><path stroke="#B6C5CB" stroke-width="1.5" d="M22 9v6 M25 9v6 M28 9v6 M31 9v6 M34 9v6"/><rect x="2" y="21" width="36" height="12" rx="1.5" fill="#394858"/><path stroke="#F3F6F7" stroke-width="2" d="M5 27h3 M10 27h3"/><path stroke="#B6C5CB" stroke-width="1.5" d="M22 24v6 M25 24v6 M28 24v6 M31 24v6 M34 24v6"/></svg>';

function workerStatus(w) {
  if (!w.online) return "Offline";
  if (w.status === "draining") return w.running ? "Draining" : "Paused";
  return w.running ? "Working" : "Available";
}

function meter(label, percent, text) {
  let blocks = "";
  for (let j = 0; j < 36; j++) {
    const color = j >= Math.round(percent * .36) ? "#dce6e1" : j >= 30 ? "#b96826" : "#227653";
    blocks += `<rect x="${5*j}" width="3.5" height="12" fill="${color}"/>`;
  }
  return `<b>${label}</b><svg viewBox="0 0 180 12" aria-hidden="true">${blocks}</svg><span>${text}</span>`;
}

function storage(label, [used,total]) {
  const scale = total >= 2**40 ? 40 : 30;
  const format = bytes => (bytes / 2**scale).toFixed(scale === 40 ? 1 : 0);
  return meter(label, 100*used/total, `${format(used)} / ${format(total)} ${scale === 40 ? "TiB" : "GiB"}`);
}

function metrics(w) {
  const m = w.metrics;
  if (!m || !w.online) return "<small>No live sample</small>";
  return `<div class="metrics">${storage("RAM",m.ram)}
    ${meter("CPU",m.cpu,Math.round(m.cpu)+"% · "+m.cores+" cores")}${storage("Disk",m.disk)}
    <b>Load</b><span>${m.load.map(v => v.toFixed(1)).join(" / ")}</span><span>1 / 5 / 15 min</span></div>`;
}

function identity(w) {
  return `<span class="machine">${hardware(w.arch)}<span><b>${escape(w.name)}</b>
    <small>Linux · ${w.arch.toUpperCase()}</small></span></span>`;
}
const statusMark = w => `<span class="badge ${workerStatus(w).toLowerCase()}">●  ${workerStatus(w)}</span>`;

function computePage() {
  const workers = fleet.workers.map(w => `<div class="zone">
    <button class="identity" data-worker="${w.id}">${identity(w)}</button>
    <div>${statusMark(w)}<small>Slots  ${w.running}/${w.slots}</small></div>
    ${metrics(w)}</div>`);
  const envs = fleet.environments.map(e => {
    const w = fleet.workers.find(worker => worker.id === e.worker);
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

async function sampleFleet() {
  if (Date.now() - sampled < 4500) return;
  const response = await fetch("/api/compute", {signal:AbortSignal.timeout(8000)});
  if (!response.ok) throw Error("Fleet unavailable");
  fleet = await response.json();
  sampled = Date.now();
  $("#zones").textContent = fleet.workers.filter(w => w.online).length + " online";
}

async function manageWorker(body) {
  const response = await fetch("/api/fleet", {method:"POST", signal:AbortSignal.timeout(10000),
    headers:{"Content-Type":"application/json","X-Garden":"operator"}, body:JSON.stringify(body)});
  const result = await response.json();
  if (!response.ok) throw Error(result.error);
  return result;
}

const normalizeCode = value => value.toUpperCase().replace(/[\s–-]/g, "");
function initEnrollment() {
  const dialog = $("#enroll"), form = $("#enroll form"), code = $("#code");
  const button = $("#register"), alert = $("#enroll .fail");
  let lookup = 0, ready;
  function clear() {
    lookup++;
    ready = null;
    $("#scope").innerHTML = alert.textContent = "";
    button.disabled = true;
  }
  $("#work").addEventListener("click", event => {
    if (event.target.closest("#pair")) {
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
      if (version === lookup) alert.textContent = error.message;
    }
  };
  form.onsubmit = async event => {
    event.preventDefault();
    if (!ready || button.disabled || normalizeCode(code.value) !== ready.code) return;
    const version = lookup;
    button.disabled = true;
    try {
      await manageWorker({...ready, action:"register", name:$("#workerName").value, request:form.dataset.request});
      if (version === lookup) dialog.close();
      sampled = 0;
      refresh();
    } catch (error) {
      if (version === lookup) {
        alert.textContent = error.message;
        button.disabled = false;
      }
    }
  };
}
