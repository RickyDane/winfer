// Secrets: a page for keeping API keys, environment variables and logins in the OS keychain,
// and agent tools that use them by name. Values stay in winfer's Rust side: agents get command
// output with the values redacted, or a browser field filled in, never the value itself.

const KINDS = {
  env: "Environment variable",
  token: "API key / token",
  login: "Login",
  other: "Other",
};

/** Builds an element: h("div", { class: "x", onclick }, child, "text", …). */
function h(tag, attrs = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
    else if (key === "class") el.className = value;
    else if (key in el && typeof value !== "string") el[key] = value;
    else el.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    el.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return el;
}

const keyName = (text) => text.toUpperCase().replace(/[^A-Z0-9_]+/g, "_").replace(/^(?=\d)/, "_");
const needsApproval = (secret) => secret.meta.approve !== false;

function describe(secret) {
  const parts = [`${secret.key} (${KINDS[secret.meta.kind] ?? "secret"})`];
  if (secret.meta.username) parts.push(`username ${secret.meta.username}`);
  if (secret.meta.description) parts.push(String(secret.meta.description));
  if (needsApproval(secret)) parts.push("the user approves each use");
  return parts.join(" — ");
}

export function activate(api) {
  /** Secrets by key, for the agent tools. */
  async function find(keys) {
    const all = await api.vault.list();
    const missing = keys.filter((k) => !all.some((s) => s.key === k));
    if (missing.length) {
      const known = all.map((s) => s.key).join(", ") || "none yet";
      throw new Error(`Unknown secret ${missing.join(", ")}. Stored secrets: ${known}. The user can add secrets on winfer's Secrets page.`);
    }
    return all.filter((s) => keys.includes(s.key));
  }

  /** Asks the user when any of `secrets` wants approval; throws if they decline. */
  async function approve(secrets, caller, action) {
    const asking = secrets.filter(needsApproval);
    if (asking.length === 0) return;
    const ok = await api.confirm(`${caller.label} in “${caller.workspaceName}” wants to ${action}\n\nusing ${asking.map((s) => s.key).join(", ")}.`, {
      title: "Allow use of secrets?",
      okLabel: "Allow",
      caller,
    });
    if (!ok) throw new Error("The user declined using these secrets.");
  }

  api.registerAgentTool({
    name: "list_secrets",
    description:
      "List the secrets (API keys, tokens, environment variables, logins) the user stored in winfer, by name. Values are never shown; use run_with_secrets or fill_secret_in_browser to use them.",
    inputSchema: { type: "object", properties: {} },
    async run() {
      const all = await api.vault.list();
      if (all.length === 0) return "No secrets stored yet. Ask the user to add them on winfer's Secrets page.";
      return all.map(describe).join("\n");
    },
  });

  api.registerAgentTool({
    name: "run_with_secrets",
    description:
      "Run a shell command with stored secrets as environment variables (reference them as $NAME; %NAME% on Windows), e.g. `curl -H \"Authorization: Bearer $API_TOKEN\" …` or `npm publish`. Runs in your working directory without a terminal. The output comes back with the secret values replaced by [secret NAME]. Never try to print or transform a secret's value.",
    inputSchema: {
      type: "object",
      properties: {
        command: { type: "string", description: "Shell command to run" },
        secrets: { type: "array", items: { type: "string" }, description: "Names of the secrets to provide as environment variables" },
        cwd: { type: "string", description: "Absolute directory to run in (default: your working directory)" },
        timeout_sec: { type: "integer", description: "Stop after this many seconds (default 120, max 1800)" },
      },
      required: ["command", "secrets"],
    },
    async run(args, caller) {
      const command = String(args.command ?? "").trim();
      if (!command) throw new Error("command is empty");
      const keys = Array.isArray(args.secrets) ? args.secrets.map(String) : [];
      const secrets = await find(keys);
      await approve(secrets, caller, `run:\n\n${command}`);
      const cwd = typeof args.cwd === "string" && /^([a-zA-Z]:)?[\\/]/.test(args.cwd) ? args.cwd : caller.cwd;
      const result = await api.vault.exec({ command, cwd, keys, timeoutSec: Number(args.timeout_sec) || undefined });
      const status = result.timedOut ? "Stopped at the timeout." : `Exit code ${result.code ?? "unknown"}.`;
      return `${status}\n\n${result.output || "(no output)"}`;
    },
  });

  api.registerAgentTool({
    name: "fill_secret_in_browser",
    description:
      "Type a stored secret (e.g. a password or API key) into a text field of the page open in winfer's browser panel, found by CSS selector, without you seeing it. Use list_secrets for names; a login's username is listed there.",
    inputSchema: {
      type: "object",
      properties: {
        secret: { type: "string", description: "Name of the secret" },
        selector: { type: "string", description: "CSS selector of the field, e.g. input[type=password]" },
        tab: { type: "string", description: "Part of the tab's URL, if not the active tab" },
      },
      required: ["secret", "selector"],
    },
    async run(args, caller) {
      const [secret] = await find([String(args.secret ?? "")]);
      const selector = String(args.selector ?? "");
      if (!selector) throw new Error("selector is empty");
      await approve([secret], caller, `type ${secret.key} into ${selector} in the browser`);
      const url = await api.vault.fill({ workspaceId: caller.workspaceId, key: secret.key, selector, tab: args.tab ? String(args.tab) : undefined });
      return `Typed ${secret.key} into ${selector} on ${url}.`;
    },
  });

  api.registerPage({ id: "secrets", title: "Secrets", icon: "key-round", mount: (el) => mountPage(el, api) });

  api.registerTool({
    id: "open",
    title: "Secrets",
    description: "Open the secrets page to add, change or remove stored API keys, passwords and environment variables",
    palette: [{ title: "Secrets: manage stored secrets" }],
    run: () => api.openPage("secrets"),
  });
}

