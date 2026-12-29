import {HistoryFeed, replay, type Page, type Provider, type Stage, type Task, type Tool} from "./history.js";

export interface WorkerScope {
  arch: "arm64" | "amd64";
  tools: Tool[];
  role: "build" | "verify";
  slots: number;
  runtime: string;
}

export interface WorkerInfo extends WorkerScope {
  id: string;
  name: string;
  status: "active" | "draining";
  online: boolean;
  ready: Tool[];
  signins: boolean;
  running: number;
  verifier?: string;
  metrics?: {
    cpu: number;
    cores: number;
    ram: [number, number];
    disk: [number, number];
    load: number[];
  } | null;
}

export interface Fleet {
  now: number;
  workers: WorkerInfo[];
  environments: {
    worker: string;
    project: string;
    id: string;
    branch: string;
    base: string;
    agent: Provider;
    services: string[];
    started: number;
  }[];
}

export const overview = new HistoryFeed();
export const data = Object.assign<Page, ReturnType<typeof replay>>({
  now: 0, events: [], cursor: 0, reset: false, more: false, online: false, revision: "",
  budget: {turns: 0, repairs: 0, seconds: 0}, worker: {providers: []}
}, replay([]));
export const fleet: Fleet = {now: 0, workers: [], environments: []};

// Bootstrap registers the route-aware poller once all handlers are installed.
export let refresh: () => void = () => {};
export function registerRefresh(callback: () => void) {
  refresh = callback;
}

export function $<T extends HTMLElement = HTMLElement>(selector: string): T {
  const match = document.querySelector<T>(selector);
  if (!match) throw Error("Missing console element " + selector);
  return match;
}

export const message = (error: unknown) => error instanceof Error ? error.message : "Request failed";
export const escape = (text: unknown) => String(text ?? "").replace(/[&<>"']/g, char =>
  ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"} as Record<string, string>)[char]);
export const short = (sha?: string | null) => sha?.slice(0, 8) || "—";
export const when = (t: number) => new Date(t * 1000).toLocaleTimeString([], {hour12: false});
export const title = (t: Pick<Task, "goal">) => t.goal.intent ? escape(t.goal.intent) : `${t.goal.unit} per item + ${t.goal.fee} fee`;
export const labels: Record<Stage, string> = {definition:"Confirm goal", clarify:"Question", working: "Building", repair: "Repair", waiting: "Question", review: "Review",
  queued: "Queued", checking: "Verifying", landed: "Landed", landing: "Landing", stale: "Outdated",
  failed: "Failed", rejected: "Rejected", cancelled: "Cancelled"};
export const commands = {approve: "Approve & land", reject: "Reject", retry: "Retry", answer: "Answer", cancel: "Cancel"};

export type Decision = keyof typeof commands;
export type GoalCommand =
  | {action:"define"; intent:string; provider:Provider; requested_builder:string}
  | {action:"refine"; task:string; version:number; text:string}
  | {action:"confirm"; task:string; version:number}
  | {action:Decision; task:string; version:number; proof?:string; text:string};

let busy = false;
export async function send(form: HTMLFormElement, body: GoalCommand) {
  if (busy) return;
  busy = true;
  const dialog = form.closest("dialog");
  try {
    const response = await fetch("/api/command", {method:"POST",
      headers: {"Content-Type":"application/json","X-Garden":"operator"},
      body: JSON.stringify({...body, request: form.dataset.request})});
    const result = await response.json();
    if (response.status === 503) throw Error(result.error);
    if (!response.ok) {
      dialog?.close();
      throw Error(result.error);
    }
    dialog?.close();
    form.reset();
    location.hash = result.task;
    refresh();
  } catch (error) {
    if (dialog?.open) {
      const alert = dialog.querySelector("[role=alert]");
      if (alert) alert.textContent = "No confirmation received. Submit again to retry the same request.";
      return;
    }
    $("#error").textContent = message(error);
    $("#error").hidden = false;
    setTimeout(() => $("#error").hidden = true, 6000);
  } finally { busy = false; }
}

export function openForm(id: "#enroll" | "#decision") {
  $(id + " [role=alert]").textContent = "";
  $(id + " form").dataset.request = crypto.randomUUID();
  $<HTMLDialogElement>(id).showModal();
}
