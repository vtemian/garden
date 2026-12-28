// An attempt exists only in this tab. The browser never receives an access token.
const agentIcon = provider => `<span class="agent-mark ${provider}">${icon(provider === "codex" ? "code" : "prompt",20)}</span>`;
const workerMark = w => `<span class="agent-worker">${hardware(w.arch)} ${escape(w.name)}</span>`;

function loginPrompt(provider, worker, result) {
  const codex = provider === "codex";
  const valid = codex ? result.url === "https://auth.openai.com/codex/device" &&
    /^[A-Z0-9]{4,6}-[A-Z0-9]{4,6}$/.test(result.code) :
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

async function signRequest(attempt, action, code) {
  const response = await fetch("/api/signin", {method:"POST", cache:"no-store",
    headers:{"Content-Type":"application/json","X-Garden":"operator"},
    body:JSON.stringify({...attempt, action, code}), keepalive:action === "cancel",
    signal:AbortSignal.timeout(6000)});
  const result = await response.json();
  if (!response.ok) return {state:"error", message:result.error};
  return result;
}

class SignIn {
  constructor(target, worker, provider, operation, finish) {
    this.target = target;
    this.worker = worker;
    this.attempt = {worker:worker.id, provider, token:crypto.randomUUID().replaceAll("-","")};
    this.logout = operation === "logout";
    this.finish = finish;
    this.seq = 0;
  }
  async request(action, code) {
    if (this.closed) return;
    clearTimeout(this.timer);
    const seq = ++this.seq;
    try {
      const result = await signRequest(this.attempt, action, code);
      if (this.closed || seq !== this.seq) return;
      if (result.state === "success") return this.close(true);
      if (["failed","error","busy","cancelled"].includes(result.state)) {
        const message = result.state === "busy" ? "Another sign-in is in progress." :
          this.logout ? "Sign-out failed. Check the worker and retry." : "Sign-in failed or expired. Try again.";
        return this.show("error", result.message || message);
      }
      this.show(result.state, result);
      this.timer = setTimeout(() => this.request("poll"), 1200);
    } catch {
      if (!this.closed && seq === this.seq) this.show("error", "Could not reach sign-in. Please retry.");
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
  show(state, result) {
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
        <div class="agent-progress"><span role="status">${state === "error" ? escape(result) :
          `<i class="spinner"></i>${status}`}</span>
          <button type="button" data-back>${state === "error" || this.logout ? "Close" : "Cancel"}</button></div>
      </div></div>`;
    // The full challenge is taller than the initial progress row.
    if (state === "waiting") this.target.scrollIntoView({block:"nearest"});
    this.target.querySelectorAll("[data-back]").forEach(b => b.onclick = () => this.close());
    const copy = this.target.querySelector("[data-copy]");
    if (copy) copy.onclick = async () => {
      try {
        await navigator.clipboard.writeText(result.code);
        copy.innerHTML = icon("check",16) + " Copied";
      } catch {
        const range = document.createRange();
        range.selectNodeContents(this.target.querySelector("code"));
        window.getSelection().removeAllRanges();
        window.getSelection().addRange(range);
        copy.textContent = "Copy manually";
      }
    };
    const field = this.target.querySelector("input");
    if (field) {
      const submit = value => {
        if (this.closed || this.state !== "waiting") return;
        field.value = "";
        this.show("checking");
        this.request("respond", value.trim());
      };
      field.onpaste = event => {
        event.preventDefault();
        submit(event.clipboardData.getData("text"));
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
