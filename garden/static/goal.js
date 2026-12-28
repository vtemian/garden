let activeTab, lastGoal;
function routePosition(t) {
  const phaseIndex = {queued:0, repair:1, waiting:1, working:1, checking:2, review:3, rejected:3, landing:4, landed:5};
  return phaseIndex[phase(t)] ?? (t.proof ? 2 : t.attempts ? 1 : 0);
}

function routeMap(t, events) {
  const position = routePosition(t);
  const boundary = events.findLastIndex(e => ["start","define","confirm","retry"].includes(e.kind));
  const recent = events.slice(Math.max(0, boundary));
  function zone(operation) {
    const run = recent.findLast(e => e.kind === "claimed" && e.data.operation === operation);
    if (!run) return "";
    const w = fleet.workers.find(item => item.id === run.data.worker || item.verifier === run.data.worker);
    return (w ? hardware(w.arch)+" " : "") + escape(run.data.worker_name);
  }
  const stages = [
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

function goalView(t, events, parent, actions, log, execution) {
  if (lastGoal !== t.id) {
    activeTab = t.candidate ? "Changes" : "Activity";
    lastGoal = t.id;
  }
  const proof = t.proof;
  const checks = Object.entries(proof?.results || {});
  const logs = events.filter(e => e.data.log).map(e => when(e.at)+"  "+e.data.log).join("\n");
  const diff = (t.diff || "").split("\n").slice(5);
  const tabs = {Changes:t.diff ? 1 : 0, Checks:checks.length, Activity:events.length, Logs:""};
  const detail = {
    Activity: `${execution}${graph(t)}<ul>${log}</ul>`,
    Logs: `<pre>${escape(logs || "No output yet.")}</pre>`,
    Checks: evidence(t) + (t.goal.gates ? gates(t.goal.gates) : ""),
    Changes: !t.diff ? "<p>Waiting for a committed change.</p>" :
      `<details open><summary>price.py</summary><pre class="diff">${diff.map(line =>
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
