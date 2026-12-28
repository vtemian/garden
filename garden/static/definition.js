function gates(items) {
  return items.map(g => `<div class="criterion">${icon(g.kind === "human" ? "eye" : "shield")}
    <span><b>${escape(g.check)}</b><small>${escape(g.evidence)}</small></span>
    <span>${g.kind === "human" ? "Human review" : "Deterministic"}</span></div>`).join("");
}

function definitionView(t) {
  const d = t.definition;
  const question = t.stage === "clarify";
  const open = question || t.stage === "definition";
  const answer = `<div class="answer" ${question ? "" : "hidden"}>
    <input name="answer" aria-label="Your answer" maxlength="400" placeholder="Write your own answer…">
    <button value="refine" aria-label="Send answer">${icon("arrow")}</button></div>`;
  const intro = `<p class="intent">${title(t)}</p>`;
  const choices = (t.choices || []).map((s,j) => `<button class="choice" value="${j}">
    <code>${j+1}</code><span>${escape(s)}</span>${icon("arrow")}</button>`).join("");
  const clarify = `<b>${icon("code")} ${toolName(t.provider)}</b>
    <h2>${escape(t.question)}</h2>${choices}${answer}`;
  const confirm = d && !question ? `<h2>${title(t)}</h2><b>Proposed outcome</b>
    <p>${escape(d.outcome)}</p><p>Charge ${d.unit} per item plus ${d.fee} once per order, including empty orders.</p>` : "";
  const pending = `<p>${escape(t.reason || (t.stage === "working" ? "Clarifying the goal…" : labels[t.stage]))}</p>`;
  const actions = open ? `${question ? "" : `<button type="button" id="refine">Keep refining</button>
    <button class="primary" value="confirm">Confirm goal ${icon("arrow")}</button>`}` :
    closed.has(t.stage) ? '<button data-action="retry" type="button">Retry</button>' : "";
  return `<form id="definition" class="definition" data-request="${crypto.randomUUID()}">
    ${question ? intro + clarify : open ? confirm : intro + pending}
    ${open && d ? `<h3>${question ? "Proposed gates" : "Acceptance gates"} <small>${icon("lock",16)} All required</small></h3>
      ${gates(d.gates)}` : ""}
    ${!question && open ? answer : ""}
    <div class="row"><span>${closed.has(t.stage) ? "" : '<button type="button" data-action="cancel">Cancel</button>'}</span>
      <span>${actions}</span></div></form>`;
}

function bindDefinition(t) {
  const form = $("#definition");
  if (!form) return;
  const field = form.elements.answer;
  if (field) field.onkeydown = e => {
    if (e.key === "Enter") {
      e.preventDefault();
      form.requestSubmit(form.querySelector('[value="refine"]'));
    }
  };
  if ($("#refine")) $("#refine").onclick = () => {
    $(".answer").hidden = false;
    $("#refine").parentElement.hidden = true;
    field.focus();
  };
  form.onsubmit = event => {
    event.preventDefault();
    let value = event.submitter?.value;
    if (value === "confirm" && t.stage === "definition" && $(".answer").hidden) {
      send(form, {task:t.id, version:t.version, action:"confirm"});
      return;
    }
    const text = value === "refine" || !value ? field.value.trim() : t.choices[Number(value)];
    if (text) send(form, {task:t.id, version:t.version, action:"refine", text});
  };
}

function newGoal() {
  $("#intent").value = "";
  $("#create").dataset.request = crypto.randomUUID();
  chosenAgent = data.worker.providers[0] || "";
  const ready = fleet.workers.filter(w => eligible(w, chosenAgent));
  chosenWorker = ready.length === 1 ? ready[0].id : undefined;
  toggleAgents(false);
  $("#create").onsubmit = event => {
    event.preventDefault();
    const intent = $("#intent").value.trim();
    if (intent && agentAvailable()) send(event.target, {action:"define", intent, provider:chosenAgent,
      requested_builder:chosenWorker});
  };
  requestAnimationFrame(() => $("#intent").focus());
}
