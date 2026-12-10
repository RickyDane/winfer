/* ===== page content (real labels from native/crates/winfer-app/src/ui/settings*.rs) ===== */
const B=(h,lined)=>({h,lined});
const OR=o=>`<div class="orow ${o.dim?'dim':''} ${o.cls||''}">${o.tile||''}<div class="bd"><b><span class="ell">${o.name}</span>${o.badges||''}</b>${o.sub?`<small>${o.sub}</small>`:''}${o.extra||''}</div>${o.meta?`<span class="meta">${o.meta}</span>`:''}${o.right?`<div class="ctl">${o.right}</div>`:''}</div>`;
const ADD=(l,sub)=>`<div class="orow add"><span class="tile">${ic('plus','ico s')}</span><div class="bd"><b>${l}</b>${sub?`<small>${sub}</small>`:''}</div></div>`;
const thm=(n,bg,pn,ac,fg,on,def)=>`<div class="thm ${on?'on':''}" ${def?'data-def':''}><div class="tp" style="background:${bg};color:${fg}"><u></u><i style="background:${pn}"></i><em style="color:${fg}"></em><b style="background:${ac}"></b><s class="ansi"><i style="background:#f07171"></i><i style="background:#5fd38d"></i><i style="background:#f2b84b"></i><i style="background:${ac}"></i><i style="background:#56c2d6"></i></s></div><span class="nm">${n}</span></div>`;
const DARK=[['Winfer Dark','#0f0f11','#1a1a1d','#8b7cff','#ececee'],['Catppuccin Mocha','#1e1e2e','#181825','#cba6f7','#cdd6f4'],['Tokyo Night','#1a1b26','#16161e','#7aa2f7','#c0caf5'],['Dracula','#282a36','#21222c','#bd93f9','#f8f8f2'],['Nord','#2e3440','#3b4252','#88c0d0','#eceff4'],['Gruvbox Dark','#282828','#3c3836','#fabd2f','#ebdbb2'],['Solarized Dark','#002b36','#073642','#268bd2','#93a1a1'],['One Dark','#282c34','#21252b','#61afef','#abb2bf'],['Rosé Pine','#191724','#1f1d2e','#ebbcba','#e0def4'],['GitHub Dark','#0d1117','#161b22','#2f81f7','#e6edf3']];
const LIGHT=[['Winfer Light','#f3f3f5','#ffffff','#6b5af0','#18181b'],['Catppuccin Latte','#eff1f5','#e6e9ef','#8839ef','#4c4f69'],['Tokyo Night Day','#e1e2e7','#d0d5e3','#2e7de9','#3760bf'],['Gruvbox Light','#fbf1c7','#ebdbb2','#b57614','#3c3836'],['Solarized Light','#fdf6e3','#eee8d5','#268bd2','#586e75'],['Rosé Pine Dawn','#faf4ed','#fffaf3','#d7827e','#575279'],['GitHub Light','#ffffff','#f6f8fa','#0969da','#1f2328']];
const pick=(p,name,sub,on,o={})=>`<div class="pick ${on?'on':''} ${o.off?'off':''}">${o.tile||ptile(p)}<div class="ell"><b>${name}</b><small>${sub}</small></div>${o.radio?`<span class="radio ${on?'on':''}"></span>`:''}</div>`;
const num=(n,cur)=>`<span class="num ${cur?'cur':''}">${n}</span>`;
const mini=(on)=>`<span class="toggle sm ${on?'':'off'}" data-c="t" data-v="${on?1:0}" data-def="${on?1:0}"></span>`;
const status=(c,t)=>`<span class="st"><span class="dot ${c}"></span>${t}</span>`;
const tabsBox=(tabs)=>`<div data-tabs>${'<div class="utabs">'+tabs.map((t,i)=>`<span data-ti class="${i?'':'on'}">${t[0]}${t[1]!==undefined?` <span class="c">${t[1]}</span>`:''}</span>`).join('')+'</div>'}${tabs.map((t,i)=>`<div class="tpane ${i?'':'on'}">${t[2]}</div>`).join('')}</div>`;