/** The look of winfer's settings (native/crates/winfer-app/src/ui/{kit,settings_kit}.rs): hairlines
 *  instead of boxes, plain icons, one ink button, and colour only where something needs the user. */
const STYLE = `
.sc-page, .sc-scrim { --sc-lift: 0 1px 1px rgb(0 0 0 / .35); --sc-ring: 0 0 0 3px color-mix(in srgb, var(--color-accent) 34%, transparent); }
[data-mode="light"] :is(.sc-page, .sc-scrim) { --sc-lift: 0 1px 1px rgb(0 0 0 / .07); --sc-ring: 0 0 0 3px color-mix(in srgb, var(--color-accent) 28%, transparent); }
.sc-page { max-width: 880px; margin: 0 auto; padding: 28px 32px 56px; container-type: inline-size; font-size: 13px; line-height: 1.4; color: var(--color-fg); }
.sc-icon { width: 14px; height: 14px; flex-shrink: 0; }

.sc-head { display: flex; align-items: flex-start; gap: 20px; }
.sc-head > div { flex: 1; min-width: 0; }
.sc-head h1 { margin: 0; font-size: 20px; line-height: 28px; font-weight: 600; }
.sc-sub { font-size: 12px; line-height: 17px; color: var(--color-fg-muted); }
.sc-problem { display: flex; gap: 10px; margin-top: 16px; padding: 10px 12px; border-radius: 8px; font-size: 12px; line-height: 17px; color: var(--color-danger); background: color-mix(in srgb, var(--color-danger) 8%, transparent); }
.sc-problem .sc-icon { margin-top: 1px; }

.sc-sect { margin-top: 28px; }
.sc-sect-head { display: flex; align-items: center; gap: 8px; min-height: 24px; margin-bottom: 8px; }
.sc-sect-head h2 { margin: 0; font-size: 13px; font-weight: 600; white-space: nowrap; }
.sc-hint { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 12px; color: var(--color-fg-subtle); }
.sc-tools { display: flex; align-items: center; gap: 8px; margin-left: auto; }
.sc-rows { border-top: 1px solid var(--color-border); }
.sc-rows > * + * { border-top: 1px solid var(--color-border); }

.sc-btn { display: inline-flex; align-items: center; justify-content: center; gap: 6px; height: 28px; padding: 0 10px; flex-shrink: 0; border: 1px solid var(--color-border-strong); border-radius: 6px; background: var(--color-panel-raised); box-shadow: var(--sc-lift); font: inherit; font-size: 13px; font-weight: 500; white-space: nowrap; color: var(--color-fg); }
.sc-btn:hover { background: var(--color-active); }
.sc-btn.sc-sm { height: 24px; padding: 0 8px; border-radius: 5px; font-size: 12px; }
.sc-btn.sc-ink { border-color: transparent; background: var(--color-fg); color: var(--color-app); }
.sc-btn.sc-ink:hover { background: color-mix(in srgb, var(--color-fg) 84%, white); }
.sc-btn.sc-ghost, .sc-btn.sc-bad { border-color: transparent; background: transparent; box-shadow: none; }
.sc-btn.sc-ghost { color: var(--color-fg-muted); }
.sc-btn.sc-ghost:hover { background: var(--color-hover); color: var(--color-fg); }
.sc-btn.sc-bad { color: var(--color-danger); }
.sc-btn.sc-bad:hover { background: color-mix(in srgb, var(--color-danger) 12%, transparent); }
.sc-ib { display: inline-flex; align-items: center; justify-content: center; width: 28px; height: 28px; flex-shrink: 0; border: 0; border-radius: 6px; background: transparent; color: var(--color-fg-muted); }
.sc-ib:hover { background: var(--color-active); color: var(--color-fg); }
.sc-ib.sc-done { color: var(--color-success); }
:is(.sc-btn, .sc-ib, .sc-seg button, .sc-switch):focus-visible { outline: none; box-shadow: var(--sc-ring); }

.sc-field { display: flex; align-items: center; gap: 7px; height: 32px; padding: 0 9px; border: 1px solid var(--color-border-strong); border-radius: 6px; background: var(--color-panel-raised); color: var(--color-fg-subtle); }
.sc-field:focus-within { border-color: var(--color-accent); box-shadow: var(--sc-ring); }
.sc-field input { flex: 1; min-width: 0; height: 100%; border: 0; outline: none; background: transparent; font: inherit; font-size: 13px; font-weight: 400; color: var(--color-fg); user-select: text; }
.sc-field input::placeholder { font-family: var(--font-sans); color: var(--color-fg-subtle); }
.sc-field input::-webkit-search-cancel-button { display: none; }
.sc-field .sc-ib { width: 24px; height: 24px; margin-right: -5px; border-radius: 5px; }
.sc-search { width: 200px; height: 28px; }
.sc-mono { font-family: var(--font-mono) !important; font-size: 12.5px !important; }

.sc-seg { display: inline-flex; gap: 2px; padding: 2px; border: 1px solid var(--color-border); border-radius: 8px; background: var(--color-app); }
.sc-seg button { display: inline-flex; align-items: center; justify-content: center; height: 24px; padding: 0 10px; border: 1px solid transparent; border-radius: 6px; background: transparent; font: inherit; font-size: 12px; font-weight: 500; white-space: nowrap; color: var(--color-fg-muted); }
.sc-seg button:hover { color: var(--color-fg); }
.sc-seg button[aria-checked="true"] { border-color: var(--color-border-strong); background: var(--color-panel-raised); box-shadow: var(--sc-lift); color: var(--color-fg); }

.sc-switch { appearance: none; position: relative; width: 28px; height: 16px; margin: 0; flex-shrink: 0; border-radius: 8px; background: color-mix(in srgb, var(--color-fg) 16%, transparent); transition: background .15s; }
.sc-switch::after { content: ""; position: absolute; top: 2px; left: 2px; width: 12px; height: 12px; border-radius: 50%; background: color-mix(in srgb, var(--color-fg) 82%, var(--color-panel)); box-shadow: var(--sc-lift); transition: transform .15s; }
[data-mode="light"] .sc-switch::after { background: white; }
.sc-switch:checked { background: var(--color-accent); }
.sc-switch:checked::after { background: var(--color-on-accent); transform: translateX(12px); }

/* A secret: the whole row opens it (its name is the button, stretched over the row). */
.sc-row { position: relative; display: flex; align-items: flex-start; gap: 12px; min-height: 50px; padding: 9px 0; }
.sc-row > .sc-icon { width: 16px; height: 16px; margin-top: 1px; color: var(--color-fg-subtle); }
.sc-link::before { content: ""; position: absolute; z-index: -1; inset: 0 -10px; border-radius: 9px; }
.sc-link { isolation: isolate; }
.sc-link:hover::before { background: var(--color-hover); }
.sc-text { flex: 1; min-width: 0; }
.sc-line { display: flex; align-items: center; gap: 6px; min-width: 0; min-height: 18px; }
.sc-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 13px; font-weight: 500; }
button.sc-name { border: 0; padding: 0; background: none; text-align: left; font-family: var(--font-mono); font-size: 12.5px; color: var(--color-fg); }
button.sc-name::after { content: ""; position: absolute; inset: 0 -10px; border-radius: 9px; }
button.sc-name:focus-visible { outline: none; }
button.sc-name:focus-visible::after { box-shadow: var(--sc-ring); }
.sc-badge { display: inline-flex; align-items: center; height: 18px; padding: 0 6px; flex-shrink: 0; border-radius: 5px; font-size: 11px; font-weight: 500; white-space: nowrap; color: var(--color-fg-muted); background: color-mix(in srgb, var(--color-fg-muted) 13%, transparent); }
.sc-row .sc-sub { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.sc-row .sc-sub.sc-wrap { white-space: normal; }
.sc-warn { color: var(--color-warning); }
.sc-acts { position: relative; z-index: 1; display: flex; gap: 2px; margin: 2px 0; opacity: 0; }
.sc-row:is(:hover, :focus-within) .sc-acts, .sc-acts:has(.sc-stay) { opacity: 1; }
@media (hover: none) { .sc-acts { opacity: 1; } }
.sc-value { position: relative; z-index: 1; display: block; width: fit-content; max-width: 100%; margin-top: 6px; padding: 5px 9px; border-radius: 6px; background: var(--color-active); font-family: var(--font-mono); font-size: 12px; line-height: 17px; word-break: break-all; user-select: text; cursor: text; }
.sc-clash { position: relative; z-index: 1; display: flex; align-items: center; flex-wrap: wrap; gap: 6px 8px; width: fit-content; margin-top: 6px; font-size: 12px; line-height: 17px; }
.sc-clash > span { margin-right: 4px; }
.sc-machine { align-items: center; }
.sc-machine > .sc-icon { margin: 0; }

.sc-empty { display: flex; flex-direction: column; align-items: center; gap: 6px; padding: 36px 20px; text-align: center; font-size: 12px; line-height: 17px; color: var(--color-fg-muted); }
.sc-empty .sc-icon { width: 22px; height: 22px; margin-bottom: 2px; color: var(--color-fg-subtle); }
.sc-empty b { font-size: 13px; font-weight: 500; color: var(--color-fg); }
.sc-empty p { max-width: 420px; margin: 0; }
.sc-quiet { padding: 14px 0; font-size: 12px; line-height: 17px; color: var(--color-fg-muted); }

@container (max-width: 560px) {
  .sc-sect-head { flex-wrap: wrap; }
  .sc-tools { width: 100%; flex-wrap: wrap; }
  .sc-search { flex: 1; min-width: 160px; }
}

/* The editor: a modal as Settings draws it, its content inset in a frame of the app's colour. */
.sc-scrim { position: fixed; inset: 0; z-index: 60; display: flex; align-items: center; justify-content: center; padding: 16px; background: rgb(0 0 0 / .5); font-size: 13px; line-height: 1.4; }
[data-mode="light"] .sc-scrim { background: rgb(0 0 0 / .25); }
.sc-modal { display: flex; flex-direction: column; width: min(480px, 100%); max-height: 100%; padding: 8px; border: 1px solid var(--color-border-strong); border-radius: 14px; background: var(--color-app); color: var(--color-fg); box-shadow: 0 25px 50px -12px rgb(0 0 0 / .5); }
.sc-modal-head { display: flex; align-items: center; gap: 8px; height: 34px; margin-bottom: 6px; padding: 0 2px 0 10px; flex-shrink: 0; }
.sc-modal-head > .sc-icon { color: var(--color-accent); }
.sc-modal-head h2 { flex: 1; min-width: 0; margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 13px; font-weight: 500; }
.sc-modal-head .sc-ib { width: 24px; height: 24px; border-radius: 5px; }
.sc-kbd { display: inline-flex; align-items: center; height: 17px; padding: 0 5px; border: 1px solid var(--color-border); border-radius: 4px; background: var(--color-hover); font-size: 10px; font-weight: 500; color: var(--color-fg-subtle); }
.sc-inset { display: flex; flex-direction: column; gap: 14px; min-height: 0; overflow-y: auto; padding: 16px; border: 1px solid var(--color-border); border-radius: 10px; background: var(--color-panel); }
.sc-label { display: flex; flex-direction: column; gap: 6px; font-size: 12px; font-weight: 500; color: var(--color-fg); }
.sc-label small { font-size: 12px; font-weight: 400; color: var(--color-fg-subtle); }
.sc-label .sc-seg { align-self: flex-start; }
.sc-ask { display: flex; align-items: center; gap: 20px; padding-top: 14px; border-top: 1px solid var(--color-border); }
.sc-ask > div { flex: 1; min-width: 0; }
.sc-ask b { font-weight: 500; }
.sc-inset .sc-problem { margin: 0; }
.sc-modal-foot { display: flex; align-items: center; gap: 8px; padding: 8px 2px 0; flex-shrink: 0; }
.sc-modal-foot .sc-bad { margin-right: auto; }
.sc-modal-foot .sc-ghost:first-child { margin-left: auto; }
`;

