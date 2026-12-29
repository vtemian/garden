import type {Provider} from "./history.js";
import {hardware, icon, toolName} from "./navigation.js";
import {escape, type WorkerInfo} from "./ui.js";

interface Attempt {
  worker: string;
  provider: Provider;
  token: string;
}
interface Challenge {
  url: string;
  code?: string;
}
export type SignOperation = "login" | "logout";
type SignAction = SignOperation | "poll" | "respond" | "cancel";
type Display = {state:"starting" | "checking"} | ({state:"waiting"} & Challenge) | {state:"error"; message:string};
type Reply = Display | {state:"success"} | {state:"failed"} | {state:"busy"} | {state:"cancelled"};

// An attempt exists only in this tab. The browser never receives an access token.
export const agentIcon = (provider: Provider) => `<span class="agent-mark ${provider}">${icon(provider === "codex" ? "code" : "prompt",20)}</span>`;
export const workerMark = (w: WorkerInfo) => `<span class="agent-worker">${hardware(w.arch)} ${escape(w.name)}</span>`;

export function loginPrompt(provider: Provider, worker: Pick<WorkerInfo, "name">, result: Challenge) {
  const codex = provider === "codex";
  const valid = codex ? result.url === "https://auth.openai.com/codex/device" &&
    /^[A-Z0-9]{4,6}-[A-Z0-9]{4,6}$/.test(result.code ?? "") :
    /^https:\/\/claude\.ai\/oauth\/authorize\?[a-zA-Z0-9._~%&=+/-]{10,3072}$/.test(result.url);
  if (!valid) throw Error("Unexpected sign-in page");
  const button = `<a class="provider-link" target="_blank" rel="noopener noreferrer"
    href="${escape(result.url)}">Open ${codex ? "OpenAI" : "Claude Code"} sign-in ${icon("open",16)}</a>`;
  if (codex) return `<span>${icon("lock",16)} Use this code only on the OpenAI sign-in page.</span>
    <div class="agent-code"><code>${escape(result.code)}</code>
      <button type="button" data-copy>${icon("copy",16)} Copy</button></div>${button}`;
  return `<span>${icon("lock",16)} Sign in with Anthropic in a new tab.</span>${button}
    <div class="agent-terminal">
      <div>${icon("prompt",16)} Claude Code <span>● ${escape(worker.name)}</span></div>
      <label>Paste code here if prompted:
        <input type="password" maxlength="1024" autocomplete="off" spellcheck="false"
          aria-label="Claude Code one-time response. Paste or type and press Enter."></label>
    </div>`;
}

export async function signRequest(attempt: Attempt, action: SignAction, code?: string): Promise<Reply> {
  const response = await fetch("/api/signin", {method:"POST", cache:"no-store",
    headers:{"Content-Type":"application/json","X-Garden":"operator"},
    body:JSON.stringify({...attempt, action, code}), keepalive:action === "cancel",
    signal:AbortSignal.timeout(6000)});
  if (!response.ok) {
    const result: {error:string} = await response.json();
    return {state:"error", message:result.error};
  }
  return response.json();
}

interface Panel {
  innerHTML: string;
  scrollIntoView(options: ScrollIntoViewOptions): void;
  replaceChildren(): void;
  querySelectorAll<T extends HTMLElement>(selector: string): Iterable<T>;
  querySelector<T extends HTMLElement>(selector: string): T | null;
}

export class SignIn {
  private timer?: ReturnType<typeof setTimeout>;
  private closed = false;
  private seq = 0;
  private readonly attempt: Attempt;
  private readonly logout: boolean;
  private state?: Reply["state"];

  constructor(readonly target: Panel, readonly worker: WorkerInfo, provider: Provider,
              operation: SignOperation, readonly finish: (ok: boolean) => void) {
    this.attempt = {worker:worker.id, provider, token:crypto.randomUUID().replaceAll("-","")};
    this.logout = operation === "logout";
  }
  async request(action: SignAction, code?: string) {
    if (this.closed) return;
    clearTimeout(this.timer);
    const seq = ++this.seq;
    try {
      const result = await signRequest(this.attempt, action, code);
      if (this.closed || seq !== this.seq) return;
      if (result.state === "success") return this.close(true);
      if (result.state === "failed" || result.state === "error" || result.state === "busy" || result.state === "cancelled") {
        const message = result.state === "busy" ? "Another sign-in is in progress." :
          this.logout ? "Sign-out failed. Check the worker and retry." : "Sign-in failed or expired. Try again.";
        return this.show({state:"error", message:(result.state === "error" && result.message) || message});
      }
      this.show(result);
      this.timer = setTimeout(() => this.request("poll"), 1200);
    } catch {
      if (!this.closed && seq === this.seq) this.show({state:"error", message:"Could not reach sign-in. Please retry."});
    }
  }
  close(success = false) {
    if (this.closed) return;
    this.closed = true;
    clearTimeout(this.timer);
    if (!success && !this.logout) signRequest(this.attempt, "cancel").catch(()=>{});
    this.target.replaceChildren();
    this.finish(success);
  }
  show(result: Display) {
    const {state} = result;
    if (this.state === state) return;
    const provider = this.attempt.provider;
    const prompt = state === "waiting" ? loginPrompt(provider, this.worker, result) : "";
    const status = this.logout ? "Signing out…" : state === "starting" ? "Starting sign-in…" :
      state === "waiting" ? "Waiting for sign-in" : "Checking sign-in…";
    this.state = state;
    this.target.innerHTML = `<div class="agent-challenge">
      <div class="agent-heading"><button type="button" aria-label="Back to agents" data-back>${icon("left")}</button>
        ${agentIcon(provider)} <strong>${toolName(provider)}</strong> ${workerMark(this.worker)}</div>
      <div class="agent-body">${prompt}
        <div class="agent-progress"><span role="status">${state === "error" ? escape(result.message) :
          `<i class="spinner"></i>${status}`}</span>
          <button type="button" data-back>${state === "error" || this.logout ? "Close" : "Cancel"}</button></div>
      </div></div>`;
    // The full challenge is taller than the initial progress row.
    if (state === "waiting") this.target.scrollIntoView({block:"nearest"});
    for (const b of this.target.querySelectorAll<HTMLButtonElement>("[data-back]")) b.onclick = () => this.close();
    const copy = this.target.querySelector<HTMLButtonElement>("[data-copy]");
    const code = state === "waiting" ? result.code : undefined;
    if (copy && code) copy.onclick = async () => {
      try {
        await navigator.clipboard.writeText(code);
        copy.innerHTML = icon("check",16) + " Copied";
      } catch {
        const range = document.createRange();
        const codeNode = this.target.querySelector("code");
        if (codeNode) {
          range.selectNodeContents(codeNode);
          window.getSelection()?.removeAllRanges();
          window.getSelection()?.addRange(range);
        }
        copy.textContent = "Copy manually";
      }
    };
    const field = this.target.querySelector<HTMLInputElement>("input");
    if (field) {
      const submit = (value: string) => {
        if (this.closed || this.state !== "waiting") return;
        field.value = "";
        this.show({state:"checking"});
        this.request("respond", value.trim());
      };
      field.onpaste = event => {
        event.preventDefault();
        if (event.clipboardData) submit(event.clipboardData.getData("text"));
      };
      field.onkeydown = event => {
        if (event.key === "Enter") {
          event.preventDefault();
          submit(field.value);
        }
      };
    }
  }
}