const PAGES=[
/* ---------------- Workspace ---------------- */
{id:'general',g:'Workspace',t:'General',ic:'sliders',d:'Terminals, your code editor and keyboard shortcuts.',sections:[
  S('Terminals','',[R({l:'Text size',d:'Also ⌘= / ⌘- / ⌘0, or ⌘ + scroll over a terminal.',c:STEP(13,' px',.5,8,24,12.5),kw:'font zoom'})]),
  S('Code editor','',[R({l:'Open projects and worktrees in',d:'Picked from the editors installed on this Mac.',c:SEL('Zed Preview'),kw:'editor ide vscode cursor zed'})]),
  S('Keyboard','',[R({l:'Keyboard shortcuts',d:'See every shortcut and change any of them.',c:BTN('Edit shortcuts'),kw:'keys hotkeys bindings'}),
    B(`<div class="kbds"><span><kbd>⌘</kbd><kbd>T</kbd>New pane</span><span><kbd>⌘</kbd><kbd>K</kbd>Command palette</span><span><kbd>⌘</kbd><kbd>,</kbd>Settings</span><span><kbd>⌘</kbd><kbd>F</kbd>Search settings</span></div>`)])
]},
{id:'theme',g:'Workspace',t:'Appearance',ic:'palette',d:'Light or dark, and the theme for each.',sections:[
  S('Mode','',[R({l:'Light or dark',d:'Follows your system’s setting, with the theme picked for each below.',hint:'Also the sun/moon button in the sidebar.',c:SEG([['Light','sun'],['Dark','moon'],['System','monitor']],2,1),kw:'theme dark light system'})]),
  S('Dark theme','Used while your Mac is dark.',[R({l:'Dark theme',nolab:true,stack:true,full:`<div class="thms">${DARK.map((t,i)=>thm(...t,i===2,i===0)).join('')}</div>`,kw:'theme colors catppuccin tokyo dracula nord gruvbox solarized one dark rose pine github'})],{hideRowLabel:true}),
  S('Light theme','Also from the command palette (⌘K, “Theme:”).',[R({l:'Light theme',nolab:true,stack:true,full:`<div class="thms">${LIGHT.map((t,i)=>thm(...t,i===0,i===0)).join('')}</div>`,kw:'theme colors latte day'})],{hideRowLabel:true}),
  S('Sidebar','',[
    R({l:'Group threads by',d:'Lifecycle: Ready, Working and Settled. Workspace: threads under each workspace.',c:SEG(['Lifecycle','Workspace'],0),kw:'sidebar sections'}),
    R({l:'Open sub-agents as panes',d:'Off: task agents run as headless sub-agents inside their task.',c:T(false),kw:'subagents'}),
    R({id:'settle',l:'Settle idle threads',d:'Threads nobody touched move to Settled. Working or asking threads stay.',c:T(true),kw:'auto-settle archive idle inactive'}),
    R({l:'Settle after',d:'How long a thread sits untouched first.',c:SEG(['1h','6h','24h','3d','7d'],2),dep:'settle',why:'Turn on “Settle idle threads” to change this',kw:'auto-settle duration hours days'})])
]},
{id:'browser',g:'Workspace',t:'Browser',ic:'globe',d:'Stream quality, frame rate, resolution and GPU acceleration.',sections:[
  S('Streaming','Applied immediately to open tabs.',[
    R({l:'Frame rate',d:'Auto follows the page’s paint rate. Lower caps save CPU and bandwidth.',c:SEG(['Auto','60 fps','30 fps','15 fps','10 fps'],2,0),kw:'fps framerate throttle'}),
    R({l:'Image quality',d:'JPEG quality for local browser frames. Higher is sharper.',c:STEP(75,'%',5,20,95,75),kw:'jpeg bitrate compression'}),
    R({l:'Resolution',d:'Auto matches your display (2× on Retina); 1× cuts pixel count by 4×.',c:SEG(['Auto','1×','1.5×','2×'],0),kw:'scale retina hidpi dpi'})]),
  S('Paired machines','Applied to remote browser tabs over Winfer Connect.',[
    R({l:'Remote quality',d:'Auto adapts to LAN and relay speed. Low, Medium and High pin it.',c:SEG(['Auto','Low','Medium','High'],0),kw:'relay lan stream adaptive'})]),
  S('Engine','Chromium launch flags for this machine’s browser.',[
    R({l:'Hardware acceleration',d:'GPU acceleration in headless Chromium. Turn off if pages glitch.',c:T(false,true),kw:'gpu graphics disable-gpu chromium'}),
    R({l:'Restart required',d:'Chromium still runs with the previous GPU setting. Restarting closes open tabs.',c:BTN('Restart browser',`line`),badge:TAG('Pending','warn'),kw:'restart'})])
]},
/* ---------------- Agents ---------------- */
{id:'agents',g:'Agents',t:'Agents',ic:'bot',d:'Your agents, new panes, the system prompt, tools and review.',tabs:[
 {t:'Your agents',cnt:6,dot:true,sections:[
  S('Installed','6 installed · 2 updates',[B(`<table class="tbl agt"><thead><tr><th>Agent</th><th>Version</th><th>Start model</th><th class="c" title="Auto-approve">Auto</th><th class="r" title="Default agent for new panes">Default</th></tr></thead><tbody>
   <tr class="def"><td><div class="who">${ptile('winfer',28)}<div><b>WinferCode</b> ${TAG('Recommended','acc')}<small class="lk">Interface, models &amp; context ›</small></div></div></td><td><span class="mono">0.1.101</span><div class="vs ok">${ic('check','ico xs')}Up to date</div></td><td>${SEL('Automatic',{w:150})}</td><td class="c"><span class="auto">${ic('shield','ico s')}</span></td><td class="r"><span class="star on">${ic('star','ico s')}</span></td></tr>
   <tr><td><div class="who">${ptile('claude',28)}<div><b>Claude Code</b></div></div></td><td><span class="mono">2.4.12</span><div class="vs"><span class="tag acc">${ic('download','ico xs')}2.5.0</span></div></td><td>${SEL('Opus 5.5',{w:150})}</td><td class="c"><span class="auto">${ic('shield','ico s')}</span></td><td class="r"><span class="star">${ic('star','ico s')}</span></td></tr>
   <tr><td><div class="who">${ptile('codex',28)}<div><b>Codex</b></div></div></td><td><span class="mono">0.98.0</span><div class="vs ok">${ic('check','ico xs')}Up to date</div></td><td>${SEL('CLI default',{w:150})}</td><td class="c"><span class="auto on">${ic('bolt','ico s')}</span></td><td class="r"><span class="star">${ic('star','ico s')}</span></td></tr>
   <tr><td><div class="who">${ptile('agy',28)}<div><b>Antigravity</b></div></div></td><td><span class="mono">1.6.2</span><div class="vs"><span class="spin" style="width:9px;height:9px"></span>Checking…</div></td><td>${SEL('CLI default',{w:150})}</td><td class="c"><span class="auto">${ic('shield','ico s')}</span></td><td class="r"><span class="star">${ic('star','ico s')}</span></td></tr>
   <tr><td><div class="who"><span class="tile lt" style="width:28px;height:28px;color:#f5b544">oc</span><div><b>OpenCode</b></div></div></td><td><span class="mono">0.15.3</span><div class="vs"><span class="tag acc">${ic('download','ico xs')}0.16.0</span></div></td><td><span class="muted">picks its own</span></td><td class="c"><span class="muted">—</span></td><td class="r"><span class="star">${ic('star','ico s')}</span></td></tr>
   <tr><td><div class="who"><span class="tile lt" style="width:28px;height:28px;color:#7ee787">π</span><div><b>Pi</b></div></div></td><td><span class="mono">0.9.1</span><div class="vs ok">${ic('check','ico xs')}Up to date</div></td><td>${SEL('CLI default',{w:150})}</td><td class="c"><span class="auto">${ic('shield','ico s')}</span></td><td class="r"><span class="star">${ic('star','ico s')}</span></td></tr>
   </tbody></table>`),
   B(`<p class="foot">${ic('bolt','ico xs')} Auto-approve skips permission prompts when the agent starts: only in sandboxes or on work you can undo. ★ sets the agent new panes start with.</p>`)],
   {r:`${BTN('Check for updates','',{icon:'refresh'})}${BTN('Update 2','pri')}`}),
  S('Available to install','Copy the command, run it in a terminal, then Check.',[B(`<div class="inst">
    <div class="ins"><span class="tile lt" style="color:#a0a0ff">Cu</span><div class="bd"><b>Cursor</b><code>curl -fsSL https://cursor.com/install | bash</code></div>${BTN('Copy','',{icon:'copy'})}</div>
    <div class="ins"><span class="tile lt">G</span><div class="bd"><b>Grok Build</b><code>npm install -g @xai/grok-build</code></div>${BTN('Copy','',{icon:'copy'})}</div>
    <div class="ins more"><span class="tile">${ic('puzzle','ico s')}</span><div class="bd"><b class="lk">More agents come from plugins ›</b></div></div></div>`)])]},
 {t:'New panes',sections:[
  S('Default agent','⌘T, splits and new windows start this agent.',[B(`<div class="picks" data-radio>${pick('winfer','WinferCode','recommended',true)}${pick('claude','Claude Code','installed')}${pick('codex','Codex','installed')}${pick('agy','Antigravity','installed')}${pick('oc','OpenCode','installed',false,{tile:'<span class="tile lt" style="color:#f5b544">oc</span>'})}${pick('π','Pi','installed',false,{tile:'<span class="tile lt" style="color:#7ee787">π</span>'})}${pick('Cu','Cursor','not installed',false,{off:true,tile:'<span class="tile lt" style="color:#a0a0ff">Cu</span>'})}${pick('G','Grok Build','not installed',false,{off:true})}${pick('','Shell','no agent',false,{tile:`<span class="tile">${ic('term','ico s')}</span>`})}</div>`),
    R({l:'When the default agent isn’t installed',d:'New panes start the first one installed.',c:`<span class="chain">${ptile('winfer',20)}WinferCode${ic('right','ico xs')}${ptile('claude',20)}Claude Code${ic('right','ico xs')}<span class="tile" style="width:20px;height:20px">${ic('term','ico xs')}</span>Shell</span>`,kw:'fallback'})]),
  S('This workspace','Saved for winfer only.',[R({l:'Always open new agents in their own worktree',d:'Each agent gets its own git worktree, so agents can’t overwrite each other’s files.',c:T(true),kw:'git worktree isolation'})],{r:TAG(ic('folder','ico xs')+'winfer')}),
  S('All workspaces','',[R({l:'Auto-clean merged worktrees',d:'Removes a task’s worktree once its branch is merged.',c:T(true),kw:'cleanup'})])]},
 {t:'System prompt',sections:[
  S('System prompt','Given to every agent when it starts or restarts. Changes apply to agents started after saving.',[
    R({l:'Prompt',d:'Default uses winfer’s built-in prompt; None starts agents without one.',c:SEG(['Default','Custom','None'],1,0),kw:'instructions'}),
    B(`<textarea class="ta mono" rows="6" placeholder="Optional instructions given to every agent…">Prefer small commits. Draft PRs only, keep descriptions concise.
Ask before deleting files or rewriting history.
Run the project's tests before you say you're done.</textarea><div class="tafoot"><span>3 lines · 164 characters</span><span class="sp"></span>${BTN('Discard','')}${BTN('Save','pri')}</div>`)])]},
 {t:'Tools',cnt:'2/6',sections:[
  S('Browser','Rarely used tools stay off, so they don’t spend context on every request.',[
    R({l:'Drag',d:'Drag and drop between elements.',c:T(false),kw:'tool'}),R({l:'Drop',d:'Drop files or data onto an element.',c:T(false),kw:'tool'}),
    R({l:'Emulate media',d:'Dark/light scheme, reduced motion or print.',c:T(true),kw:'tool'}),R({l:'Navigate back',d:'Go back in browser history.',c:T(true),kw:'tool'})]),
  S('Knowledge','From the knowledge-base plugin.',[R({l:'Explain node',d:'Explain a knowledge graph node.',c:T(false),kw:'tool graph'}),R({l:'Save answer',d:'Save an answer to graph memory.',c:T(false),kw:'tool graph'})])]},
 {t:'Review & progress',sections:[
  S('When an agent finishes','Checks that run on their own and land on the agent’s review card.',[
    R({l:'Run tests when an agent finishes',d:'The project’s tests, in the agent’s folder.',c:T(true),kw:'review ci'}),
    R({l:'Screenshot the dev server',d:'Shows the agent’s running app on its review card.',c:T(false),kw:'review preview'})]),
  S('Progress','',[
    R({id:'prog',l:'Estimate how far working agents are',d:'Asks the <span class="lk">AI model</span> how far each working agent is.',c:T(true),kw:'progress estimate'}),
    R({l:'Check every',d:'Agents whose output didn’t change are skipped, so idle panes cost nothing.',c:SEG(['30 s','1 min','2 min','5 min'],1),dep:'prog',why:'Turn on progress estimates to change this',kw:'interval'})])]}
]},
{id:'winfer-code',g:'Agents',t:'WinferCode',ic:'p-winfer',d:'winfer’s own agent: interface, model and context.',tabs:[
 {t:'Interface',sections:[
  S('Style','How new WinferCode panes look. Open panes keep the style they started with.',[B(`<div class="styles" data-radio>
    <div class="pick sty on"><div class="pv nat"><i></i><i></i><i class="s"></i><b></b></div><div><b>Native</b><small>Timeline, inline diffs, approvals</small></div><span class="radio on"></span></div>
    <div class="pick sty"><div class="pv tui"><i></i><i></i><i class="s"></i><b></b></div><div><b>Terminal (TUI)</b><small>The classic terminal UI</small></div><span class="radio"></span></div></div>`)]),
  S('Status line','',[R({l:'Context meter',d:'Click it for the breakdown.',c:T(true)}),R({l:'Session cost',d:'When the backend reports one.',c:T(true)}),R({l:'Tokens per second',d:'Next to the working indicator.',c:T(false)})]),
  S('Transcript','',[R({l:'Plan above the composer',d:'Todos and running sub-agents.',c:T(true),kw:'sub-agents subagents'}),R({l:'Show thinking',d:'Expanded, not collapsed.',c:T(false)}),R({l:'Live shell output',d:'Open while a command runs.',c:T(true)}),R({l:'Compact tool calls',d:'One live row, click to expand.',c:T(true)}),R({l:'Animated send button',d:'Its nebula drifts while working.',c:T(true)})]),
  S('Layout','',[R({l:'View width',d:'How wide the transcript and composer are. Narrow panes always fill themselves.',c:SEG(['Pane width','Centered','Wide'],1)}),R({l:'Text size',d:'Also ⌘+ / ⌘− in a WinferCode pane.',c:STEP(100,'%',5,80,150,100),kw:'font zoom'}),R({l:'Plan sidebar',d:'The plan sits on the right when the pane is wide enough.',c:T(true)})])]},
 {t:'Models',sections:[
  S('Main model','Plans the work, writes the important changes and checks what sub-agents bring back.',[
    R({l:'Model',d:'New sessions start with this.',hint:`Automatic → Claude Code`,c:SEL('Automatic',{icon:'spark'}),kw:'model llm /model'}),
    R({l:'Reasoning effort',d:'How long the model thinks before it answers.',c:SEG(['Default','Min','Low','Med','High','XHigh','Max'],4,0),kw:'thinking effort /effort'})],{r:'<kbd>/model</kbd><kbd>/effort</kbd>'}),
  S('Sub-agents','Explore the code, look things up and make small fixes on a cheaper model. One per backend.',[
    R({l:'ChatGPT',badge:'',d:'Sub-agents on your ChatGPT plan.',c:SEL('Same as main model',{w:170})+SEL('Default effort',{w:130}),kw:'subagent-model'}),
    R({l:'Claude Code',badge:TAG('active backend','acc'),d:'Sub-agents through your Claude login.',c:SEL('Sonnet 5.5',{w:170})+SEL('Low',{w:130}),kw:'subagent-model'}),
    R({l:'Codex',d:'Sub-agents through your Codex login.',c:SEL('Same as main model',{w:170})+SEL('Default effort',{w:130}),kw:'subagent-model'}),
    R({l:'Custom / local API',d:'Sub-agents on an endpoint from Custom APIs.',c:SEL('qwen3-coder (studio)',{w:170})+SEL('Default effort',{w:130}),kw:'subagent-model ollama'})],{r:'<kbd>/subagent-model</kbd>'})]},
 {t:'Permissions',sections:[
  S('Default mode','What new sessions may do without asking.',[B(`<div class="modes" data-radio>
    <div class="md"><i class="g"></i><b>Plan</b><small>read-only</small></div><div class="md"><i class="g"></i><b>Yolo plan</b><small>read-only, no asking</small></div><div class="md on"><i class="a"></i><b>Ask</b><small>asks first</small></div><div class="md"><i class="a"></i><b>Auto-edit</b><small>commands ask</small></div><div class="md"><i class="r"></i><b>Yolo</b><small>nothing asks</small></div></div>
    <div class="caps"><span>${ic('check','ico xs')}Read files <em class="ok">Allowed</em></span><span>${ic('alert','ico xs')}Edit files <em class="warn">Asks first</em></span><span>${ic('alert','ico xs')}Run commands <em class="warn">Asks first</em></span><span class="sp"></span><span class="muted">Asks before edits, commands and network access.</span></div>`)],{r:'<kbd>⇧</kbd><kbd>Tab</kbd> cycles it'}),
  S('Rules','',[
    R({l:'Auto-approve in panes',d:'Start WinferCode panes with --yolo, whatever the mode above.',c:T(false),kw:'yolo'}),
    R({l:'Always-allowed commands',d:'Commands starting with these never ask. ChatGPT account only.',c:`<span class="tagin"><span>cargo test<i>×</i></span><span>pnpm lint<i>×</i></span><span>git status<i>×</i></span><input placeholder="Add…"></span>`,kw:'allowlist'}),
    R({l:'Resume after usage limits',d:'When every account is out of usage, wait for the reset, then continue.',c:T(true),kw:'limit retry'})])]},
 {t:'Efficiency',sections:[
  S('Context compaction','How full the context window gets before WinferCode makes room.',[B(`<div class="cmp"><div class="bar"><i class="m" style="left:60%"><b>60%</b></i><i class="f" style="left:85%"><b>85%</b></i></div><div class="ax"><span>0%</span><span>How full the context window is</span><span>100%</span></div></div>`),
    R({l:'Micro-compact',d:'Trims old tool output and file contents.',c:`<span class="pct warn">60%</span>`+T(true)}),R({l:'Full compact',d:'Summarizes the conversation.',c:`<span class="pct acc">85%</span>`+T(true)})],{r:'Drag the markers · <kbd>/compaction</kbd>'})]},
 {t:'Custom APIs',cnt:2,sections:[
  S('Endpoints','Cloud providers (Anthropic, OpenAI, OpenRouter, …) or local servers (Ollama, LM Studio, vLLM, llama.cpp).',[B(`<div class="eps">
    ${OR({cls:'sel',tile:`<span class="tile">${ic('api','ico s')}</span>`,name:'OpenRouter',badges:TAG('312 models')+TAG('Enabled','ok'),sub:'<span class="mono">https://openrouter.ai/api/v1</span>',right:ic('right','ico s')})}
    ${OR({tile:`<span class="tile">${ic('server','ico s')}</span>`,name:'Ollama on studio',badges:TAG('9 models')+TAG('Enabled','ok'),sub:'<span class="mono">http://studio.local:11434</span>',right:ic('right','ico s')})}
    ${OR({dim:true,tile:`<span class="tile">${ic('server','ico s')}</span>`,name:'LM Studio',badges:TAG('Off'),sub:'<span class="mono">http://127.0.0.1:1234</span>',right:ic('right','ico s')})}</div>`)],{r:`${TAG('2 active · 321 models')}${BTN('Add API','',{icon:'plus'})}`}),
  S('OpenRouter','The selected endpoint.',[
    R({l:'Name',c:INP('Name','OpenRouter',{w:240})}),
    R({l:'Endpoint URL',c:INP('https://…','https://openrouter.ai/api/v1',{mono:true,w:280}),kw:'url base'}),
    R({l:'API key',d:'Saved in the keychain.',c:INP('sk-…','sk-or-v1-a8f2e91c',{pw:true,w:180,mono:true})+BTN('Test'),hint:`<span class="ok mono">✓ 312 models · 184 ms</span>`,kw:'token secret'}),
    R({l:'API format',d:'Auto picks it from the URL: Chat completions here.',c:SEG(['Auto','Anthropic','Responses','Chat','Gemini'],0),kw:'anthropic openai'}),
    R({l:'Context window',d:'For the context meter and compaction. Empty: what the server reports.',c:INP('Server default','',{w:120})}),
    R({l:'Web search',d:'Gives the models a web_search tool when the server searches the web.',c:T(false)})]),
  S('Thinking levels','As the chat template names them.',[B(`<div class="lvls"><span><b>low</b><input value="2k"></span><span><b>medium</b><input value="8k"></span><span><b>high</b><input placeholder="No cap"></span><span class="add">${ic('plus','ico xs')}level</span></div>`),
    R({l:'Send level to chat template',d:'As chat_template_kwargs.reasoning_effort (llama.cpp, oMLX, MLX).',c:T(true),kw:'thinking reasoning'})])]},
 {t:'MCP servers',sections:[
  S('Servers','Extra MCP servers for every backend.',[B(`${OR({tile:`<span class="tile">${ic('lock','ico s')}</span>`,name:'winfer',badges:TAG('built in'),sub:'Panes, the browser, secrets and notifications. Added automatically in panes.'})}
    ${OR({tile:`<span class="tile">${ic('branch','ico s')}</span>`,name:'github',badges:TAG('1 env var'),sub:'<span class="mono">npx -y @modelcontextprotocol/server-github</span>',right:`<button class="btn i sm">${ic('more','ico s')}</button>`})}
    ${OR({tile:`<span class="tile">${ic('layers','ico s')}</span>`,name:'postgres',badges:TAG('2 env vars'),sub:'<span class="mono">uvx mcp-server-postgres --readonly</span>',right:`<button class="btn i sm">${ic('more','ico s')}</button>`})}
    ${ADD('Add server','A name and the command that starts it')}`)],{r:SEG(['List','JSON'],0)})]}
]},
{id:'home',g:'Agents',t:'Home',ic:'dash',d:'The orchestrator above every workspace: models, task agent, launch and brief.',sections:[
  S('Orchestrators','winfer code sessions with full access.',[
    R({l:'Home’s model',d:'A winfer code model. Empty uses winfer code’s default.',c:INP('winfer code default','claude/opus',{mono:true,w:200}),kw:'orchestrator'}),
    R({l:'Task orchestrators’ model',d:'For tasks with their own orchestrator, here and on paired machines.',c:INP('winfer code default','',{mono:true,w:200}),kw:'orchestrator'}),
    R({l:'Conversation',d:'Running; it remembers what you asked, also after a restart.',c:BTN('New chat')})]),
  S('Task agent','What tasks start.',[B(`<div class="picks" data-radio>${pick('','Orchestrator picks','per task',true,{tile:`<span class="tile">${ic('spark','ico s')}</span>`})}${pick('winfer','WinferCode','installed')}${pick('claude','Claude Code','installed')}${pick('codex','Codex','installed')}${pick('G','Grok Build','not installed',false,{off:true})}</div>`),
    B(`<p class="foot">Home’s orchestrators choose an agent for each task. Say “use Codex for this” to override it once.</p>`)]),
  S('Memory','What Jarvis remembers.',[R({l:'Memory files',d:'Plain Markdown you can edit; your edits win. Say “forget that” to delete.',c:BTN('Open memory'),kw:'remember'})]),
  S('Launch','',[R({l:'Open on Home',d:'Start winfer on Home instead of the last workspace.',c:T(false)}),R({l:'Brief when I’m back',d:'After a while away, the orchestrator sums up what happened.',c:T(true),kw:'summary'})])
]},
/* ---------------- AI & voice ---------------- */
{id:'accounts',g:'AI & voice',t:'Accounts',ic:'users',d:'Sign-ins and the accounts winfer switches between.',sections:[
  S('','',[B(`<div class="twonote"><div>${ic('refresh','ico s')}<span><b>Runs out? Next account.</b> Agents move down the list and continue their session.</span></div><div>${ic('users','ico s')}<span><b>Only the sign-in is separate.</b> Sessions, settings and skills are shared.</span></div></div>`)],{bare:true}),
  S('Claude Code','3 accounts · 2 ready',[B(`<div class="accts">
    <div class="acct">${num(1,true)}<div class="who"><b>ricky@personal</b><small>${TAG('Default sign-in')}</small></div><div class="lims">${lim('5h',66,'34% left','11:40')}${lim('Week',39,'61% left','Mon')}</div><div class="acts"><button class="btn i sm" title="Use earlier">${ic('up','ico s')}</button><button class="btn i sm" title="More">${ic('more','ico s')}</button>${mini(true)}</div></div>
    <div class="acct">${num(2)}<div class="who"><b>ricky@work-account-with-a-long-name</b><small><span class="mono">account-2</span></small></div><div class="lims">${lim('5h',12,'88% left','13:05')}${lim('Week',8,'92% left','Thu')}</div><div class="acts"><button class="btn i sm">${ic('up','ico s')}</button><button class="btn i sm">${ic('more','ico s')}</button>${mini(true)}</div></div>
    <div class="acct out">${num(3)}<div class="who"><b>side-project</b><small><span class="mono">account-3</span></small></div><div class="lims st2">${TAG('Out of usage · resets 10:52','bad')}${BTN('Try again now','')}</div><div class="acts"><button class="btn i sm">${ic('up','ico s')}</button><button class="btn i sm">${ic('more','ico s')}</button>${mini(false)}</div></div>
    <p class="foot">↳ Now using <b>ricky@personal</b></p></div>`)],{r:`${BTN('Refresh usage','',{icon:'refresh'})}${BTN('Add account','line',{icon:'plus'})}`,icon:'p-claude'}),
  S('Codex','1 account · 1 ready',[B(`<div class="accts"><div class="acct">${num(1,true)}<div class="who"><b>ricky</b><small>${TAG('Default sign-in')}</small></div><div class="lims st2"><span class="spin" style="color:var(--subtle)"></span><span class="muted">Refreshing usage…</span></div><div class="acts"><button class="btn i sm">${ic('more','ico s')}</button>${mini(true)}</div></div></div>`)],{r:BTN('Add account','line',{icon:'plus'}),icon:'p-codex'}),
  S('Antigravity','1 account · not signed in',[B(`<div class="accts"><div class="acct">${num(1)}<div class="who"><b>ricky</b><small>${TAG('Default sign-in')}</small></div><div class="lims st2">${TAG('Not signed in','warn')}${BTN('Sign in','line')}</div><div class="acts"><button class="btn i sm">${ic('more','ico s')}</button>${mini(true)}</div></div></div>`)],{r:BTN('Add account','line',{icon:'plus'}),icon:'p-agy'}),
  S('Other machines','Sign them in with your accounts here; refreshes flow both ways.',[B(`${OR({tile:`<span class="tile">${ic('server','ico s')}</span>`,name:'studio',badges:TAG('Server'),sub:'All 4 sign-ins kept in step',right:BTN('Sync again')})}${OR({dim:true,tile:`<span class="tile">${ic('laptop','ico s')}</span>`,name:'mbp-work',sub:'Offline',right:BTN('Sync 4 sign-ins','line',{dis:true})})}`),
    B(`<p class="foot">${ic('lock','ico xs')} Sent end-to-end encrypted. The machine can use these sign-ins, so only sync to machines you trust.</p>`)])
]},
{id:'ai',g:'AI & voice',t:'Smart features',ic:'spark',d:'The model winfer uses for summaries, titles and progress.',sections:[
  S('What it writes','',[B(`<div class="writes"><div><b>Progress estimates</b><small>How far each working agent is, on its pane</small></div><div><b>Review summaries</b><small>What an agent changed, on its review card</small></div><div><b>Titles &amp; short texts</b><small>Pane and chat titles, and the like</small></div></div>`)]),
  S('Runs on','Automatic order: ChatGPT → Codex → Claude Code.',[B(`<div class="picks two" data-radio>${pick('','ChatGPT','Your Plus or Pro plan. No API key.',true,{radio:true,tile:`<span class="tile lt" style="color:#10a37f">GP</span>`})}${pick('codex','Codex','Headless, with your Codex login.',false,{radio:true})}${pick('claude','Claude Code','Headless, with your Claude login.',false,{radio:true})}${pick('','Off','No progress estimates or review summaries.',false,{radio:true,tile:`<span class="tile">${ic('x','ico s')}</span>`})}</div>`)]),
  S('ChatGPT account','Runs on your ChatGPT plan’s usage.',[
    R({l:'ricky@perlick.dev',badge:TAG('signed in','ok'),d:'Set a weekly limit or disconnect winfer in ChatGPT’s settings.',c:BTN('Test connection')+BTN('Sign out',''),hint:`<span class="ok">${ic('check','ico xs')}Connected in 412 ms</span>`,kw:'openai login'}),
    R({l:'Model',d:'From your plan’s models.',c:SEL('gpt-6-luna (default)'),kw:'model'})])
]},
{id:'voice',g:'AI & voice',t:'Voice',ic:'mic',d:'Talk to your agents, and have them talk back.',sections:[
  S('','',[B(`<div class="hero"><span class="tile big">${ic('wave')}</span><div><b>Jarvis</b> ${status('ok','ready')}<small>Hears you, answers aloud and operates winfer. Start it with “Hey Jarvis”, the wave button in the title bar or <kbd>⌥</kbd><kbd>Space</kbd>.</small></div></div>`)],{bare:true}),
  S('Listen','Your microphone, the wake phrase, the shortcut.',[
    R({l:'Microphone',d:'Speak to see the input level.',c:`<span class="lvl">${Array.from({length:18},(_,i)=>`<i style="height:${[3,5,8,12,9,6,10,14,11,7,5,8,6,4,3,3,2,2][i]}px"></i>`).join('')}</span>`+SEL('MacBook Pro Microphone',{w:200})+BTN('Test'),kw:'mic input device'}),
    R({id:'lmode',l:'Listening',d:'Say the phrase, then what you need. Nothing is sent until you say it.',c:SEG(['Push to talk','Wake phrase','Continuous'],1),kw:'wake hotword'}),
    R({l:'Wake phrase',d:'Two words or more work best.',c:INP('Hey Jarvis','Hey Jarvis',{w:200}),kw:'hotword'}),
    R({l:'How readily Jarvis answers',d:'Reserved needs a clearer request than Open.',c:SEL('Normal (0.85)',{w:160}),dis:true,why:'Only when listening is Continuous',kw:'sensitivity threshold'}),
    R({l:'Pause before sending',d:'How long you can stop to think before a request is sent.',c:SEL('1.2 s',{w:110}),kw:'silence'}),
    R({l:'Shortcut',d:'Starts or stops a conversation from anywhere in winfer.',c:'<span class="kbdset"><kbd>⌥</kbd><kbd>Space</kbd></span>'+BTN('Change',''),kw:'hotkey'})]),
  S('Speech to text','',[B(`<div class="picks two" data-radio>${pick('','On this device','No audio leaves the machine',true,{radio:true,tile:`<span class="tile">${ic('laptop','ico s')}</span>`})}${pick('','OpenAI transcription','Better with mixed languages; billed to the API account',false,{radio:true,tile:`<span class="tile lt" style="color:#10a37f">AI</span>`})}</div>`),
    R({l:'Speech language',d:'Auto recognises both and switches per sentence.',c:SEL('Auto (Deutsch / English)'),kw:'language german english'}),
    R({l:'OpenAI API key',d:'Saved in the keychain.',c:INP('sk-…','',{w:200,pw:true}),dis:true,why:'Only for OpenAI transcription',kw:'key secret'})]),
  S('Speak','Fish Audio, or a voice on this computer.',[
    R({l:'Voice engine',c:SEG(['Fish Audio','On this computer'],0),kw:'tts text to speech'}),
    R({l:'Fish Audio API key',badge:TAG('Saved in the keychain'),c:INP('Key','••••••••••••',{w:160,pw:true})+BTN('Replace',''),kw:'fish key secret'}),
    R({l:'Voice',d:'The voice Jarvis answers with.',c:SEL('Jarvis — calm (en)'),kw:'fish model'}),
    R({l:'German voice',d:'Used when Jarvis answers in German.',c:INP('Same as Voice','',{w:200})}),
    R({l:'Test',c:BTN('Test English',`line`,{icon:'speaker'})+BTN('Test German',`line`,{icon:'speaker'})})]),
  S('Speak up on its own','',[
    R({l:'Spoken updates',d:'A short sentence when a task is done, needs you or failed.',c:T(true),kw:'notifications announce'}),
    R({l:'Quiet during Do Not Disturb or a Focus',c:T(true),kw:'dnd'}),
    R({l:'Quiet in calls, screen sharing and presentations',c:T(true),kw:'meeting'}),
    R({l:'Remind me before calendar events',d:'Needs calendar access.',c:T(false),kw:'calendar'})]),
  S('Alles lokal','Everything on your own machines.',[
    R({id:'lokal',l:'Alles lokal',d:'Speech, Jarvis’s voice and a local model on this computer; no requests to the internet.',c:T(false),kw:'local offline privacy'}),
    R({l:'Local model',d:'A model id as the server lists it. Empty: its first.',c:INP('The server’s first model','',{w:200,mono:true}),dep:'lokal',why:'Turn on Alles lokal to pick a model',kw:'ollama'})])
]},
{id:'jarvis',g:'AI & voice',t:'Jarvis',ic:'shield',d:'What Jarvis observes and never touches, its permissions and what it did.',sections:[
  S('Watching','On this Mac only; nothing observed goes to a model unless you ask about it.',[
    R({l:'Observe',d:'What Jarvis looks at while you work.',c:BTN('Pause'),kw:'screen watch'}),
    R({l:'Keep observations',d:'Older ones are deleted.',c:SEL('7 days',{w:120})}),
    R({l:'Forget everything you saw',d:'Deletes every observation and suggestion.',c:BTN('Forget…','danger')}),
    B(`<div class="empty sm">${ic('eye','ico')}<b>Nothing waits</b>What Jarvis would remember from the screen shows here, and is only remembered if you keep it.</div>`)]),
  S('Acting','How Jarvis operates other apps.',[R({l:'Act without asking',d:'Clicks and typing in apps that aren’t on the list below.',c:T(false)}),R({l:'Pause when I use mouse or keyboard',c:T(true)})]),
  S('Never touch','Apps and sites Jarvis never operates, also not with your yes.',[B(`${OR({tile:`<span class="tile">${ic('key','ico s')}</span>`,name:'1Password',sub:'Passwords · default',right:BTN('Remove','',{icon:'trash'})})}${OR({tile:`<span class="tile">${ic('lock','ico s')}</span>`,name:'Banking sites',sub:'bank.example · added by you',right:BTN('Remove','',{icon:'trash'})})}${ADD('Add app or website','Bundle id (com.example.app) or domain (bank.example)')}`)]),
  S('Permissions','Held by the desktop helper, not by winfer.',[
    R({l:'Desktop helper',d:'Running (pid 4182)',c:BTN('Refresh')}),
    R({l:'Accessibility',c:TAG('Allowed','ok')+BTN('System Settings','')}),R({l:'Screen Recording',c:TAG('Allowed','ok')+BTN('System Settings','')}),
    R({l:'Calendar',c:TAG('Not asked yet')+BTN('Ask','line')}),R({l:'Automation',c:TAG('Asked per app')+BTN('System Settings','')})]),
  S('Action log','Newest first.',[B(`<div class="empty sm">${ic('list','ico')}<b>Nothing yet</b>What Jarvis does in desktop mode, and what it was refused, shows here.</div>`)])
]},
/* ---------------- Extensions ---------------- */
{id:'plugins',g:'Extensions',t:'Plugins',ic:'puzzle',d:'Panels, tools and agents others built for winfer.',acts:`<span class="meta">${ic('refresh','ico xs')}Store checked 4m ago</span>`,tabs:[
 {t:'Installed',cnt:4,dot:true,sections:[
  S('','',[B(`<div class="banner">${ic('download','ico s')}<span>An update for <b>Knowledge base</b> is available.</span><span class="sp"></span>${BTN('Update','pri')}</div>`),
    B(`<div class="lbar">${INP('Search installed plugins','',{icon:'search',w:260})}<span class="muted">3 of 4 on</span></div>`),
    B(`${OR({tile:`<span class="tile">${ic('layers','ico s')}</span>`,name:'Knowledge base',badges:`<span class="mono muted">0.4.1</span>${TAG('↑ 0.5.0','acc')}`,sub:'Builds a knowledge graph of your project and answers questions about it.',extra:`<div class="chips"><span>2 tools</span><span>1 panel</span></div>`,right:`${BTN('Update','')}<button class="btn i sm">${ic('more','ico s')}</button>${T(true)}`})}
       ${OR({tile:`<span class="tile lt" style="color:#7c8cff">L</span>`,name:'Linear',badges:'<span class="mono muted">1.2.0</span>',sub:'Your Linear issues in a panel; start an agent on one with a click.',extra:`<div class="chips"><span>1 panel</span><span>1 agent</span><span class="w">runs code</span></div>`,right:`<button class="btn i sm">${ic('more','ico s')}</button>${T(true)}`})}
       ${OR({tile:`<span class="tile lt">Fx</span>`,name:'Figma bridge',badges:`<span class="mono muted">0.0.3</span>${TAG('local')}`,sub:'Pulls frames from Figma into the agent’s context.',extra:`<div class="err">${ic('alert','ico xs')}Couldn’t start: <span class="mono">node</span> not found on PATH</div>`,right:`${TAG('Error','bad')}<button class="btn i sm">${ic('more','ico s')}</button>${T(true)}`})}
       ${OR({dim:true,tile:`<span class="tile lt">P</span>`,name:'Pomodoro',badges:'<span class="mono muted">2.0.1</span>',sub:'A focus timer in the title bar that pauses spoken updates.',right:`<button class="btn i sm">${ic('more','ico s')}</button>${T(false)}`})}`)],{bare:true})]},
 {t:'Discover',cnt:12,sections:[
  S('','',[B(`<p class="foot">${ic('shield','ico xs')} Plugins run their own code with full access to your files, terminals and network. Install only plugins you trust.</p>`),
   B(`<div class="lbar">${INP('Search the store','',{icon:'search',w:260})}<span class="fchips"><span class="on">All</span><span>panels</span><span>agents</span><span>git</span><span>design</span></span><span class="sp"></span><span class="muted">12 of 12</span></div>`),
   B(`<div class="cards">${[['Sentry','getsentry','1.4.0','Errors from your projects in a panel; hand one to an agent to fix.',['panels','debug'],'S','#a78bfa'],['Vercel deploys','vercel','0.9.2','Preview deployments per branch, with logs, next to the pane that made them.',['deploy'],'▲',''],['Postgres explorer','pgx-tools','0.6.0','Browse tables and run read-only queries; gives agents a schema tool.',['data','tools'],'Pg','#5b8def'],['Docker','docker','1.1.3','Containers and their logs; restart one from the title bar.',['devops'],'D','#3b9eff'],['Jira','atlassian-labs','0.3.0','Issues and sprints; start a task from an issue with its description as the brief.',['issues'],'J','#4c9aff'],['A plugin with a very long name that needs to truncate nicely','someone-with-a-long-handle','0.0.1','No description.',[],'?','']].map(([n,a,v,d,tags,l,col])=>`<div class="lcard"><div class="top"><span class="tile lt" ${col?`style="color:${col}"`:''}>${l}</span><div class="ell"><b class="ell">${n}</b><small class="ell">by ${a} · ${v}</small></div></div><p>${d}</p><div class="ft">${tags.map(t=>`<span class="mono">${t}</span>`).join(' · ')}<span class="sp"></span>${BTN('Install','line')}</div></div>`).join('')}</div>`)],{bare:true})]},
 {t:'Options',sections:[
  S('Title bar','',[R({l:'Hide names on plugin tabs',d:'Plugin pages in the title bar show just their icon. Hover a tab to see its name.',c:T(false)}),
    B(`<div class="tbprev"><span class="on">Panes</span><span>${ic('layers','ico xs')}Knowledge base</span><span><b style="color:#7c8cff">L</b>Linear</span><small>title bar preview</small></div>`)]),
  S('Your own plugins','Build one, or try a plugin that isn’t in the store.',[R({l:'Plugins folder',d:'<span class="mono">~/Library/Application Support/winfer/plugins</span>',badge:TAG('1 local'),c:BTN('Open folder')+BTN('Reload','',{icon:'refresh'})}),
    B(`<ol class="steps"><li><span>Add a folder with a <span class="mono">plugin.json</span> to the plugins folder.</span></li><li><span>It shows up under Installed with a “local” badge, off.</span></li><li><span>Turn it on. After editing it, press Reload.</span></li></ol>`)])]}
]},
{id:'skills',g:'Extensions',t:'Skills',ic:'wand',d:'Reusable instructions every agent can load.',tabs:[
 {t:'Installed',cnt:5,dot:true,sections:[
  S('Install for','New installs and “Add to…” go to these agents.',[B(`<div class="fchips cbs"><span class="on">${CB(true)}${ic('p-claude','ico s')}Claude Code</span><span class="on">${CB(true)}${ic('p-codex','ico s')}Codex</span><span class="on">${CB(true)}${ic('p-winfer','ico s')}WinferCode</span><span class="nf">${CB(false)}${ic('p-agy','ico s')}Antigravity · not found</span></div><p class="foot" style="margin-top:8px">Codex, OpenCode, Cursor and other agents also read the shared <span class="mono">.agents</span> folder.</p>`)]),
  S('Installed','',[B(`<div class="lbar">${INP('Search installed skills','',{icon:'search',w:260})}<span class="sp"></span>${BTN('Update all','line')}</div>`),
    B(`${[['caveman-explore','Read-only repository explorer for cold-start orientation and broad localization.','from JuliusBrussee/caveman',['claude','codex','winfer'],0],['pdf','Read, fill and create PDF files, including forms and tables.','from anthropics/skills',['claude','winfer'],1],['frontend-design','Distinctive, production-grade interfaces that avoid generic looks.','from anthropics/skills',['claude'],0],['graphify','Turns any input into a knowledge graph.','added by hand',['claude'],0],['release-notes','Writes release notes from merged PRs since the last tag.','in the project',['codex','winfer'],0]].map(([n,d,src,ag,up])=>OR({tile:`<span class="tile">${ic('wand','ico s')}</span>`,name:n,badges:up?TAG('update available','acc'):'',sub:d,extra:`<div class="chips">${ag.map(a=>`<span>${ic(PROV[a][0],'ico xs')}${PROV[a][1]}</span>`).join('')}<span class="dash">+ Antigravity</span><span class="src">${src}</span></div>`,right:`${up?BTN('Update',''):''}<button class="btn i sm" title="Remove skill">${ic('trash','ico s')}</button>`})).join('')}`)],{r:'5 skills'})]},
 {t:'Discover',cnt:20,sections:[
  S('','',[B(`<p class="foot">${ic('info','ico xs')} Every folder with a SKILL.md in a GitHub repo is a skill. Install them from repos you trust.</p>`),
   B(`<div data-tabs><div class="srcs"><span data-ti class="on"><b class="lt">A</b>Anthropic<em>14</em></span><span data-ti><b class="lt">C</b>Caveman<em>6</em></span><span data-ti><b class="lt">a</b>acme/agent-skills<i>×</i></span><label class="inp" style="width:200px">${ic('plus','ico s')}<input placeholder="owner/repo or URL"></label></div>
     <div class="tpane on"><div class="cards">${[['skill-creator','skills/skill-creator · 4 files','Create new skills, improve them and measure how they perform.','Installed'],['pdf','skills/pdf · 9 files','Read, fill and create PDF files, including forms.','For Claude Code, WinferCode'],['xlsx','skills/xlsx · 6 files','Spreadsheets with formulas, formatting and charts.',''],['webapp-testing','skills/webapp-testing · 3 files','Test local web apps with Playwright and screenshots.',''],['mcp-builder','skills/mcp-builder · 7 files','Guide for building high-quality MCP servers.',''],['brand-guidelines','skills/brand-guidelines · 2 files','Applies a brand’s colours and typography to artifacts.','']].map(([n,p,d,s])=>`<div class="lcard"><div class="top"><span class="tile">${ic('wand','ico s')}</span><div class="ell"><b>${n}</b><small class="mono ell">${p}</small></div></div><p>${d}</p><div class="ft">${s?`<span class="ok">${ic('check','ico xs')} ${s}</span>`:''}<span class="sp"></span>${s==='Installed'?BTN('Install for more',''):BTN('Install','line')}</div></div>`).join('')}</div></div>
     <div class="tpane"><div class="cards">${['caveman-explore','caveman-fix','caveman-plan'].map(n=>`<div class="lcard"><div class="top"><span class="tile">${ic('wand','ico s')}</span><div><b>${n}</b><small class="mono">skills/${n} · 2 files</small></div></div><p>Terse, token-cheap ${n.split('-')[1]} for agents.</p><div class="ft"><span class="sp"></span>${BTN('Install','line')}</div></div>`).join('')}</div></div>
     <div class="tpane"><div class="loading">${ic('branch','ico s')}<span class="spin"></span>Reading the repo…</div><div class="cards">${'<div class="lcard sk-card"><div class="top"><span class="tile sk"></span><div style="flex:1"><div class="sk" style="width:60%"></div><div class="sk" style="width:40%;margin-top:6px;height:8px"></div></div></div><div class="sk" style="width:92%"></div><div class="sk" style="width:70%"></div><div class="ft"><span class="sp"></span><span class="sk" style="width:64px;height:28px"></span></div></div>'.repeat(4)}</div></div></div>`)],{bare:true})]}
]},
/* ---------------- System ---------------- */
{id:'usage',g:'System',t:'Usage & limits',ic:'chart',d:'Plan limits, spend and warnings.',acts:`<span class="meta">updated 1m ago</span><button class="btn i sm" title="Refresh">${ic('refresh','ico s')}</button>`,tabs:[
 {t:'Limits',sections:[
  S('','',[B(`<p class="intro">What’s left of each plan’s limits, like the rings in the title bar. Dashed lines project the current pace to the reset.</p>`)],{bare:true}),
  S('Claude Code','3 accounts',[B(LIMCHART('claude',[[34,61],[88,92],[0,40]],['ricky@personal','ricky@work','side-project']))],{icon:'p-claude',r:`<span class="nowl">5h <b>41% left</b></span><span class="nowl">Week <b>64% left</b></span>`}),
  S('Codex','ricky',[B(LIMCHART('codex',[[72,40]],['ricky']))],{icon:'p-codex',r:`<span class="nowl">5h <b>72% left</b></span><span class="nowl">Week <b>40% left</b></span>`}),
  S('Antigravity','ricky',[B(LIMCHART('agy',[[18,53]],['ricky']))],{icon:'p-agy',r:`<span class="nowl warn">5h <b>18% left</b></span><span class="nowl">Week <b>53% left</b></span>`}),
  S('','',[B(`<p class="foot">Extra accounts and the order agents fail over in are under <span class="lk" data-go="accounts">Accounts →</span></p>`)],{bare:true})]},
 {t:'Spend',sections:[
  S('','',[B(`<div class="lbar">${SEG(['24 h','7 d','14 d','30 d','90 d'],2)}<span class="sp"></span><span class="lgd"><span><i style="background:var(--c-claude)"></i>Claude Code</span><span><i style="background:var(--c-codex)"></i>Codex</span><span><i style="background:var(--c-agy)"></i>Antigravity</span></span></div>`),
   B(`<div class="stats"><div class="stat"><small>Estimated API cost</small><b>$61.20</b><span>−12% vs previous 14 days</span></div><div class="stat"><small>Tokens</small><b>27.4M</b><span>↑ 24.7M in · ↓ 1.1M out</span></div><div class="stat"><small>Cache hit</small><b>87%</b><span>142M read · 5.5M written</span></div><div class="stat"><small>Calls</small><b>2,246</b><span>8 failed</span></div></div>`),
   B(usageChart(14),true)],{bare:true}),
  S('Models','At API prices. On a subscription you don’t pay this; it shows what the plan saves.',[B(`<table class="tbl nums"><thead><tr><th>Model</th><th class="r">Input</th><th class="r">Output</th><th class="r">Cache read</th><th class="r">Cache write</th><th class="r">Cost</th></tr></thead><tbody>
   <tr><td class="n"><span class="mc">${ic('p-claude','ico s')}Opus 5.5</span></td><td class="r">14.2M</td><td class="r">612k</td><td class="r">96.1M</td><td class="r">3.1M</td><td class="r n">$38.40</td></tr>
   <tr><td class="n"><span class="mc">${ic('p-claude','ico s')}Sonnet 5.5</span></td><td class="r">6.8M</td><td class="r">301k</td><td class="r">31.0M</td><td class="r">1.4M</td><td class="r n">$12.10</td></tr>
   <tr><td class="n"><span class="mc">${ic('p-codex','ico s')}gpt-6</span></td><td class="r">2.9M</td><td class="r">144k</td><td class="r">11.8M</td><td class="r">0.7M</td><td class="r n">$7.90</td></tr>
   <tr><td class="n"><span class="mc">${ic('p-agy','ico s')}Gemini 3.5 Pro</span></td><td class="r">0.8M</td><td class="r">58k</td><td class="r">3.1M</td><td class="r">0.3M</td><td class="r n">$2.80</td></tr>
   <tr class="tot"><td class="n">Total</td><td class="r">24.7M</td><td class="r">1.1M</td><td class="r">142M</td><td class="r">5.5M</td><td class="r n">$61.20</td></tr></tbody></table>`)]),
  S('On panes','',[R({l:'Show task cost on panes',d:'Each agent shows what its task has cost so far, at API prices.',c:T(true),kw:'cost spend price'})])]},
 {t:'Tools',sections:[
  S('','',[B(`<p class="intro">Tool calls and shell commands from Claude Code and Codex’s logs: how often each ran, how many failed and how long they took.</p>`),
   B(`<div class="stats"><div class="stat"><small>Tool calls</small><b>8,412</b><span>14 days</span></div><div class="stat"><small>Failed</small><b>61</b><span>0.7%</span></div><div class="stat"><small>Time in tools</small><b>3h 12m</b><span>avg 1.4 s</span></div><div class="stat"><small>Tokens (est.)</small><b>9.8M</b><span>in and out of context</span></div></div>`)],{bare:true}),
  S('Tool calls','',[B(`<table class="tbl nums"><thead><tr><th>Name</th><th class="r">Calls</th><th class="r">Failed</th><th class="r">Time · avg</th><th class="r">Max</th></tr></thead><tbody>
   <tr><td class="n mono">Read</td><td class="r">3,104</td><td class="r">4</td><td class="r">0.1 s</td><td class="r">2.3 s</td></tr><tr><td class="n mono">Bash</td><td class="r">2,288</td><td class="r bad">41</td><td class="r">3.9 s</td><td class="r">4m 10s</td></tr><tr><td class="n mono">Edit</td><td class="r">1,530</td><td class="r">12</td><td class="r">0.2 s</td><td class="r">1.1 s</td></tr><tr><td class="n mono">Grep</td><td class="r">1,201</td><td class="r">2</td><td class="r">0.3 s</td><td class="r">6.0 s</td></tr><tr><td class="n mono">WebSearch</td><td class="r">289</td><td class="r">2</td><td class="r">2.1 s</td><td class="r">11 s</td></tr></tbody></table>`)],{r:SEG(['Calls','Failed','Time'],0)})]}
]},
{id:'mobile',g:'System',t:'Mobile',ic:'smartphone',d:'Watch and steer agents from your phone.',sections:[
  S('Pair a phone','Notified when one finishes or asks · read its thread · answer it.',[B(`<div class="pair">${qr(11)}<div class="pr"><ol class="steps"><li class="done"><span><b>Scan the code with your phone’s camera</b></span></li><li><span><b>Open the page and add it to your Home Screen</b></span></li><li><span><b>Allow notifications</b>On iPhone they need iOS 16.4 or later and the Home Screen app.</span></li></ol>
   <div class="pstat"><span class="spin" style="color:var(--accent)"></span>Waiting for your phone…<span class="sp"></span><span class="tnum">expires in 4:32</span>${BTN('Copy link','',{icon:'link'})}</div>
   <p class="foot warn">${ic('alert','ico xs')} The code holds the key to your agents: don’t share it. It works once.</p></div></div>`)],{r:`${ic('lock','ico xs')}End-to-end encrypted ${BTN('New code','line')}`}),
  S('Paired phones','1 phone',[B(`${OR({tile:`<span class="tile">${ic('smartphone','ico s')}</span>`,name:'Ricky’s iPhone',sub:`${status('ok','Open now')} · notifications on`,right:BTN('Unpair','danger')})}`)]),
  S('Your servers','Phones paired with a server directly.',[B(`<div class="empty sm">${ic('server','ico')}<b>No servers yet</b>Pair a server under Connect; a phone paired with it follows its agents with this machine off.<button class="btn line" data-go="connect">Open Connect</button></div>`)]),
  S('Relay','',[R({l:'Relay URL',badge:TAG('Connected','ok'),d:'Where your phone and this Mac meet. Traffic is end-to-end encrypted.',c:INP('wss://','wss://relay.winfer.dev',{mono:true,w:240})+BTN('Save','line'),kw:'server'})])
]},
{id:'connect',g:'System',t:'Connect',ic:'network',d:'Pair your other machines and servers.',sections:[
  S('Pair a machine','Open its sessions here, and yours there. Both sides get full control.',[B(`<div class="halves" id="pairbox"><div><b>Pair from here</b><small>Make a one-time link and paste it into Settings → Connect on the other machine.</small><div class="acts">${BTN('Create pair link','pri',{icon:'link'})}${BTN('Add a server…','line',{icon:'server'})}</div></div><div><b>Got a link?</b><small>Paste the pair link the other machine made, or its address on this network.</small><div class="acts">${INP('Pair link or host:port','',{mono:true,w:220})}${BTN('Pair','line')}</div></div></div>`)],{r:`${ic('lock','ico xs')}End-to-end encrypted`}),
  S('On this network','winfer instances you haven’t paired.',[B(OR({tile:`<span class="tile">${ic('laptop','ico s')}</span>`,name:'mbp-anna',sub:'winfer 0.1.99 · 192.168.1.24',right:BTN('Pair','line')}))]),
  S('Paired machines','2 machines',[B(`${OR({tile:`<span class="tile">${ic('server','ico s')}</span>`,name:'studio',badges:TAG('Server'),sub:`${status('ok','Connected over LAN')} · 6 workspaces`,right:`${BTN('Notifying','',{icon:'bell'})}${BTN('Unpair','danger')}`})}${OR({tile:`<span class="tile">${ic('laptop','ico s')}</span>`,name:'mbp-work',sub:`${status('','Offline')} · last seen 2h ago`,right:`${BTN('Memory synced','',{icon:'check'})}${BTN('Notifying','',{icon:'bell'})}${BTN('Unpair','danger')}`})}`)]),
  S('This machine','',[
    R({l:'Connect',d:'Keeps this machine reachable by the machines it’s paired with.',c:T(true),kw:'enable'}),
    R({l:'Name',d:'How paired machines see this one.',c:INP('Name','ricky-mbp',{w:200}),kw:'hostname'}),
    R({l:'Discoverable on this network',d:'Machines nearby can ask to pair; you still confirm a code. Port 47821.',c:T(true),kw:'lan bonjour'}),
    R({l:'Relay URL',d:'Where pairings meet off the same network.',c:INP('wss://','wss://relay.winfer.dev',{mono:true,w:220})+BTN('Save','line'),kw:'server'})])
]},
{id:'data',g:'System',t:'Backup & transfer',ic:'restore',d:'Move your setup to another machine.',tabs:[
 {t:'Export',sections:[
  S('In the file','One file you can import on another machine, or keep as a backup.',[
    R({l:'Settings',d:'Every page here, shortcuts and themes.',c:CB(true)}),R({l:'Workspaces',c:CB(true)}),R({l:'Plugins',d:'Plugins with their data.',c:CB(true)}),R({l:'Usage history',d:'The last 90 days.',c:CB(true)})]),
  S('Secrets','',[R({id:'secr',l:'Include secrets',d:'ChatGPT sign-in, the voice OpenAI key and plugin vault values, encrypted.',c:T(true),kw:'passphrase'}),
    R({l:'Passphrase',d:'At least 8 characters. It can’t be recovered.',c:INP('Passphrase','correct horse',{pw:true,w:160})+INP('Repeat','',{pw:true,w:160}),dep:'secr',why:'Only when secrets are included'}),
    B(`<div class="exfoot"><span class="muted">Settings, workspaces, plugins and usage · secrets encrypted</span><span class="sp"></span>${BTN('Export…','pri')}</div>`)])]},
 {t:'Import',sections:[
  S('','',[B(`<div class="drop">${ic('download','ico lg')}<b>Drop a .winfer file here</b><small>or ${'<span class="lk">choose a file</span>'}</small></div>`),
   B(`<p class="foot">${ic('info','ico xs')} Importing never merges; it replaces. Make an export first to be able to go back.</p>`)],{bare:true})]}
]},
{id:'updates',g:'System',t:'Updates',ic:'download',d:'winfer’s release channel and updates.',sections:[
  S('','',[B(`<div class="hero"><span class="tile big ok">${ic('check')}</span><div><b>You have 0.1.101, the latest Nebula release</b><small>Checked 3m ago</small></div><span class="sp"></span>${BTN('Check now','line',{icon:'refresh'})}</div>`)],{bare:true}),
  S('Release channel','',[B(`<div class="picks two" data-radio>${pick('','Stable','Tested releases.',false,{radio:true,tile:`<span class="tile">${ic('shield','ico s')}</span>`})}${pick('','Nebula','Every change as soon as it lands. Newest features, rougher edges.',true,{radio:true,tile:`<span class="tile">${ic('spark','ico s')}</span>`})}</div>`)]),
  S('What’s new in 0.1.101','3 releases since 0.1.98',[B(`<div class="rel"><b>0.1.101</b><ul><li>Settings: search finds rows on every page</li><li>Usage: limits per account with a pace projection</li></ul><b>0.1.100</b><ul><li>Connect: pair a server with one command</li><li>Fix: browser tabs kept streaming after closing a pane</li></ul><b>0.1.99</b><ul><li>Skills: install from any GitHub repo</li></ul></div>`)])
]},
{id:'diagnostics',g:'System',t:'Diagnostics',ic:'activity',d:'Memory, logs and crash reports.',tabs:[
 {t:'Overview',sections:[
  S('','',[B(`<div class="stats"><div class="stat"><small>System free</small><b>9.4 GB</b><span>of 36 GB</span></div><div class="stat"><small>winfer now</small><b>612 MB</b><span>resident memory</span></div><div class="stat"><small>Session peak</small><b>1.1 GB</b><span>since winfer started</span></div><div class="stat"><small>Terminals</small><b>14</b><span>38 MB scrollback</span></div></div>`),
    B(`<div class="memsp"><svg viewBox="0 0 600 44" preserveAspectRatio="none"><path d="M0,30 C40,28 60,26 90,27 S140,20 180,22 S240,18 270,24 S330,14 370,16 S430,12 460,19 S540,15 600,17 L600,44 L0,44Z" fill="var(--accent)" opacity=".1"/><path d="M0,30 C40,28 60,26 90,27 S140,20 180,22 S240,18 270,24 S330,14 370,16 S430,12 460,19 S540,15 600,17" fill="none" stroke="var(--accent)" stroke-width="1.4" vector-effect="non-scaling-stroke"/></svg><div class="ax"><span>up 3h 12m</span><span>live, every 5 s</span></div></div>`,true)],{bare:true}),
  S('Report a problem','No settings, chats or secrets are included.',[R({l:'Copy summary',d:'Version, memory and the crash-log tail, to paste into a bug report.',c:BTN('Copy','',{icon:'copy'})}),R({l:'Export report…',d:'A zip with the summary, both logs and the memory timeline.',c:BTN('Export…','line')})]),
  S('Usage data','',[R({l:'Share anonymous usage data',d:'Helps improve winfer. Never your prompts, code or files.',hint:'<span class="lk">What’s collected</span>',c:T(true),kw:'telemetry analytics posthog'})])]},
 {t:'Logs',sections:[
  S('Files','',[B(`${OR({tile:`<span class="tile">${ic('file','ico s')}</span>`,name:'winfer.log',sub:'The app log · rotates at 5 MB',meta:'2.1 MB'})}${OR({tile:`<span class="tile">${ic('file','ico s')}</span>`,name:'crash.log',sub:'Panics with backtraces',meta:'empty'})}${OR({tile:`<span class="tile">${ic('archive','ico s')}</span>`,name:'minidumps',sub:'Native crash dumps · see Crashes',meta:'0 files'})}`),B(`<div class="exfoot">${BTN('Show in Finder','line',{icon:'folder'})}</div>`)]),
  S('Logging','',[R({l:'Verbose logging',d:'Also records debug lines; the log grows faster. Kept across restarts.',c:T(false),kw:'debug'}),R({l:'Clear logs',d:'Deletes winfer.log and crash.log. Minidumps are kept.',c:BTN('Clear…','danger')})])]},
 {t:'Crashes',sections:[
  S('','',[B(`<div class="empty">${ic('check','ico lg')}<b>No crashes recorded</b>crash.log is empty, and there are no minidumps.</div>`)],{bare:true})]}
]}
];
/* limits chart: per provider, one line per account (v2 usage look) */
function LIMCHART(p,acc,names){
  const W=600,H=64; let s=p.length*977; const r=()=>(s=(s*16807)%2147483647)/2147483647;
  const ser=(left)=>{const pts=[];let v=0;for(let i=0;i<56;i++){const act=(i%8)>1;v=act?Math.min(100,v+r()*18):v*.4;pts.push(v);}pts.push(100-left);return pts;};
  const path=(pts)=>pts.map((v,i)=>`${i?'L':'M'}${(i/(pts.length-1)*W).toFixed(1)},${(H-v/100*(H-6)-1).toFixed(1)}`).join(' ');
  const avg=acc.map(a=>ser(a[0])); const mean=avg[0].map((_,i)=>avg.reduce((t,x)=>t+x[i],0)/avg.length);
  const days=['Wed','Thu','Fri','Sat','Sun','Mon','Today'];
  let g=`<line x1="0" x2="${W}" y1="5" y2="5" class="llim"/>`; for(let d=1;d<7;d++) g+=`<line x1="${d/7*W}" x2="${d/7*W}" y1="5" y2="${H}" class="lday"/>`;
  g+=`<path d="${path(mean)} L${W},${H} L0,${H}Z" fill="var(--c-${p})" opacity=".1"/><path d="${path(mean)}" fill="none" stroke="var(--c-${p})" stroke-width="1.5" vector-effect="non-scaling-stroke"/>`;
  const wk=acc.reduce((t,a)=>t+(100-a[1]),0)/acc.length; g+=`<path d="M0,${H-1} L${W*.86},${H-wk/100*(H-6)-1}" fill="none" stroke="var(--muted)" stroke-width="1.1" stroke-dasharray="4 3" vector-effect="non-scaling-stroke"/><path d="M${W*.86},${H-wk/100*(H-6)-1} L${W},${H-(wk*1.16)/100*(H-6)-1}" fill="none" stroke="var(--muted)" stroke-width="1.1" stroke-dasharray="1 3" vector-effect="non-scaling-stroke"/>`;
  const rows=acc.map((a,i)=>{const c5=a[0]===0?'bad':a[0]<25?'warn':'';const cw=a[1]===0?'bad':a[1]<25?'warn':'';return `<div class="lacc">${num(i+1,i===0)}<span class="ell">${names[i]}</span>${lim('5h',100-a[0],a[0]?a[0]+'% left':'Limit',['11:40','13:05','10:52'][i]||'14:10',c5)}${lim('Week',100-a[1],a[1]+'% left',['Mon','Thu','Sat'][i]||'Sun',cw)}</div>`;}).join('');
  return `<div class="lch"><svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none">${g}</svg><div class="ldays">${days.map(d=>`<span>${d}</span>`).join('')}</div></div><div class="laccs">${rows}</div>`;
}
const PAGE=Object.fromEntries(PAGES.map(p=>[p.id,p]));
const GROUPS=[...new Set(PAGES.map(p=>p.g))];

