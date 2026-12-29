export type Provider = "codex" | "claude";
export type Tool = Provider | "zipci";
export type Stage = "definition" | "clarify" | "working" | "repair" | "waiting" | "review"
  | "queued" | "checking" | "landing" | "landed" | "stale" | "failed" | "rejected" | "cancelled";

export interface Gate {
  kind: "human" | "deterministic";
  check: string;
  evidence: string;
}

export interface Proof {
  id: string;
  adapter: string;
  results: Record<string, boolean | null>;
  passed: boolean;
}

interface Proposal {
  outcome?: string;
  unit?: number;
  fee?: number;
  gates: Gate[];
}

interface Goal {
  draft?: boolean;
  intent?: string;
  unit?: number;
  fee?: number;
  note?: string;
  gates?: Gate[];
}

export interface Task {
  id: string;
  created: number;
  updated: number;
  version: number;
  stage: Stage;
  project: string;
  provider: Provider;
  goal: Goal;
  attempts: number;
  repairs: number;
  after?: string | null;
  base?: string | null;
  profile?: string;
  diff?: string;
  candidate?: string | null;
  proof?: Proof | null;
  operation?: "build" | "verify" | null;
  worker?: string | null;
  worker_name?: string;
  expires?: number;
  definition?: Proposal | null;
  choices?: string[];
  reason?: string;
  question?: string;
  answer?: string;
  log?: string;
  runtime?: string;
  landed?: string;
  usage?: {outcome: string; cost: number | null; tokens?: number};
}

export interface JournalEntry {
  task: string;
  seq: number;
  at: number;
  kind: string;
  actor: string;
  data: Partial<Task>;
}

export interface Run {
  task: string;
  start: number;
  tool: Tool;
  zone?: string | null;
  worker?: string;
  expires?: number;
  end?: number;
  result?: Stage;
}

export interface Page {
  cursor: number;
  events: JournalEntry[];
  more: boolean;
  reset: boolean;
  now: number;
  revision: string;
  online: boolean;
  worker: {providers: Provider[]};
  budget: {turns: number; repairs: number; seconds: number};
}

// A selected goal has its own cursor, including events omitted from the overview.
export class HistoryFeed {
  cursor = 0;
  readonly events: JournalEntry[] = [];

  constructor(readonly goal = "") {}

  async poll() {
    let page: Page;
    do {
      const query = new URLSearchParams({since: String(this.cursor)});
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

function initial(id: string, created: number, patch: Partial<Task>): Task {
  const {stage, provider, goal, project} = patch;
  if (!stage || !provider || !goal || !project) throw Error("Missing initial goal event");
  return {id, created, stage, provider, goal, project, attempts:0, repairs:0, updated:created, version:0};
}

export function replay(events: JournalEntry[], until = Infinity) {
  const jobs = new Map<string, Task>(), runs: Run[] = [], active = new Map<string, Run>();
  for (const {task, seq, at, data: patch} of events) {
    if (at > until) continue;
    const job = jobs.get(task) ?? initial(task, at, patch);
    const previous = active.get(task);
    if (patch.stage && previous) {
      previous.end = at;
      previous.result = patch.stage;
      active.delete(task);
    }
    Object.assign(job, patch, {version: seq, updated: at});
    jobs.set(task, job);
    if (patch.stage === "working") {
      const run: Run = {task, start: at, tool: patch.operation === "verify" ? "zipci" : job.provider,
        worker: patch.worker_name, zone: patch.worker, expires: patch.expires};
      active.set(task, run);
      runs.push(run);
    } else if (patch.expires && previous && !patch.stage) {
      previous.expires = patch.expires;
    }
  }
  return {tasks: [...jobs.values()], jobs, runs};
}

export type Snapshot = ReturnType<typeof replay>;
export const phase = (t: Pick<Task, "stage" | "operation">) =>
  t.stage === "working" && t.operation === "verify" ? "checking" : t.stage;
export const outcome = (proof: Pick<Proof, "results" | "passed">) =>
  proof.results.ZipCI === null ? "Pending" : proof.passed ? "Passed" : "Failed";