const ICONS = {
  key: "M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4zM16.5 7.5h.01",
  terminal: "M4 17l6-6-6-6M12 19h8",
  user: "M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2M12 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8z",
  lock: "M5 11h14v10H5zM8 11V7a4 4 0 0 1 8 0v4",
  eye: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12zM12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z",
  eyeOff: "M9.9 9.9a3 3 0 1 0 4.2 4.2M10.7 5.1A10 10 0 0 1 12 5c7 0 10 7 10 7a13 13 0 0 1-1.7 2.7M6.6 6.6A13.5 13.5 0 0 0 2 12s3 7 10 7a9.7 9.7 0 0 0 5.4-1.6M2 2l20 20",
  copy: "M9 9h11v11H9zM5 15H4V4h11v1",
  check: "M20 6 9 17l-5-5",
  search: "M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM21 21l-4.3-4.3",
  plus: "M12 5v14M5 12h14",
  close: "M18 6 6 18M6 6l12 12",
  monitor: "M3 4h18v12H3zM8 20h8M12 16v4",
  alert: "M12 9v4M12 17h.01M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z",
};

function icon(name) {
  const el = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  el.setAttribute("viewBox", "0 0 24 24");
  el.setAttribute("class", "sc-icon");
  for (const [k, v] of Object.entries({ fill: "none", stroke: "currentColor", "stroke-width": "2", "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" })) el.setAttribute(k, v);
  const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", ICONS[name]);
  el.append(path);
  return el;
}