/* render one section's body: consecutive rows go in .rows, blocks in .blk */
function sectBody(sec){
  let out='',buf='';
  const flush=()=>{ if(buf){ out+=`<div class="rows">${buf}</div>`; buf=''; } };
  sec.rows.forEach(it=>{ if(typeof it==='string') buf+=it; else { flush(); out+=`<div class="blk ${it.lined?'lined':''}">${it.h}</div>`; } });
  flush(); return out;
}
/* page body: plain sections or tabs; layout passes its own section renderer */
function pageBody(p,sect){
  if(!p.tabs) return p.sections.map(sect).join('');
  return `<div data-tabs><div class="utabs">${p.tabs.map((t,i)=>`<span data-ti class="${i?'':'on'}">${t.t}${t.cnt!==undefined?`<span class="c">${t.cnt}</span>`:''}${t.dot?'<i class="tdot"></i>':''}</span>`).join('')}</div>${p.tabs.map((t,i)=>`<div class="tpane ${i?'':'on'}">${t.sections.map(sect).join('')}</div>`).join('')}</div>`;
}
/* dependent rows: disabled while the toggle they depend on is off */
function applyDeps(root){
  root.querySelectorAll('.row[data-dep]').forEach(r=>{
    const src=root.querySelector('#'+r.dataset.dep+' [data-c="t"]'); if(!src) return;
    const off=src.dataset.v=='0'; r.classList.toggle('dis',off);
    let w=r.querySelector('.why'); if(!w){ w=document.createElement('div'); w.className='why'; w.innerHTML=ic('lock','ico xs')+r.dataset.why; r.querySelector('.tx').appendChild(w);} w.style.display=off?'':'none';
  });
}

