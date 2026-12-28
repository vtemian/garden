let chosenAgent = "", authFlow, syncing;
const agentAvailable = () => data.online && data.worker.providers.includes(chosenAgent) && !authFlow;

function agentRows(worker, manage = false) {
  return ["codex","claude"].filter(p => worker.tools.includes(p)).map(p => {
    const signed = worker.online && worker.ready.includes(p);
    const selected = !manage && signed && p === chosenAgent && agentAvailable();
    const waiting = syncing?.worker === worker.id && syncing.provider === p;
    const action = signed ? (manage ? "logout" : "choose") : "login";
    const enabled = !waiting && worker.online && (action === "choose"
      ? worker.status === "active" && data.worker.providers.includes(p) : worker.signins);
    const label = !worker.online ? "Offline" : waiting ? "Checking…" : signed
      ? (manage ? "Sign out" : worker.status === "active" ? "" : "Paused") : worker.signins ? "Sign in" : "Unavailable";
    return `<button type="button" class="agent-row ${selected?"selected":""}" data-agent="${p}"
      data-zone="${worker.id}" data-operation="${action}" ${enabled?"":"disabled"}>
      ${agentIcon(p)}<span>${toolName(p)}${signed && !waiting ?
        `<span class="agent-connected">${icon("connected",15)} Signed in</span>` : ""}</span>
      ${selected ? icon("check",20) : label ? `<span class="agent-action">${label}
        ${enabled && action !== "choose" ? icon(action,16) : ""}</span>` : ""}</button>`;
  }).join("");
}

function picker() {
  const workers = fleet.workers.filter(w => w.role === "build");
  return workers.map(w => `<div class="agent-heading">Agents ${workerMark(w)}</div>${agentRows(w)}`).join("") ||
    '<div class="agent-heading">No builders connected</div>';
}

function updateAgents() {
  if (syncing) {
    const w = fleet.workers.find(item => item.id === syncing.worker);
    const ready = w?.ready.includes(syncing.provider);
    if (!w || (ready === syncing.signed && (!ready || data.worker.providers.includes(syncing.provider))) ||
        Date.now() >= syncing.until) syncing = null;
  }
  const menu = $("#agentMenu"), trigger = $("#provider");
  trigger.setAttribute("aria-expanded", String(!menu.hidden));
  const selected = chosenAgent && (data.worker.providers.includes(chosenAgent) || syncing?.provider === chosenAgent);
  trigger.innerHTML = icon(selected && chosenAgent === "claude" ? "prompt" : "code") +
    (selected ? toolName(chosenAgent) : "Choose agent") + icon(menu.hidden ? "down" : "up",15);
  $("#defineGoal").disabled = !agentAvailable() || syncing?.provider === chosenAgent;
  if (!menu.hidden && !authFlow) {
    const html = picker();
    if (menu.dataset.view !== html) {
      menu.innerHTML = html;
      menu.dataset.view = html;
    }
  }
}

function toggleAgents(open) {
  const menu = $("#agentMenu");
  menu.hidden = !open;
  if (!open) authFlow?.close();
  updateAgents();
  if (open) menu.scrollIntoView({block:"nearest"});
}

function startAgent(target, w, provider, operation) {
  if (authFlow) return;
  const login = operation === "login";
  delete target.dataset.view;
  authFlow = new SignIn(target, w, provider, operation, success => {
    authFlow = null;
    if (success) {
      syncing = {worker:w.id, provider, signed:login, until:Date.now()+30000};
      if (login) chosenAgent = provider;
      sampled = 0;
      refresh();
    }
    updateAgents();
  });
  authFlow.show("starting");
  authFlow.request(operation);
  target.scrollIntoView({block:"nearest"});
}

function initAgents() {
  const menu = $("#agentMenu");
  $("#provider").onclick = () => toggleAgents(menu.hidden);
  menu.onclick = event => {
    const row = event.target.closest("[data-agent]");
    if (!row || row.disabled) return;
    const {agent, operation, zone} = row.dataset;
    const w = fleet.workers.find(item => item.id === zone);
    if (!w) return;
    if (operation === "choose") {
      chosenAgent = agent;
      toggleAgents(false);
      $("#intent").focus();
    } else startAgent(menu, w, agent, operation);
  };
  document.addEventListener("click", event => {
    if (!menu.hidden && !event.target.closest("#provider") && !event.composedPath().includes(menu)) toggleAgents(false);
  });
  document.addEventListener("keydown", event => {
    if (event.key === "Escape" && !menu.hidden) {
      toggleAgents(false);
      $("#provider").focus();
    }
  });
  window.addEventListener("hashchange", () => { if (!menu.hidden) toggleAgents(false); });
  window.addEventListener("pagehide", () => authFlow?.close());
}