/** How each kind looks: icon, short label, and the hints in the editor. */
const KIND_UI = {
  env: { icon: "terminal", short: "Variable", value: "Value", placeholder: "DATABASE_URL" },
  token: { icon: "key", short: "API key", value: "Key or token", placeholder: "OPENAI_API_KEY" },
  login: { icon: "user", short: "Login", value: "Password", placeholder: "GITHUB_LOGIN" },
  other: { icon: "lock", short: "Other", value: "Value", placeholder: "SIGNING_KEY" },
};
const kindOf = (secret) => (KIND_UI[secret.meta.kind] ? secret.meta.kind : "other");

/** From this many secrets on, the list can be searched and filtered. */
const MANY = 6;

const errorText = (err) => String(err?.message ?? err);
const iconButton = (name, title, onclick, attrs = {}) => h("button", { type: "button", class: "sc-ib", title, "aria-label": title, onclick, ...attrs }, icon(name));

/** A segmented control; returns the element and a way to change its choice. */
function segments(label, options, current, pick) {
  const buttons = options.map(([id, text]) => h("button", { type: "button", role: "radio", onclick: () => (select(id), pick(id)) }, text));
  const select = (id) => buttons.forEach((b, i) => b.setAttribute("aria-checked", String(options[i][0] === id)));
  select(current);
  return h("div", { class: "sc-seg", role: "radiogroup", "aria-label": label }, buttons);
}