/* extras: permission scale, filter chips, cross-page links, Connect pairing flow */
function wireExtras(root,go){
  root.addEventListener('click',e=>{
    const t=e.target;
    const md=t.closest('.md'); if(md){ md.parentElement.querySelectorAll('.md').forEach(x=>x.classList.toggle('on',x===md)); return; }
    const fc=t.closest('.fchips>span'); if(fc){ if(fc.parentElement.classList.contains('cbs')){ if(fc.classList.contains('nf')) return; fc.classList.toggle('on'); fc.querySelector('.cbx').classList.toggle('on',fc.classList.contains('on')); } else fc.parentElement.querySelectorAll(':scope>span').forEach(x=>x.classList.toggle('on',x===fc)); return; }
    const g=t.closest('[data-go]'); if(g){ go(g.dataset.go); return; }
    const pb=t.closest('#pairbox .btn.pri'); if(pb){ pairFlow(pb.closest('#pairbox')); return; }
  });
}
function pairFlow(box){
  const keep=box.innerHTML;
  box.classList.add('busy');
  box.innerHTML=`<div style="grid-column:1/-1"><b>Paste this link on the other machine</b><small>Settings → Connect → Got a link?, or on a server: <span class="mono">winferd pair '&lt;link&gt;'</span>. Both screens then show a code to compare.</small>
   <div class="linkbox"><code>winfer-connect:v1/k7Qm2xP9fWb3LrT0aZ8nYc4Hd6Js1Ve5@relay.winfer.dev</code>${BTN('Copy','line',{icon:'copy'})}</div>
   <div class="pstat" style="border:0;padding-top:12px"><span class="spin" style="color:var(--accent)"></span>Waiting for the other machine…<span class="sp"></span><span class="tnum">expires in 9:41</span><button class="btn" data-cancel>Cancel</button></div></div>`;
  box.style.gridTemplateColumns='1fr';
  const done=()=>{box.innerHTML=keep;box.style.gridTemplateColumns='';box.classList.remove('busy');};
  box.querySelector('[data-cancel]').onclick=done;
  setTimeout(()=>{ if(!box.classList.contains('busy')) return;
    box.innerHTML=`<div class="paircode"><span class="code">482 913</span><div><b>Pair with the server studio?</b><small>Check that the other screen shows the same code, then confirm on both.</small><div class="acts">${BTN('Codes match','pri')}${BTN('They don’t match','line')}</div></div></div>`;
    box.querySelectorAll('.btn').forEach(b=>b.onclick=done); },2600);
}
