// The journal is authoritative. A selection has its own cursor, including
// log and proof events that are deliberately absent from the overview.
class HistoryFeed {
  constructor(goal = "") {
    this.goal = goal;
    this.cursor = 0;
    this.events = [];
  }

  async poll() {
    let page;
    do {
      const query = new URLSearchParams({since: this.cursor});
      if (this.goal) query.set("goal", this.goal);
      const response = await fetch("/api/changes?" + query, {signal: AbortSignal.timeout(10000)});
      if (!response.ok) throw Error("Journal unavailable");
      page = await response.json();
      if (page.reset) this.events.length = 0;
      this.events.push(...page.events);
      this.cursor = page.cursor;
    } while (page.more);
    return page;
  }
}

function replay(events, until = Infinity) {
  const jobs = new Map(), runs = [], active = new Map();
  for (const {task, seq, at, data: patch} of events) {
    if (at > until) continue;
    const job = jobs.get(task) || {id: task, created: at};
    if (patch.stage && active.has(task)) {
      const run = active.get(task);
      run.end = at;
      run.result = patch.stage;
      active.delete(task);
    }
    Object.assign(job, patch, {version: seq, updated: at});
    jobs.set(task, job);
    if (patch.stage === "working") {
      const run = {task, start: at, tool: patch.operation === "verify" ? "zipci" : job.provider,
        worker: patch.worker_name, zone: patch.worker, expires: patch.expires};
      active.set(task, run);
      runs.push(run);
    } else if (patch.expires && active.has(task)) {
      active.get(task).expires = patch.expires;
    }
  }
  return {tasks: [...jobs.values()], jobs, runs};
}

const phase = t => t.stage === "working" && t.operation === "verify" ? "checking" : t.stage;
const outcome = proof => proof.results.ZipCI === null ? "Pending" : proof.passed ? "Passed" : "Failed";

if (typeof module !== "undefined") module.exports = {replay, phase, outcome, HistoryFeed};