function mountPage(root, api) {
  let secrets = [];
  let loaded = false;
  let query = "";
  let filter = "all";
  let error = "";
  let copied = null;
  /** Syncing with paired computers; an older winfer doesn't have it. */
  const sync = api.vault.sync;
  let machines = [];
  let conflicts = [];
  /** Revealed values by key, cleared when the page closes. */
  const revealed = new Map();
  let closeEditor = null;

  async function refresh() {
    try {
      secrets = await api.vault.list();
      if (sync) ({ machines, conflicts } = await sync.status());
      error = "";
    } catch (err) {
      error = errorText(err);
    }
    loaded = true;
    render();
  }

  async function act(work) {
    try {
      await work();
    } catch (err) {
      api.toast(errorText(err), "error");
    }
    await refresh();
  }

  async function copy(secret) {
    try {
      await navigator.clipboard.writeText(await api.vault.reveal(secret.key));
      copied = secret.key;
      render();
      setTimeout(() => copied === secret.key && ((copied = null), render()), 1500);
    } catch (err) {
      api.toast(errorText(err), "error");
    }
  }

  const reveal = (secret) =>
    act(async () => {
      if (revealed.has(secret.key)) revealed.delete(secret.key);
      else revealed.set(secret.key, await api.vault.reveal(secret.key));
    });

  /** Asks, then deletes; true if it's gone. */
  async function remove(secret) {
    const also = machines.filter((m) => m.on && m.theirs !== false).map((m) => m.name);
    const where = also.length ? `your keychain, and from ${new Intl.ListFormat("en").format(also)}, which it syncs with` : "your keychain";
    if (!(await api.confirm(`Delete ${secret.key}? Its value is removed from ${where}.`, { title: "Delete secret", okLabel: "Delete" }))) return false;
    await api.vault.delete(secret.key);
    revealed.delete(secret.key);
    return true;
  }

  /** A value shown here may have changed on another computer: read it again. */
  async function synced() {
    for (const key of [...revealed.keys()]) {
      try {
        revealed.set(key, await api.vault.reveal(key));
      } catch {
        revealed.delete(key);
      }
    }
    await refresh();
  }

  /** A secret that's different on another computer: which one stays is the user's choice. */
  function clash(conflict) {
    const name = conflict.name ?? "the other computer";
    const settle = (keep) => () =>
      act(async () => {
        await sync.resolve(conflict.key, conflict.machine, keep);
        revealed.delete(conflict.key);
      });
    const when = conflict.updatedAt ? `, set there ${new Date(conflict.updatedAt).toLocaleDateString("en", { day: "numeric", month: "short" })}` : "";
    const id = `${conflict.key}/${conflict.machine}`;
    return h(
      "div",
      { class: "sc-clash" },
      h("span", { class: "sc-warn" }, conflict.sameValue ? `Other details on ${name}` : `Different on ${name}${when}`),
      h("button", { type: "button", class: "sc-btn sc-sm", "data-k": `ours/${id}`, onclick: settle("ours") }, "Keep this one"),
      h("button", { type: "button", class: "sc-btn sc-sm", "data-k": `theirs/${id}`, onclick: settle("theirs") }, `Use ${name}’s`),
    );
  }

  function row(secret) {
    const { key, meta } = secret;
    const kind = KIND_UI[kindOf(secret)];
    const value = revealed.get(key);
    return h(
      "div",
      { class: "sc-row sc-link" },
      icon(kind.icon),
      h(
        "div",
        { class: "sc-text" },
        h(
          "div",
          { class: "sc-line" },
          h("button", { type: "button", class: "sc-name", title: `Edit ${key}`, "data-k": `open/${key}`, onclick: () => openEditor(secret) }, key),
          !needsApproval(secret) && h("span", { class: "sc-badge", title: "Agents use it without asking you" }, "Doesn’t ask"),
        ),
        h("div", { class: "sc-sub" }, [kind.short, meta.username, meta.description].filter(Boolean).join(" · ")),
        value !== undefined && h("code", { class: "sc-value" }, value || "(empty)"),
        conflicts.filter((c) => c.key === key).map(clash),
      ),
      h(
        "div",
        { class: "sc-acts" },
        value === undefined
          ? iconButton("eye", "Show value", () => reveal(secret), { "data-k": `eye/${key}` })
          : iconButton("eyeOff", "Hide value", () => reveal(secret), { "data-k": `eye/${key}`, class: "sc-ib sc-stay" }),
        copied === key
          ? iconButton("check", "Copied", () => {}, { "data-k": `copy/${key}`, class: "sc-ib sc-done sc-stay" })
          : iconButton("copy", "Copy value", () => copy(secret), { "data-k": `copy/${key}` }),
      ),
    );
  }

  /** How syncing with a computer stands, and whether it waits for the user. */
  function machineState(m) {
    if (!m.on) return m.theirs ? ["Wants to sync secrets with this computer. Switch it on to accept.", true] : ["Not syncing", false];
    if (!m.online) return ["Offline. Syncs when it’s back.", false];
    if (m.theirs === null) return ["Waiting for an answer. It may need a newer winfer.", false];
    if (!m.theirs) return ["Switch it on there, too, on its Secrets page.", true];
    const open = conflicts.filter((c) => c.machine === m.id).length;
    // The secrets themselves say so in colour, with the choice beside it.
    return [open === 0 ? "In sync" : open === 1 ? "In sync, but one secret differs" : `In sync, but ${open} secrets differ`, false];
  }

  function machineRow(m) {
    const [text, waits] = machineState(m);
    return h(
      "label",
      { class: "sc-row sc-machine" },
      icon("monitor"),
      h("div", { class: "sc-text" }, h("div", { class: "sc-name" }, m.name), h("div", { class: `sc-sub sc-wrap${waits ? " sc-warn" : ""}` }, text)),
      h("input", { type: "checkbox", role: "switch", class: "sc-switch", checked: m.on, "data-k": `sync/${m.id}`, "aria-label": `Sync secrets with ${m.name}`, onchange: (e) => act(() => sync.set(m.id, e.target.checked)) }),
    );
  }

  const empty = () =>
    h(
      "div",
      { class: "sc-empty" },
      icon("key"),
      h("b", {}, "No secrets yet"),
      h("p", {}, "Add the keys and logins your agents need. They stay in your keychain; agents only get their names."),
    );

  const section = (title, hint, tools, body) =>
    h("section", { class: "sc-sect" }, h("div", { class: "sc-sect-head" }, h("h2", {}, title), h("span", { class: "sc-hint" }, hint), tools), body);

  const problem = h("div", { class: "sc-problem", role: "alert" });
  const search = h("input", {
    type: "search",
    placeholder: "Search",
    "aria-label": "Search secrets",
    spellcheck: "false",
    oninput: (e) => {
      query = e.target.value;
      render();
    },
    onkeydown: (e) => e.key === "Escape" && query && (e.stopPropagation(), (e.target.value = query = ""), render()),
  });
  const filters = h("div", { style: "display:contents" });
  const tools = h("div", { class: "sc-tools" }, filters, h("label", { class: "sc-field sc-search" }, icon("search"), search));
  const list = h("div", { class: "sc-rows" });
  const machineList = h("div", { class: "sc-rows" });
  const stored = section("In your keychain", "", tools, list);

  const style = h("style", {}, STYLE);
  const page = h(
    "div",
    { class: "sc-page" },
    h(
      "header",
      { class: "sc-head" },
      h("div", {}, h("h1", {}, "Secrets"), h("div", { class: "sc-sub" }, "Keys and logins your agents use by name, without ever seeing the values.")),
      h("button", { type: "button", class: "sc-btn sc-ink", onclick: () => openEditor(null) }, icon("plus"), "Add secret"),
    ),
    problem,
    stored,
    sync && section("Sync", "End-to-end encrypted, with computers paired through WinferConnect", null, machineList),
  );
  root.append(style, page);

  const matches = (s) => [s.key, s.meta.description, s.meta.username, KINDS[s.meta.kind]].join(" ").toLowerCase().includes(query.toLowerCase());
  let shownKinds = "";

  /** Redraws what changes (the search box stays, so it keeps focus). */
  function render() {
    const focused = document.activeElement?.dataset?.k;
    problem.replaceChildren(icon("alert"), h("span", {}, error));
    problem.style.display = error ? "" : "none";
    stored.querySelector(".sc-hint").textContent = secrets.length ? String(secrets.length) : "";

    const many = secrets.length >= MANY;
    tools.style.display = many ? "" : "none";
    if (!many) (query = search.value = ""), (filter = "all");
    const kinds = Object.keys(KIND_UI).filter((k) => secrets.some((s) => kindOf(s) === k));
    if (filter !== "all" && !kinds.includes(filter)) filter = "all";
    if (shownKinds !== kinds.join()) {
      shownKinds = kinds.join();
      const options = [["all", "All"], ...kinds.map((k) => [k, KIND_UI[k].short])];
      filters.replaceChildren(...(kinds.length > 1 ? [segments("Kind", options, filter, (id) => ((filter = id), render()))] : []));
    }

    const shown = secrets.filter((s) => (filter === "all" || kindOf(s) === filter) && matches(s));
    const none = () => (loaded && !error ? [empty()] : []);
    list.replaceChildren(...(secrets.length === 0 ? none() : shown.length ? shown.map(row) : [h("div", { class: "sc-quiet" }, query ? `Nothing matches “${query}”.` : "Nothing here.")]));
    machineList.replaceChildren(
      ...(machines.length || !loaded ? machines.map(machineRow) : [h("div", { class: "sc-quiet" }, "Pair another computer in Settings → WinferConnect to keep secrets the same on both. Servers never get them.")]),
    );
    if (focused) page.querySelector(`[data-k="${CSS.escape(focused)}"]`)?.focus();
  }

  function openEditor(secret) {
    closeEditor?.();
    const editing = !!secret;
    const meta = secret?.meta ?? {};
    let kind = secret ? kindOf(secret) : "token";
    const opener = document.activeElement?.dataset?.k;

    const key = h("input", { class: "sc-mono", value: secret?.key ?? "", spellcheck: "false", autocomplete: "off", oninput: (e) => (e.target.value = keyName(e.target.value)) });
    const value = h("input", { class: "sc-mono", type: "password", autocomplete: "off", spellcheck: "false", placeholder: editing ? "Leave empty to keep it" : "" });
    const username = h("input", { value: meta.username ?? "", placeholder: "you@example.com", spellcheck: "false", autocomplete: "off" });
    const description = h("input", { value: meta.description ?? "", placeholder: "Staging deploy token" });
    const showValue = iconButton("eye", "Show value", () => {
      const show = value.type === "password";
      value.type = show ? "text" : "password";
      showValue.replaceChildren(icon(show ? "eyeOff" : "eye"));
      showValue.title = show ? "Hide value" : "Show value";
      showValue.setAttribute("aria-label", showValue.title);
      value.focus();
    });
    const problem = h("div", { class: "sc-problem", role: "alert", style: "display:none" });

    const field = (label, hint, ...content) => h("label", { class: "sc-label" }, h("span", {}, label, hint && h("small", {}, ` ${hint}`)), h("div", { class: "sc-field" }, content));
    const valueLabel = h("span");
    const usernameField = field("Username", "Agents can see it", username);
    function setKind(next) {
      kind = next;
      usernameField.style.display = kind === "login" ? "" : "none";
      valueLabel.textContent = KIND_UI[kind].value;
      key.placeholder = KIND_UI[kind].placeholder;
    }
    setKind(kind);

    const askText = h("div", { class: "sc-sub" });
    const explain = () => {
      askText.textContent = ask.checked
        ? "You see each command or page first and can decline."
        : "Agents use it without you seeing the command. Its value is cut from what a command prints, but one written to disguise it gets through.";
      askText.classList.toggle("sc-warn", !ask.checked);
    };
    const ask = h("input", { type: "checkbox", role: "switch", class: "sc-switch", checked: needsApproval({ meta }), onchange: explain });
    explain();

    const fail = (err) => {
      problem.replaceChildren(icon("alert"), h("span", {}, errorText(err)));
      problem.style.display = "";
    };
    const onKey = (e) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      close();
    };
    const close = () => {
      closeEditor = null;
      document.removeEventListener("keydown", onKey, true);
      scrim.remove();
      if (opener) page.querySelector(`[data-k="${CSS.escape(opener)}"]`)?.focus();
    };
    const save = async (e) => {
      e.preventDefault();
      problem.style.display = "none";
      try {
        if (!key.value) throw new Error("Give the secret a name.");
        if (!editing && secrets.some((s) => s.key === key.value)) throw new Error(`${key.value} already exists.`);
        await api.vault.set(key.value, value.value === "" ? undefined : value.value, {
          kind,
          description: description.value.trim(),
          username: kind === "login" ? username.value.trim() : "",
          approve: ask.checked,
        });
        revealed.delete(key.value);
        close();
        await refresh();
      } catch (err) {
        fail(err);
      }
    };
    const drop = async () => {
      try {
        if (!(await remove(secret))) return;
        close();
        await refresh();
      } catch (err) {
        fail(err);
      }
    };

    const title = editing ? secret.key : "Add secret";
    const scrim = h(
      "div",
      { class: "sc-scrim", onmousedown: (e) => e.target === scrim && close() },
      h(
        "form",
        { class: "sc-modal", role: "dialog", "aria-modal": "true", "aria-label": title, onsubmit: save },
        h("div", { class: "sc-modal-head" }, icon("key"), h("h2", { class: editing ? "sc-mono" : "" }, title), h("span", { class: "sc-kbd" }, "esc"), iconButton("close", "Close", () => close())),
        h(
          "div",
          { class: "sc-inset" },
          h("div", { class: "sc-label" }, h("span", {}, "Kind"), segments("Kind", Object.keys(KIND_UI).map((k) => [k, KIND_UI[k].short]), kind, setKind)),
          !editing && field("Name", "Agents use it as an environment variable", "$", key),
          usernameField,
          field(valueLabel, "Goes straight into your keychain", value, showValue),
          field("Description", "Optional, agents can see it", description),
          h("label", { class: "sc-ask" }, h("div", {}, h("b", {}, "Ask before agents use it"), askText), ask),
          problem,
        ),
        h(
          "div",
          { class: "sc-modal-foot" },
          editing && h("button", { type: "button", class: "sc-btn sc-bad", onclick: drop }, "Delete"),
          h("button", { type: "button", class: "sc-btn sc-ghost", onclick: () => close() }, "Cancel"),
          h("button", { type: "submit", class: "sc-btn sc-ink" }, editing ? "Save" : "Add secret"),
        ),
      ),
    );
    closeEditor = close;
    document.addEventListener("keydown", onKey, true);
    document.body.append(scrim);
    (editing ? value : key).focus();
  }

  render();
  void refresh();
  const unlisten = sync?.onChange(() => void synced());
  return () => {
    unlisten?.();
    closeEditor?.();
    revealed.clear();
    page.remove();
    style.remove();
  };
}
