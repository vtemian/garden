import {initAgents, newGoal, updateAgents} from "./agents.js";
import {computePage, initControls, initEnrollment, invalidateFleet, sampled, sampleFleet, workerPanel} from "./compute.js";
import {bindDefinition, definitionView} from "./definition.js";
import {detail, selectTab} from "./goal.js";
import {HistoryFeed, replay, type Task} from "./history.js";
import {closed, duration, icon, initNavigation, sidebar} from "./navigation.js";
import {initTimeline, updateTimeline} from "./timeline.js";
import {$, commands, data, escape, openForm, overview, registerRefresh, send, short, title, type Decision} from "./ui.js";

let current: Task | undefined;
let decision: {action:Decision; version:number; task:string; proof?:string} | undefined;
let lastRender: string | number | undefined;
let focusFeed: HistoryFeed | undefined, refreshing = false;

document.querySelectorAll<HTMLButtonElement>(".close").forEach(button => {
  button.onclick = () => button.closest("dialog")?.close();
});

const create = $<HTMLButtonElement>("#new");
create.onclick = () => { location.hash = "new"; };
const form = $<HTMLFormElement>("#decision form");
const response = $<HTMLTextAreaElement>("#response textarea");
form.onsubmit = event => {
  event.preventDefault();
  if (decision) send(form, {...decision, text:response.value});
};

function isDecision(action: string | undefined): action is Decision {
  return !!action && Object.hasOwn(commands, action);
}

$("#work").onclick = event => {
  if (!(event.target instanceof Element) || !current) return;
  const tab = event.target.closest<HTMLElement>("[data-tab]")?.dataset.tab;
  if (tab) {
    selectTab(tab);
    $("#work").innerHTML = detail(current, data.events);
    return;
  }
  const action = event.target.closest("button")?.dataset.action;
  if (!isDecision(action)) return;
  const t = current;
  decision = {action, version:t.version, task:t.id, proof:t.proof?.id};
  $("#decision-title").textContent = commands[action] + " this goal?";
  $("#context").textContent = action === "approve" ? `${t.goal.gates?.find(g => g.kind === "human")?.evidence || ""} Fast-forward main to verified commit ${t.candidate}.` :
    action === "answer" ? t.question ?? "" : t.goal.intent || title(t);
  $("#response").hidden = ["approve", "retry"].includes(action);
  response.required = action === "answer";
  response.value = "";
  $("#confirm").textContent = commands[action];
  openForm("#decision");
};

function render() {
  $("#connection").textContent = data.online ? "●  Connected" : "○  Scheduler offline";
  create.disabled = !data.online;
  $("#build").textContent = "Private staging · " + short(data.revision);
  const compute = location.hash === "#compute";
  const creating = location.hash === "#new";
  const all = !creating && !current && !compute;
  $("#newGoal").hidden = !creating;
  create.classList.toggle("active", creating);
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
  if (compute) {
    $("#crumb").innerHTML = "All projects";
    $("#branch").textContent = $("#zones").textContent;
    if (lastRender !== sampled) {
      sidebar(data.tasks);
      $("#work").innerHTML = computePage();
      lastRender = sampled;
    }
    return;
  }
  if (!current) {
    if (lastRender !== "all-"+overview.cursor) sidebar(data.tasks);
    lastRender = "all-"+overview.cursor;
    updateTimeline();
    return;
  }
  $("#crumb").innerHTML =
    `<a href="#all" aria-label="All goals">${icon("left")}</a> ${escape(current.project)} / <b>${current.goal.draft ? "Define goal" : title(current)}</b>`;
  $("#branch").textContent = duration((closed.has(current.stage) ? current.updated : data.now) - current.created);
  const key = current.id + "/" + current.version;
  if (key === lastRender) return;
  lastRender = key;
  sidebar(data.tasks, current.id);
  $("#work").innerHTML = current.goal.draft ? definitionView(current) : detail(current, data.events);
  if (current.goal.draft) bindDefinition(current);
}

async function refresh() {
  if (refreshing) return;
  refreshing = true;
  const route = location.hash.slice(1);
  try {
    const page = await overview.poll();
    await sampleFleet();
    const view = replay(overview.events);
    const id = view.jobs.get(route)?.id;
    if (id !== focusFeed?.goal) focusFeed = id ? new HistoryFeed(id) : undefined;
    if (focusFeed && focusFeed.cursor !== overview.cursor) await focusFeed.poll();
    if (location.hash.slice(1) !== route) return;
    const events = focusFeed?.events || [];
    current = id ? replay(events).jobs.get(id) : undefined;
    Object.assign(data, page, view, {events});
    render();
  } catch (error) {
    create.disabled = true;
    $("#connection").textContent = "Reconnecting…";
    console.error(error);
  } finally {
    refreshing = false;
    if (location.hash.slice(1) !== route) refresh();
  }
}

create.disabled = true;
registerRefresh(refresh);
initNavigation();
initEnrollment();
initAgents(invalidateFleet, workerPanel);
initControls();
initTimeline();
window.onhashchange = refresh;
setInterval(refresh, 1500);
refresh();
