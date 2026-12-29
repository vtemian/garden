import type {Gate, Task} from "./history.js";
import {closed, icon, toolName} from "./navigation.js";
import {$, escape, labels, send, title} from "./ui.js";

export function gates(items: Gate[]) {
  return items.map(g => `<div class="criterion">${icon(g.kind === "human" ? "eye" : "shield")}
    <span><b>${escape(g.check)}</b><small>${escape(g.evidence)}</small></span>
    <span>${g.kind === "human" ? "Human review" : "Deterministic"}</span></div>`).join("");
}

export function definitionView(t: Task) {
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

export function bindDefinition(t: Task) {
  const form = $<HTMLFormElement>("#definition");
  const field = form.querySelector<HTMLInputElement>("[name=answer]");
  if (!field) return;
  field.onkeydown = e => {
    if (e.key === "Enter") {
      e.preventDefault();
      form.requestSubmit(form.querySelector<HTMLButtonElement>('[value="refine"]'));
    }
  };
  const refine = form.querySelector<HTMLButtonElement>("#refine");
  if (refine) refine.onclick = () => {
    $(".answer").hidden = false;
    if (refine.parentElement) refine.parentElement.hidden = true;
    field.focus();
  };
  form.onsubmit = event => {
    event.preventDefault();
    const value = event.submitter instanceof HTMLButtonElement ? event.submitter.value : undefined;
    if (value === "confirm" && t.stage === "definition" && $(".answer").hidden) {
      send(form, {task:t.id, version:t.version, action:"confirm"});
      return;
    }
    const text = value === "refine" || !value ? field.value.trim() : t.choices?.[Number(value)];
    if (text) send(form, {task:t.id, version:t.version, action:"refine", text});
  };
}
