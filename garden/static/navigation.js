const paths = {
  up:"M6 15L12 9L18 15", prompt:"M5 6L11 12L5 18M13 18H19",
  login:"M14 4H20V20H14M3 12H16M11 7L16 12L11 17",
  logout:"M10 4H4V20H10M9 12H21M16 7L21 12L16 17",
  copy:"M8 8H21V21H8ZM15 5V3H3V15H5",
  open:"M14 4H20V10M20 4L10 14M10 5H4V20H19V14",
  connected:"M21 12A9 9 0 1 1 3 12A9 9 0 1 1 21 12M8 12L11 15L16 9",
  folder: "M2 17V6Q2 4 4 4H9L12 7H18Q20 7 20 9M2 18L6 10H23L19 19Q18 20 16 20H4Q2 20 2 18",
  down: "M6 9L12 15L18 9",
  arrow: "M4 12H20M14 6L20 12L14 18",
  left: "M20 12H4M10 6L4 12L10 18",
  search: "M17 10a7 7 0 1 1-14 0a7 7 0 1 1 14 0M15 15L21 21",
  flow: "M2 9H8V15H2ZM16 3H22V9H16ZM16 15H22V21H16ZM8 12H12V6H16M12 12V18H16",
  sidebar: "M3 4H21V20H3ZM10 4V20",
  question: "M21 12A9 9 0 1 1 3 12A9 9 0 1 1 21 12M9 9A3 3 0 1 1 14 11Q12 12 12 14M12 17V17.1",
  edit: "M14 5L19 10M5 14L16 3L21 8L10 19L4 20Z",
  server: "M3 4H21V10H3ZM3 14H21V20H3ZM6 7H7M6 17H7",
  plus: "M5 12H19M12 5V19",
  goal: "M21 12A9 9 0 1 1 12 3M17 12A5 5 0 1 1 12 7M12 12L21 3M17 3V7H21",
  check: "M4 12L9 17L20 6",
  cross: "M6 6L18 18M6 18L18 6",
  terminal: "M3 4H21V20H3ZM7 9L10 12L7 15M13 15H17",
  branch: "M6 3V15M18 9Q18 14 12 14Q6 14 6 16M9 18A3 3 0 1 1 3 18A3 3 0 1 1 9 18M21 6A3 3 0 1 1 15 6A3 3 0 1 1 21 6",
  pulse: "M1 12H6L10 3L14 21L18 12H23",
  clock: "M21 12A9 9 0 1 1 3 12A9 9 0 1 1 21 12M12 6V12L16 14",
  pause: "M9 5V19M15 5V19",
  ban: "M21 12A9 9 0 1 1 3 12A9 9 0 1 1 21 12M6 6L18 18",
  retry: "M4 11A8 8 0 1 1 6 18M4 5V11H10",
  shield: "M12 2L21 6V12Q21 18 12 22Q3 18 3 12V6ZM8 12L11 15L16 9",
  code: "M8 6L2 12L8 18M16 6L22 12L16 18M14 4L10 20",
  play: "M6 4L20 12L6 20Z",
  eye: "M2 12Q12 -3 22 12Q12 27 2 12ZM15 12A3 3 0 1 1 9 12A3 3 0 1 1 15 12",
  lock: "M5 10H19V21H5ZM8 10V7A4 4 0 1 1 16 7V10M12 14V17",
  filters: "M2 6H5M10 6H22M2 18H14M19 18H22M10 6A2.5 2.5 0 1 1 5 6A2.5 2.5 0 1 1 10 6M19 18A2.5 2.5 0 1 1 14 18A2.5 2.5 0 1 1 19 18",
};
function icon(key, size = 18) {
  return `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${paths[key]}"/></svg>`;
}
const duration = seconds => {
  const s = Math.max(0, Math.floor(seconds));
  if (s >= 3600) return Math.floor(s/3600) + "h " + Math.floor(s/60%60) + "m";
  return (s >= 60 ? Math.floor(s/60) + "m " : "") + s%60 + "s";
};
const toolName = tool => ({codex:"Codex", claude:"Claude Code", zipci:"ZipCI"})[tool];
const closed = new Set(["landed","cancelled","failed","stale","rejected"]);

function indicator(t) {
  const label = labels[phase(t)];
  const shape = {definition:"eye", clarify:"question", waiting:"question", landed:"branch", cancelled:"ban", stale:"retry",
    rejected:"cross", failed:"cross", queued:"clock", repair:"retry", checking:"shield"}[t.stage];
  const mark = shape ? icon(shape, 16) : t.stage === "review" ? label : '<span class="spinner"></span>';
  return `<span class="indicator is-${t.stage}" title="${label}" aria-label="${label}">${mark}</span>`;
}

const folded = new Set(), expanded = new Set();
function sidebar(tasks, active) {
  const query = $("#find").value.toLowerCase().trim();
  const projects = new Map();
  for (const t of tasks.slice().reverse()) {
    const key = t.project;
    if (query && ![key, title(t), t.id, t.provider, labels[phase(t)]].join(" ").toLowerCase().includes(query)) continue;
    if (!projects.has(key)) projects.set(key, []);
    projects.get(key).push(t);
  }
  $("#count").textContent = tasks.filter(t => !closed.has(t.stage)).length;
  $("#goals").innerHTML = [...projects].map(([key, goals]) => {
    const full = expanded.has(key) || query;
    const visible = full ? goals : goals.filter((t, j) => j < 8 || t.id === active);
    return `<button data-folder="${escape(key)}" aria-expanded="${!folded.has(key)}">${icon("folder",20)}${escape(key)}</button>` +
      (folded.has(key) ? "" : visible.map(t =>
        `<a href="#${t.id}" class="${t.id === active ? "active" : ""}" title="${title(t)} · ${short(t.id)}">
          <span>${title(t)}</span>${indicator(t)}</a>`).join("") +
        (!query && goals.length > 8 ? `<button class="more" data-more="${escape(key)}">Show ${full ? "less" : "more"}</button>` : ""));
  }).join("") || (query ? "<small>No matches</small>" : "");
}
function initNavigation() {
  document.querySelectorAll("[data-icon]").forEach(node => node.insertAdjacentHTML("afterbegin", icon(node.dataset.icon, 19)));
  const redraw = () => data && sidebar(data.tasks, location.hash.slice(1));
  $("#goals").onclick = event => {
    const button = event.target.closest("button");
    if (!button) return;
    const {folder, more} = button.dataset, set = folder ? folded : expanded, key = folder || more;
    if (set.has(key)) set.delete(key); else set.add(key);
    redraw();
  };
  $("#find").oninput = redraw;
  $("#search").onclick = () => {
    const field = $("#find");
    field.hidden = !field.hidden;
    if (field.hidden) { field.value = ""; redraw(); } else field.focus();
  };
  $("#collapse").onclick = () => document.body.classList.toggle("collapsed");
}
