/* ===== screens: each returns the view html; sheets are separate and layered on a base ===== */
const S={};   // id -> {g,t,v:()=>html, base?, sheet?, banner?}
const reg=(id,g,t,o)=>S[id]={g,t,...o};

/* ---------- Start ---------- */
const SUGG=[['search','Explore this codebase'],['alert','Find and fix a bug'],['check','Write tests for recent changes'],['pr','Review the open pull requests']];
reg('start','Start','Start · welcome',{v:()=>`
  <div class="hdr"><button class="chip pj" data-go="machines" style="margin-left:6px"><span class="dot ok"></span>MacBook Pro${ic('chev','ico xs cx')}</button><span class="sp"></span>
    <button class="ib" data-sheet="usage" aria-label="Usage">${ic('chart')}</button></div>
  <div class="scroll" style="display:flex;flex-direction:column">
    <div style="flex:1"></div>
    <div style="padding:0 18px 10px"><div style="font-size:24px;font-weight:600;letter-spacing:-.01em;line-height:1.2">What should we build?</div>
      <div style="font-size:13.5px;color:var(--subtle);margin-top:4px">A new thread starts on <b style="color:var(--muted);font-weight:500">winfer</b> in its own worktree.</div></div>
    <div class="rows">${SUGG.map(([i,l])=>ROW({i,l,cls:'',go:null})).join('')}</div>
    ${SEC('Continue')}
    <div class="rows">${ROW({i:'msg',l:'UI polish · tokens',d:'winfer · working · 4m',go:'thread'})}${ROW({i:'msg',l:'Database migrations',d:'<span class="warnc">api · asks you</span> · 3m',go:'thread-question'})}</div>
  </div>
  ${COMPOSER({nav:1,ph:'Describe a task…',sendGo:'thread-new',top:`<div class="ctop"><span class="chip pj" data-sheet="project">${ic('folder','ico s')}winfer${ic('chev','ico xs cx')}</span><span class="chip" data-sheet="project">${ic('wt','ico s')}New worktree</span></div>`})}
  ${NAV('start')}`});
reg('sheet-project','Start','Project picker',{base:'start',sheet:'project'});
reg('sheet-mode','Start','Mode sheet',{base:'start',sheet:'mode'});
reg('sheet-model','Start','Model + effort sheet',{base:'start',sheet:'model'});
reg('sheet-attach','Start','Attach sheet',{base:'start',sheet:'attach'});

/* ---------- Threads ---------- */
const THDR=()=>LT('Threads',`<button class="ib" data-go="threads-search" aria-label="Search">${ic('search')}</button><button class="ib" data-sheet="filter" aria-label="Filter">${ic('filter')}</button>`);
reg('threads','Threads','Threads list',{v:()=>`${THDR()}
  <div class="scroll">${TLIST({acts:1})}<div style="height:12px"></div></div>${NAV('threads')}`});
reg('threads-swipe','Threads','Swipe actions',{v:()=>`${THDR()}
  <div class="scroll">${TLIST({acts:1,tx:{relay:76,ui:-152}})}</div>${NAV('threads')}`});
reg('threads-search','Threads','Search',{v:()=>`
  <div class="hdr"><div class="search" style="flex:1;margin:0 0 0 10px">${ic('search')}<input value="migra" placeholder="Search threads, projects, messages"></div><button class="btn ghost sm" data-go="threads" style="height:44px">Cancel</button></div>
  <div class="scroll">${SEC('Threads',1)}<div class="trs">${TROW(THREADS[0],{hl:'migra'})}</div>
  ${SEC('In messages',2)}<div class="rows">${ROW({i:'msg',l:'Fix login redirect',d:'…run the <span class="hlq">migra</span>tions before the redirect test…',go:'thread-done'})}${ROW({i:'msg',l:'Nightly benchmarks',d:'…<span class="hlq">migra</span>te bench fixtures to the new schema…',go:'thread'})}</div>
  ${SEC('Projects')}<div class="rows">${ROW({i:'folder',l:'api',d:'MacBook Pro · 3 threads',go:'project'})}</div></div>`});
reg('banner','Threads','In-app notification',{base:'threads',banner:1});
reg('empty-threads','Threads','Empty: no threads',{v:()=>`${LT('Threads')}
  <div class="empty">${ic('msg')}<h2>No threads yet</h2><p>Start one here or in winfer on your computer. It shows up live.</p><button class="btn pri" data-go="start">${ic('plus','ico s')}Start a thread</button></div>${NAV('threads')}`});
reg('sheet-filter','Threads','Filter sheet',{base:'threads',sheet:'filter'});

/* ---------- Thread (full screen) ---------- */
const THH=(t,s,r)=>HDR({back:'threads',t,s,r:(r||'')+`<button class="ib" data-sheet="thread" aria-label="More">${ic('more')}</button>`});
const PRBTN=p=>`<button class="ib" style="width:auto;padding:0 6px" data-sheet="thread">${pr(p)}</button>`;
const UI_FEED=(tail)=>`
  <div class="u">Add a token layer to theme.rs (type, spacing, radius) and sweep the sidebar to use it. Ask before touching icons.</div>
  <div class="x" data-x>${ic('right')}Setup<span class="p">worktree task/ui-polish-tokens · 3s</span></div>
  <div class="x" data-x>${ic('right')}Thought for 8 s</div>
  <div class="a"><p>The theme has colour tokens but no scale for type, spacing or radius: 9 font sizes and 56 hex literals across <code>ui/</code>.</p></div>
  <div class="planb"><div class="ph">${ic('list','ico xs')}Plan · 2 of 4 done</div>
    <div class="pl done"><span class="box done"></span><span>Add Type, Space and Radius to theme.rs</span></div>
    <div class="pl done"><span class="box done"></span><span>Replace the hex literals with theme colours</span></div>
    <div class="pl"><span class="box cur"></span><span>Sweep sidebar, pane headers and settings</span></div>
    <div class="pl"><span class="box"></span><span>Screenshot every view against the mockup</span></div></div>
  <div class="x open" data-x>${ic('chev')}4 tool calls<span class="p">4m 12s</span></div>
  <div class="xl">
    <div class="xi">${ic('check','ico okc')}<span class="k">Edit</span><code>native/…/theme.rs</code><span class="r"><span class="add">+48</span> <span class="del">−3</span></span></div>
    <div class="xi">${ic('check','ico okc')}<span class="k">Edit</span><code>ui/sidebar.rs</code><span class="r"><span class="add">+61</span> <span class="del">−74</span></span></div>
    <div class="xi">${ic('check','ico okc')}<span class="k">Bash</span><code>cargo test -p winfer-app</code><span class="r okc">764 passed</span></div>
    <div class="xi">${ic('check','ico okc')}<span class="k">Agent</span><code>Spawn 3 sub-threads</code></div></div>
  <div class="a"><p>Tokens are in and tests pass. Three sub-threads sweep the other views in parallel:</p></div>
  <div class="stc"><div class="sth"><span class="stk"><span>${ic('p-claude')}</span><span>${ic('p-codex')}</span><span>${ic('p-agy')}</span></span><b>3 sub-threads</b><span class="tn">1 working · <span class="warnc">1 asks</span> · 1 done</span></div>
    <div class="stb">
      <div class="str" data-go="thread"><span class="sd">${spin()}</span><div class="b"><div class="l1"><b>Sidebar sweep</b><span class="md">${ic('p-claude')}Sonnet 5.5</span></div><div class="l2">Editing <code>ui/sidebar.rs</code> · 1m</div></div></div>
      <div class="str" data-go="thread-question"><span class="sd"><span class="dot warn"></span></span><div class="b"><div class="l1"><b>Icon set</b><span class="md">${ic('p-codex')}GPT 6.1 Sol</span></div><div class="l2"><span class="warnc">Asks:</span> brand colour or monochrome logos?</div></div></div>
      <div class="str" data-go="thread-done"><span class="sd">${ic('check','ico xs okc')}</span><div class="b"><div class="l1"><b>Settings rows</b><span class="md">${ic('p-agy')}Gemini 4 Neon</span></div><div class="l2">Done · <span class="add">+112</span> <span class="del">−140</span></div></div></div>
    </div></div>
  ${tail||`<div class="x run">${spin()}Sweeping <code>pane_header.rs</code></div>`}`;
reg('thread','Thread','Thread · working',{v:()=>`${THH('UI polish · tokens',`winfer · ${ic('branch')}task/ui-polish-tokens`,PRBTN({n:412,k:'run'}))}
  <div class="scroll" data-bottom><div class="feed">${UI_FEED()}</div></div>
  <div class="stats"><span>4m 31s · 18.0k out · 120 tok/s</span><span class="sp"></span><span data-sheet="bg" style="cursor:pointer">${ic('term','ico xs')} 2 running</span></div>
  ${COMPOSER({stop:1})}`});
const MIGR_FEED=(tail)=>`
  <div class="u">Draft the schema for the usage tables and wire migrations into CI.</div>
  <div class="x" data-x>${ic('right')}6 tool calls<span class="p">Read db/schema.sql · Grep migrate · Read ci.yml</span></div>
  <div class="a"><p>Draft ready in <code>db/schema.sql</code>. Before I wire it up, three decisions about how migrations behave.</p></div>${tail}`;
const QS=[
  {n:'Rollback',q:'Should migrations be reversible, or forward-only?',o:[['Reversible','Every migration ships an up and a down step'],['Forward-only','Simpler; roll back with a new migration'],['Mixed','Reversible for schema, forward-only for data']]},
  {n:'Retention',q:'How long should old migration files stay in the repo?',o:[['Keep all','Full history in migrations/'],['Squash yearly','One baseline per year'],['Squash on release','A baseline at every major release']]},
  {n:'CI',q:'Run migrations against a throwaway database in CI?',o:[['On every PR','Adds about 40 s per run'],['Only on main','Faster PRs, later signal'],['No','Rely on local runs']]}];
function QTAKE(){const i=ST.qstep, q=QS[i], sel=ST.qsel[i];
  return `<div class="cwrap"><div class="take q">
   <div class="tk-h">${ic('p-claude','ico s')}<b>${q.n}</b><span class="sp"></span><span class="tnum">${i+1} of ${QS.length}</span><span class="qprog">${QS.map((_,k)=>`<i class="${k<i?'f':k===i?'c':''}"></i>`).join('')}</span></div>
   <div class="tk-q">${q.q}</div>
   ${q.o.map(([l,d],k)=>`<div class="qo ${sel===k?'sel':''}" data-qo="${k}"><span class="k">${k+1}</span><div class="tx">${l}<small>${d}</small></div>${ic('check','ico ck')}</div>`).join('')}
   <div class="qo own"><span class="k">${q.o.length+1}</span><input placeholder="Your own answer…"></div>
   <div class="tk-f"><button class="btn sm ghost" data-qback ${i===0?'disabled':''}>Back</button><span class="sp"></span><button class="btn sm ghost" data-qskip>Skip</button><button class="btn sm pri" data-qnext style="min-width:84px">${i===QS.length-1?'Submit':'Next'}</button></div>
  </div></div>`;}
reg('thread-question','Thread','Questions take over composer',{v:()=>`${THH('Database migrations','api · '+ic('branch')+'task/usage-tables')}
  <div class="scroll" data-bottom><div class="feed">${MIGR_FEED(`<div class="qwait"><i></i>Waiting for your answers…<span style="color:var(--subtle);font-size:12.5px">${ST.qstep} of 3 answered</span></div>`)}</div></div>
  ${QTAKE()}`});
reg('thread-answered','Thread','Questions answered',{v:()=>`${THH('Database migrations','api · '+ic('branch')+'task/usage-tables')}
  <div class="scroll" data-bottom><div class="feed">${MIGR_FEED(`<div class="qdone">${ic('check')}Answered 3 questions<span class="p">Reversible · Squash yearly · Only on main</span></div>
   <div class="a"><p>Going with reversible migrations, a yearly baseline, and a throwaway Postgres on main. Writing the down steps first.</p></div>
   <div class="x run">${spin()}Editing <code>db/migrations/0007_usage.sql</code></div>`)}</div></div>
  ${COMPOSER({stop:1})}`});
reg('thread-approval','Thread','Approval takes over composer',{v:()=>`${THH('Deploy relay worker','relay · '+ic('branch')+'main',PRBTN({n:415,k:'draft'}))}
  <div class="scroll" data-bottom><div class="feed">
   <div class="u">Build the relay worker with Durable Objects and deploy it.</div>
   <div class="x" data-x>${ic('right')}9 tool calls<span class="p">Edit relay/src/room.ts · Bash pnpm test</span></div>
   <div class="a"><p>Scaffolded <code>relay/</code> with a hibernatable WebSocket Durable Object. Tests pass locally (38). Ready to deploy to Cloudflare.</p></div>
   <div class="qwait"><i></i>Waiting for approval</div></div></div>
  <div class="cwrap"><div class="take q">
   <div class="tk-h">${ic('p-codex','ico s')}<b>Codex wants to run</b><span class="sp"></span><span>Bash</span></div>
   <div class="tk-code">npx wrangler deploy --env production</div>
   <div class="tk-d">Deploys the relay to Cloudflare (account <b style="font-weight:500;color:var(--fg)">winfer-dev</b>).</div>
   <div class="tk-f"><button class="btn sm line" data-go="thread-approval" style="flex:1">Deny</button><button class="btn sm line" data-go="thread" style="flex:1.3">Always allow</button><button class="btn sm pri" data-go="thread" style="flex:1">Allow</button></div>
  </div></div>`});
reg('thread-done','Thread','Thread · ready (PR)',{v:()=>`${THH('Fix login redirect','api · '+ic('branch')+'fix-login-redirect',PRBTN({n:409,k:'ok'}))}
  <div class="scroll" data-bottom><div class="feed">
   <div class="u">Users land on /home after login instead of the page they came from. Fix it and add a test.</div>
   <div class="x" data-x>${ic('right')}Worked for 6m<span class="p">14 tool calls · 3 files</span></div>
   <div class="a"><p>The redirect target was dropped when the session cookie refreshed. I now keep <code>next</code> through the OAuth round trip and validate it against our origin.</p></div>
   <div class="x open" data-x>${ic('chev')}Edited 3 files<span class="p"><span class="add">+42</span> <span class="del">−8</span></span></div>
   <div class="xl"><div class="xi">${ic('file')}<code>src/auth/callback.ts</code><span class="r"><span class="add">+18</span> <span class="del">−6</span></span></div>
    <div class="xi">${ic('file')}<code>src/auth/next.ts</code><span class="r"><span class="add">+16</span></span></div>
    <div class="xi">${ic('file')}<code>tests/login.spec.ts</code><span class="r"><span class="add">+8</span> <span class="del">−2</span></span></div></div>
   <div class="vbars"><div class="r"><span>Tests before</span><div class="b"><i style="width:92%"></i></div><span>212</span></div><div class="r af"><span>Tests after</span><div class="b"><i style="width:100%"></i></div><span>214</span></div></div>
   <div class="card"><div class="ch">${ic('pr','ico s okc')}<b>#409</b><span class="ell" style="flex:1">Fix login redirect</span><span class="tag ok">Checks passed</span></div>
    <div class="cb">fix-login-redirect → main · 3 files · <span class="add">+42</span> <span class="del">−8</span></div>
    <div class="cf"><button class="btn sm line" data-go="files">View changes</button><button class="btn sm pri" data-noop>Merge</button></div></div>
  </div></div>
  ${COMPOSER({above:`<div class="quick"><span>Run the tests</span><span>Commit this</span><span>Summarize</span><span>Continue</span></div>`})}`});
reg('thread-error','Thread','Thread · error + failed send',{v:()=>`${THH('Release notes','site · mac-mini · '+ic('branch')+'main')}
  <div class="scroll" data-bottom><div class="feed">
   <div class="u">Draft the release notes for 0.9.1 on the build server.</div>
   <div class="x" data-x>${ic('right')}Worked for 2m<span class="p">5 tool calls</span></div>
   <div class="errb"><div class="h">${ic('alert','ico s')}Stopped: changelog script exited with code 1</div>
    <pre>error: tag v0.9.0 not found
  at scripts/changelog.ts:41</pre>
    <div class="acts"><button class="btn sm line" data-go="thread">${ic('refresh','ico s')}Retry</button><button class="btn sm ghost" data-go="terminal">${ic('term','ico s')}Open terminal</button></div></div>
   <div class="u fail">Fetch the tags first, then run it again.</div>
   <div class="ufail">${ic('alert','ico xs')}Not sent · mac-mini didn't answer · <b style="font-weight:500;text-decoration:underline">Retry</b></div>
  </div></div>${COMPOSER()}`});
reg('thread-offline','Thread','Thread · offline, queued',{v:()=>`${THH('UI polish · tokens',`winfer · ${ic('branch')}task/ui-polish-tokens`,PRBTN({n:412,k:'run'}))}
  <div class="strip">${ic('wifioff')}<span><b>Offline.</b> Showing the thread as of 9:38.</span><span class="sp"></span><span class="spin" style="color:var(--subtle)"></span></div>
  <div class="scroll" data-bottom style="opacity:.75"><div class="feed">${UI_FEED(`<div class="x">${ic('clock')}Last update 3 min ago</div>`)}
   <div class="u" style="opacity:.8">Also check the light theme.</div><div class="uq">${ic('clock','ico xs')}Queued · sends when MacBook Pro is back</div></div></div>
  ${COMPOSER()}`});
reg('thread-new','Thread','Thread · just started (setup)',{v:()=>`${THH('Fix flaky upload test','winfer · '+ic('wt')+'task/fix-flaky-upload')}
  <div class="scroll" data-bottom><div class="feed">
   <div class="u">The upload test fails about one run in ten on CI. Find out why and fix it.</div>
   <div class="x open">${ic('chev')}Setup</div>
   <div class="xl"><div class="xi">${ic('check','ico okc')}<span class="k">Worktree</span><code>task/fix-flaky-upload</code><span class="r">1.2 s</span></div>
    <div class="xi">${ic('check','ico okc')}<span class="k">Copy</span><code>.env, .env.local</code><span class="r">0.1 s</span></div>
    <div class="xi">${ic('check','ico okc')}<span class="k">Install</span><code>pnpm install</code><span class="r">8.4 s</span></div>
    <div class="xi">${spin()}<span class="k">Start</span><code>Claude Code · Sonnet 5.5</code></div></div>
   <div class="x run">${spin()}Thinking…</div>
  </div></div>${COMPOSER({stop:1})}`});
reg('sheet-thread','Thread','Thread actions sheet',{base:'thread',sheet:'thread'});
reg('sheet-bg','Thread','Background work sheet',{base:'thread',sheet:'bg'});

/* ---------- Overview + project tools ---------- */
const PROJ=[['winfer','MacBook Pro',[0,2,1],'project'],['api','MacBook Pro',[1,0,1],'project'],['relay','MacBook Pro',[1,0,0],'project'],['docs','MacBook Pro',[0,0,1],'project'],['infra','build-server',[0,1,0],'project'],['site','mac-mini · asleep',[0,0,1],'project']];
const cnt=([n,w,r])=>`<span class="cnt">${n?`<span class="warnc"><span class="dot warn"></span>${n}</span>`:''}${w?`<span>${spin().replace('sti run','sti run" style="width:11px;height:11px')}${w}</span>`:''}${r?`<span><span class="dot ok"></span>${r}</span>`:''}</span>`;
reg('overview','Overview','Overview',{v:()=>`${LT('Overview',`<button class="ib" data-sheet="usage" aria-label="Usage">${ic('chart')}</button>`)}
  <div class="scroll">
   <div class="kpis"><div data-go="threads"><b>2</b><span>Need you</span></div><div data-go="threads"><b>3</b><span>Working</span></div><div data-go="threads"><b>4</b><span>Ready</span></div></div>
   ${SEC('Projects',PROJ.length)}<div class="rows">${PROJ.map(([n,m,c,g])=>`<div class="row" data-go="${g}"><span class="wsav" style="width:22px;height:22px;font-size:11px;border-radius:7px">${n[0].toUpperCase()}</span><div class="tx"><div class="l">${n}</div><div class="d">${m}</div></div>${cnt(c)}${ic('right','ico chv')}</div>`).join('')}</div>
   ${SEC('Machines')}<div class="rows">
    ${ROW({i:'laptop',l:'MacBook Pro',d:'This desktop · 7 threads',v:'<span class="dot ok"></span>',go:'machine'})}
    ${ROW({i:'server',l:'build-server',d:'Server · 1 thread',v:'<span class="dot ok"></span>',go:'machine'})}
    ${ROW({i:'laptop',l:'mac-mini',d:'Asleep · last seen 2h ago',v:'<span class="dot"></span>',go:'machine'})}</div>
   ${SEC('Usage')}<div class="rows" data-sheet="usage">
    ${['claude','codex','agy'].map((p,k)=>`<div class="row" data-sheet="usage">${ic(PV[p])}<div class="tx"><div class="l">${['Claude','Codex','Gemini'][k]}</div><div class="d">Account ${ACCT[p][0]} · 5h ${ACCT[p][1]}</div></div><span class="mini ${k===0?'low':''}"><i style="width:${[34,100,82][k]}%"></i></span>${ic('right','ico chv')}</div>`).join('')}</div>
   ${SEC('In the background')}<div class="rows">${ROW({i:'term',l:'3 shells, 1 sub-agent',d:'dev server · wrangler dev · cargo bench',sheet:'bg'})}</div>
   <div style="height:14px"></div></div>${NAV('overview')}`});
reg('project','Overview','Project (tools + threads)',{v:()=>`${HDR({back:'overview',t:'winfer',s:'MacBook Pro · ~/code/winfer',r:`<button class="ib" data-go="start" aria-label="New thread">${ic('plus')}</button>`})}
  <div class="scroll">
   ${SEC('Tools')}<div class="rows">
    ${ROW({i:'globe',l:'Browser',d:'localhost:5173 · 3 tabs',go:'browser'})}
    ${ROW({i:'term',l:'Terminal',d:'2 shells · dev server running',go:'terminal'})}
    ${ROW({i:'folder',l:'Files',d:'4 changed on task/ui-polish-tokens',go:'files'})}
    ${ROW({i:'smartphone',l:'Devices',d:'iPhone 16 simulator · live',go:'devices'})}</div>
   ${SEC('Threads',3)}<div class="trs">${TROW(THREADS[2])}${TROW(THREADS[3])}${TROW(THREADS[7])}</div>
   ${SEC('Pull requests')}<div class="rows">${ROW({i:'pr',l:'#412 UI polish · tokens',d:'<span class="warnc">Checks running</span> · task/ui-polish-tokens',go:'thread'})}${ROW({i:'merge',l:'#402 Fix narrow tab bar',d:'Merged 2h ago',chev:1})}</div>
   <div style="height:14px"></div></div>`});
reg('terminal','Overview','Terminal',{v:()=>`${HDR({back:'project',t:'Terminal',s:'winfer · zsh',r:`<button class="ib" aria-label="Text size">${ic('sliders')}</button><button class="ib" aria-label="New shell">${ic('plus')}</button>`})}
  <div class="ttabs"><span class="on"><span class="dot ok"></span>dev server</span><span>shell</span><span>Claude · UI polish</span></div>
  <div class="term"><span class="m">~/code/winfer</span> <span class="g">❯</span> pnpm dev
<span class="m">&gt; winfer@0.1.101 dev</span>
<span class="m">&gt; vite --port 5173</span>

  <span class="g">VITE v8.3.4</span>  ready in 214 ms

  <span class="g">➜</span>  Local:   <span class="b">http://localhost:5173/</span>
  <span class="m">➜  Network: use --host to expose</span>

<span class="m">9:38:12</span> <span class="b">[vite]</span> hmr update /src/sidebar.tsx
<span class="m">9:39:40</span> <span class="b">[vite]</span> hmr update /src/theme.ts
<span class="m">9:40:02</span> <span class="y">[vite]</span> page reload src/main.tsx
<span class="m">9:41:15</span> <span class="b">[vite]</span> hmr update /src/rows.tsx (x2)
<span class="cur"></span></div>
  <div class="keys"><span>esc</span><span>tab</span><span class="on">ctrl</span><span>^C</span><span>↑</span><span>↓</span><span>←</span><span>→</span><span>|</span><span>~</span></div>
  <div class="tline">❯<span style="flex:1">Type a command…</span><button class="send off" aria-label="Run">${ic('up')}</button></div>`});
reg('browser','Overview','Browser mirror',{v:()=>`${HDR({back:'project',t:'winfer — dev',s:'localhost:5173 · live from MacBook Pro',r:`<button class="ib" aria-label="Type into page">${ic('kbd')}</button>`})}
  <div class="web"><div class="wh">winfer — dev</div><div class="wb"><div class="hero"></div><i style="width:80%"></i><i style="width:64%"></i><i style="width:90%"></i><i style="width:40%"></i><i style="width:72%"></i><i style="width:58%"></i></div><span class="tap"></span></div>
  <div class="ubar2" style="padding-bottom:calc(var(--sab) + 2px)"><button class="ib" aria-label="Back">${ic('back')}</button><div class="url">${ic('lock')}<span class="ell">localhost:5173</span><span class="sp"></span>${ic('reload')}</div><button class="ib" aria-label="Tabs"><span class="tabsn">3</span></button></div>`});
reg('files','Overview','Files (changed)',{v:()=>`${HDR({back:'project',t:'Files',s:'winfer · task/ui-polish-tokens',r:`<button class="ib" aria-label="Search">${ic('search')}</button>`})}
  <div class="seg2"><span class="on">Changed 4</span><span>All files</span><span>Open 2</span></div>
  <div class="scroll">${[['native/src/theme.rs','m','+48 −3'],['native/src/ui/sidebar.rs','m','+61 −74'],['native/src/ui/tokens.rs','a','+112'],['native/src/ui/old_colors.rs','d','−40']].map(([p,g,d])=>`<div class="fr" data-go="file">${ic('file')}<div class="tx"><b>${p.split('/').pop()}</b><small>${p.split('/').slice(0,-1).join('/')}/ · ${d}</small></div><span class="gs ${g}">${g.toUpperCase()}</span></div>`).join('')}
  <div class="note" style="padding-top:12px">Tap a line in a file to leave a comment for the agent.</div></div>`});
reg('file','Overview','File view + line comment',{v:()=>`${HDR({back:'files',t:'theme.rs',s:'native/src · modified',r:`<button class="ib" aria-label="Rendered or source">${ic('eye')}</button>`})}
  <div class="code">${[['1','<span class="kw">use</span> gpui::{rgb, Hsla};'],['2',''],['3','<span class="cm">/// Type scale: five sizes, one per role.</span>'],['4','<span class="kw">pub struct</span> <span class="ty">Type</span> {'],['5','    <span class="kw">pub</span> xs: f32, <span class="kw">pub</span> sm: f32, <span class="kw">pub</span> md: f32,'],['6','    <span class="kw">pub</span> lg: f32, <span class="kw">pub</span> xl: f32,'],['7','}'],['8',''],['9','<span class="kw">pub const</span> TYPE: <span class="ty">Type</span> = <span class="ty">Type</span> {'],['10','    xs: 11.0, sm: 12.0, md: 13.0,','hl'],['11','    lg: 15.0, xl: 20.0,'],['12','};'],['13',''],['14','<span class="kw">pub fn</span> <span class="fn">space</span>(n: u8) -> f32 { n <span class="kw">as</span> f32 * 4.0 }'],['15',''],['16','<span class="cm">/// Radius: small for controls, large for cards.</span>'],['17','<span class="kw">pub const</span> R_SM: f32 = 6.0;'],['18','<span class="kw">pub const</span> R_LG: f32 = 12.0;']].map(([n,c,h])=>`<div class="${h||''}"><span class="ln">${n}</span>${c}</div>`+(h?`<div class="cmt"><small>Your comment · sent with your next message</small>Use 13 for md on mobile too? Check the thread rows.</div>`:'')).join('')}</div>
  ${COMPOSER({ph:'Comment on line 10…',ready:1,val:''})}`});
reg('devices','Overview','Devices mirror',{v:()=>`${HDR({back:'project',t:'iPhone 16',s:'Simulator · iOS 18.2 · live',r:`<button class="ib" aria-label="Pick a device">${ic('layers')}</button>`})}
  <div class="dev"><div class="devf"><div class="devs"><div class="dt">Thursday, 10 December</div><div class="clk">9:41</div><div class="apps">${'<i></i>'.repeat(12)}</div></div></div></div>
  <div class="dbtn"><button class="btn sm soft">${ic('home','ico s')}Home</button><button class="btn sm soft">${ic('kbd','ico s')}Type</button><button class="btn sm soft">${ic('refresh','ico s')}Rotate</button><button class="btn sm soft" aria-label="Power">${ic('power','ico s')}</button></div>`});
reg('usage','Overview','Usage · cost & tokens',{v:()=>`${HDR({back:'overview',t:'Usage',s:'All machines · last 7 days'})}
  <div class="seg2"><span>Limits</span><span class="on">Cost</span><span>Tokens</span></div>
  <div class="scroll"><div class="big"><div><b>$25.00</b><span>Est. API cost</span></div><div><b>$3.57</b><span>Per day</span></div><div><b>50.9M</b><span>Tokens</span></div></div>
  <div class="chart">${[30,44,22,60,52,38,70,48,26,58,80,64,42,90].map((h,i)=>`<i class="${i===13?'hi':''}" style="height:${h}%"></i>`).join('')}</div>
  <div class="note" style="display:flex"><span>Thu</span><span class="sp"></span><span>Today</span></div>
  ${SEC('By model')}<div class="rows">${[['p-claude','Opus 5.5','$14.80','30.1M',100],['p-codex','GPT 6.1 Sol','$6.35','11.4M',43],['p-claude','Sonnet 5.5','$2.95','7.7M',20],['p-agy','Gemini 4 Neon','$0.90','1.7M',6]].map(([i,m,c,t,w])=>`<div class="row">${ic(i)}<div class="tx"><div class="l">${m}</div><div class="d">${t} tokens</div></div><span class="mini"><i style="width:${w}%"></i></span><span class="v tnum" style="color:var(--fg);min-width:52px;justify-content:flex-end">${c}</span></div>`).join('')}</div></div>`});
reg('sheet-usage','Overview','Usage sheet (accounts)',{base:'overview',sheet:'usage'});

/* ---------- Settings ---------- */
reg('settings','Settings','Settings',{v:()=>`${LT('Settings')}
  <div class="scroll">
   ${SEC('This phone')}<div class="rows">${ROW({i:'bell',l:'Notifications',v:'On',go:'notifications'})}
    <div class="row">${ic('moon')}<div class="tx"><div class="l">Appearance</div></div><span class="segc" data-seg><span>Auto</span><span class="${ST.theme==='dark'?'on':''}">Dark</span><span class="${ST.theme==='light'?'on':''}">Light</span></span></div>
    ${ROW({i:'hand',l:'Haptics',c:T(true)})}</div>
   ${SEC('Threads')}<div class="rows">${ROW({i:'layers',l:'Compact tool calls',d:'Group tool calls into one expandable line',c:T(true)})}
    ${ROW({i:'term',l:'Background results',d:'One line per finished background task',c:T(true)})}
    ${ROW({i:'brain',l:'Show thinking',d:'Collapsed; tap to read',c:T(false)})}</div>
   ${SEC('Machines')}<div class="rows">${ROW({i:'laptop',l:'MacBook Pro',v:'<span class="dot ok"></span>',go:'machine'})}${ROW({i:'server',l:'build-server',v:'<span class="dot ok"></span>',go:'machine'})}${ROW({i:'laptop',l:'mac-mini',v:'Asleep',go:'machine'})}${ROW({i:'plus',l:'Pair another machine',cls:'pri',go:'pair'})}</div>
   ${SEC('Plan')}<div class="rows">${ROW({i:'chart',l:'Usage & limits',d:'Accounts, what is left, auto-switch',sheet:'usage'})}</div>
   ${SEC('About')}<div class="rows">${ROW({i:'info',l:'Version',v:'0.1.101 · Nebula'})}${ROW({i:'lock',l:'End-to-end encrypted',d:'The relay only sees ciphertext'})}</div>
   <div class="rows" style="margin-top:14px">${ROW({i:'power',l:'Unpair this phone',cls:'dang',go:'revoked'})}</div>
   <div style="height:16px"></div></div>${NAV('settings')}`});
reg('notifications','Settings','Notifications',{v:()=>`${HDR({back:'settings',t:'Notifications'})}
  <div class="scroll">
   <div class="rows">${ROW({i:'bell',l:'Push notifications',d:'On for this phone',c:T(true)})}</div>
   ${SEC('Notify me when')}<div class="rows">${ROW({i:'hand',l:'A thread needs me',d:'Approvals and questions',c:T(true)})}${ROW({i:'check',l:'A thread is ready',d:'Finished, PR opened or checks passed',c:T(true)})}${ROW({i:'alert',l:'A thread stops with an error',c:T(true)})}${ROW({i:'term',l:'A background task finishes',c:T(false)})}</div>
   ${SEC('While the app is open')}<div class="rows">${ROW({i:'msg',l:'Show a banner',d:'For other threads; swipe up to dismiss',c:T(true)})}</div>
   ${SEC('From machines')}<div class="rows">${ROW({i:'laptop',l:'MacBook Pro',c:T(true)})}${ROW({i:'server',l:'build-server',c:T(true)})}${ROW({i:'laptop',l:'mac-mini',c:T(false)})}</div>
   ${ROW({i:'smartphone',l:'Preview on the lock screen',go:'lockscreen',cls:'',d:'What a push looks like'})}
   <div style="height:16px"></div></div>`});
reg('notifications-ios','Settings','Notifications · needs Home Screen',{v:()=>`${HDR({back:'settings',t:'Notifications'})}
  <div class="scroll">
   <div class="rows">${ROW({i:'bell',l:'Push notifications',d:'<span class="warnc">Not available in Safari</span>',c:T(false),cls:'dis'})}</div>
   <div style="padding:18px 18px 6px"><div style="font-size:17px;font-weight:600">Add winfer to your Home Screen</div><div style="font-size:14px;color:var(--muted);margin-top:4px">iPhone delivers push only to apps opened from the Home Screen.</div>
   <div class="steps"><div><span class="n">1</span><span>Tap <b>Share</b> ${ic('ext','ico xs')} in Safari's toolbar</span></div><div><span class="n">2</span><span>Choose <b>Add to Home Screen</b></span></div><div><span class="n">3</span><span>Open winfer from the Home Screen and turn notifications on here</span></div></div></div>
   <div class="note">Your pairing carries over. Denied before? Allow winfer in iOS Settings → Notifications.</div></div>`});
reg('lockscreen','Settings','Push on the lock screen',{v:()=>`<div class="ls"><div class="d">Thursday, 10 December</div><div class="c">9:41</div>
  <div class="pn" data-go="thread-approval"><span class="ai">${ic('p-winfer')}</span><div class="tx"><b>Deploy relay worker<span>now</span></b><p>Codex wants to run npx wrangler deploy --env production</p></div></div>
  <div class="pacts"><span data-go="thread-approval">Deny</span><span data-go="thread">Allow</span><span data-go="thread-approval">Open</span></div>
  <div class="pn" data-go="thread-question"><span class="ai">${ic('p-winfer')}</span><div class="tx"><b>Database migrations<span>3m ago</span></b><p>Asks: should migrations be reversible, or forward-only?</p></div></div>
  <div class="pn" data-go="thread-done"><span class="ai">${ic('p-winfer')}</span><div class="tx"><b>Fix login redirect<span>18m ago</span></b><p>Ready · PR #409 checks passed</p></div></div></div>`,dark:1});
reg('machines','Settings','Machines',{v:()=>`${HDR({back:'settings',t:'Machines'})}
  <div class="scroll"><div class="rows">
   ${ROW({i:'laptop',l:'MacBook Pro',d:'<span class="okc">Connected</span> · desktop · 7 threads',go:'machine'})}
   ${ROW({i:'server',l:'build-server',d:'<span class="okc">Connected</span> · server · 1 thread',go:'machine'})}
   ${ROW({i:'laptop',l:'mac-mini',d:'Asleep · last seen 2h ago',go:'machine'})}</div>
   <div class="rows" style="margin-top:12px">${ROW({i:'qr',l:'Pair another machine',d:'Scan its QR code or paste its link',cls:'pri',go:'pair-scan'})}</div>
   <div class="note">Swipe a machine left to unpair it. Each machine has its own end-to-end key.</div></div>`});
reg('machine','Settings','Machine detail',{v:()=>`${HDR({back:'machines',t:'MacBook Pro',s:'Desktop · winfer 0.1.101'})}
  <div class="scroll"><div class="rows">${ROW({i:'activity',l:'Status',v:'<span class="dot ok"></span>Connected'})}${ROW({i:'msg',l:'Threads',v:'7',go:'threads'})}${ROW({i:'folder',l:'Projects',v:'4',go:'overview'})}${ROW({i:'clock',l:'Paired',v:'12 Nov'})}</div>
   ${SEC('On this phone')}<div class="rows">${ROW({i:'bell',l:'Notifications from this machine',c:T(true)})}${ROW({i:'star',l:'Default for new threads',c:T(true)})}</div>
   <div class="rows" style="margin-top:14px">${ROW({i:'refresh',l:'Re-pair',d:'New key, same machine',go:'pair-scan'})}${ROW({i:'trash',l:'Unpair MacBook Pro',cls:'dang',go:'machines'})}</div></div>`});

/* ---------- Pairing + connection ---------- */
function QR(){let r=7,s='';const N=25,f=(x,y)=>(x<8&&y<8)||(x>N-9&&y<8)||(x<8&&y>N-9);
  for(let y=0;y<N;y++)for(let x=0;x<N;x++){r=(r*1103515245+12345)&0x7fffffff; if(!f(x,y)&&(r>>16)%2) s+=`<rect x="${x}" y="${y}" width="1" height="1"/>`;}
  const fin=(x,y)=>`<rect x="${x+.5}" y="${y+.5}" width="6" height="6" fill="none" stroke="#e8e8e8" stroke-width="1"/><rect x="${x+2}" y="${y+2}" width="3" height="3"/>`;
  return `<svg viewBox="0 0 25 25" fill="#e8e8e8" shape-rendering="crispEdges">${s}${fin(0,0)}${fin(18,0)}${fin(0,18)}</svg>`;}
reg('pair','Pairing','Pair · first run',{v:()=>`<div class="empty" style="justify-content:flex-end;padding-bottom:10px"><span class="mark">${ic('p-winfer')}</span><h2 style="font-size:24px">Your threads, in your pocket</h2>
   <p>Approve, answer and start agent threads on your computers from here.</p>
   <div class="steps"><div><span class="n">1</span><span>On your computer open <b>winfer → Settings → Mobile → Pair phone</b></span></div><div><span class="n">2</span><span>Scan the QR code it shows</span></div></div></div>
  <div class="foot"><button class="btn pri wide" data-go="pair-scan">${ic('camera','ico s')}Scan QR code</button><button class="btn line wide" data-go="pair-paste">${ic('paste','ico s')}Paste pair link</button><div class="lock">${ic('lock')}End-to-end encrypted · the relay only sees ciphertext</div></div>`});
reg('pair-scan','Pairing','Pair · scanning',{v:()=>`<div class="cam"></div><div class="hdr" style="color:#fff;position:relative"><button class="ib" style="color:#fff" data-go="pair" aria-label="Close">${ic('x')}</button><span class="sp"></span><button class="ib" style="color:#fff" aria-label="Torch">${ic('bolt')}</button></div>
  <div class="vf"><span class="qr">${QR()}</span><i></i><i></i><i></i><i></i><span class="scanl"></span></div>
  <div style="position:absolute;left:0;right:0;top:calc(44% + 140px);text-align:center;color:#fff;font-size:15px">Point at the QR code in winfer<div style="font-size:13px;opacity:.6;margin-top:4px">Settings → Mobile → Pair phone</div></div>
  <div class="foot" style="margin-top:auto;position:relative"><button class="btn wide" style="background:rgba(255,255,255,.14);color:#fff" data-go="pair-paste">${ic('paste','ico s')}Paste link instead</button><button class="btn wide" style="color:#fff;opacity:.8" data-go="pair-done">Simulate a scan</button></div>`,dark:1});
reg('pair-paste','Pairing','Pair · paste link',{v:()=>`${HDR({back:'pair',t:'Paste pair link',cls:'c',r:'<span style="width:44px"></span>'})}
  <div style="padding:14px 18px;display:flex;flex-direction:column;gap:10px"><div class="field">${ic('link','ico s')}<span class="ell">https://winfer.dev/m#p=k7Qd…fX2a</span></div>
   <div class="note" style="padding:0">Copy it on your computer: winfer → Settings → Mobile → Pair phone → Copy link. Links work for 10 minutes.</div></div>
  <span class="sp"></span><div class="foot"><button class="btn pri wide" data-go="pair-done">Pair</button><button class="btn ghost wide" data-go="pair-error">Try an expired link</button></div>`});
reg('pair-error','Pairing','Pair · expired link',{v:()=>`${HDR({back:'pair',t:'Paste pair link',cls:'c',r:'<span style="width:44px"></span>'})}
  <div style="padding:14px 18px;display:flex;flex-direction:column;gap:10px"><div class="field err">${ic('link','ico s')}<span class="ell">https://winfer.dev/m#p=a91c…77Ee</span></div>
   <div class="ferr">${ic('alert')}<span>This link expired. Pair links work for 10 minutes: make a new one on your computer and scan or paste it again.</span></div></div>
  <span class="sp"></span><div class="foot"><button class="btn pri wide" data-go="pair-scan">${ic('camera','ico s')}Scan a new code</button><button class="btn line wide" data-go="pair-paste">Paste again</button></div>`});
reg('pair-done','Pairing','Pair · success',{v:()=>`<div class="empty"><span class="mark" style="color:var(--ok)">${ic('check')}</span><h2>Paired with MacBook Pro</h2><p>4 projects and 7 threads are here now. Turn on notifications so you hear when a thread needs you.</p></div>
  <div class="foot"><button class="btn pri wide" data-go="threads">${ic('bell','ico s')}Turn on notifications</button><button class="btn ghost wide" data-go="threads">Not now</button></div>`});
reg('revoked','Pairing','Pairing revoked',{v:()=>`<div class="empty"><span class="mark">${ic('lock')}</span><h2>This phone was unpaired</h2><p>MacBook Pro removed this phone at 10:42. Pair again from winfer on your computer to reconnect.</p></div>
  <div class="foot"><button class="btn pri wide" data-go="pair-scan">${ic('camera','ico s')}Pair again</button><button class="btn line wide" data-go="threads">Use build-server only</button></div>`});
reg('offline','Pairing','Offline · reconnecting',{v:()=>`${THDR()}
  <div class="strip bad">${ic('wifioff')}<span><b>You're offline.</b> Reconnecting in 4 s</span><span class="sp"></span><button class="btn sm ghost" style="height:30px">Retry</button></div>
  <div class="scroll">${TLIST({dim:1,done:false})}<div class="note" style="text-align:center;padding-top:12px">Showing what you saw at 9:38</div></div>${NAV('threads')}`});
reg('relay','Pairing','Relay unreachable / machine asleep',{v:()=>`${THDR()}
  <div class="strip warn">${ic('alert')}<span><b>Can't reach the relay.</b> Retrying…</span><span class="sp"></span><span class="spin"></span></div>
  <div class="strip">${ic('laptop')}<span><b>mac-mini</b> is asleep · 1 thread paused</span><span class="sp"></span>${ic('right','ico xs')}</div>
  <div class="scroll">${TLIST({done:false})}</div>${NAV('threads')}`});

/* ---------- sheets ---------- */
const SH={};
SH.model=()=>{const list=MODELS[ST.tab];
  return `<div class="shh"><b>Model</b><span class="anum">${ACCT[ST.tab==='fav'?'claude':ST.tab][0]}</span><small>${ACCT[ST.tab==='fav'?'claude':ST.tab][1]}</small><button class="ib" data-close aria-label="Close">${ic('x')}</button></div>
  <div class="msh"><div class="mrail">${[['fav','star'],['claude','p-claude'],['codex','p-codex'],['agy','p-agy']].map(([k,i])=>`<span class="${ST.tab===k?'on':''}" data-tab="${k}">${ic(i)}</span>`).join('')}</div>
   <div class="mlist">${list.map(([p,m,d,c])=>`<div class="mr ${ST.model[1]===m?'sel':''}" data-model="${p}|${m}"><div class="tx"><b>${ST.tab==='fav'?ic(PV[p],'ico s'):''}${m}</b><small>${d}</small></div><span class="ctx">${c}</span>${ic('check','ico ck')}</div>`).join('')}</div></div>
  <div class="effh">Effort<span class="sp"></span><span style="font-weight:400">${EFF[ST.eff]}</span></div>
  <div class="eff6">${EFF.map((e,k)=>`<div class="eb ${ST.eff===k?'on':''}" data-eff="${k}">${esig(k)}<span>${e}</span></div>`).join('')}</div>
  <div class="ultra ${ST.ultra?'on':''}" data-ultra>${ic('spark')}<div class="tx"><b>Ultracode</b><small>Plan, implement, then review with a second model</small></div>${T(ST.ultra)}</div>
  <div style="height:8px"></div>`;};
SH.mode=()=>`<div class="shh"><b>Mode</b><button class="ib" data-close aria-label="Close">${ic('x')}</button></div><div class="rows">`+
  [['m-ask','Ask','Asks before every edit and command'],['m-edit','Edit','Edits files, asks before commands'],['m-plan','Plan','Writes a plan first, then waits for you'],['m-yolo','Autopilot','Works without asking; you can still stop it']].map(([i,l,d])=>
  `<div class="row" data-mode="${i}">${ic(i)}<div class="tx"><div class="l">${l}</div><div class="d">${d}</div></div>${ST.mode===i?ic('check','ico acc'):''}</div>`).join('')+`</div><div style="height:8px"></div>`;
SH.project=()=>`<div class="shh"><b>Project</b><button class="ib" data-close aria-label="Close">${ic('x')}</button></div>
  <div class="search">${ic('search')}<input placeholder="Search projects"></div>
  <div class="scroll">${SEC('MacBook Pro')}<div class="rows">${[['winfer','~/code/winfer · main',1],['api','~/code/api · main'],['relay','~/code/relay · main'],['docs','~/code/docs · main']].map(([n,d,on])=>`<div class="row" data-close><span class="wsav" style="width:22px;height:22px;font-size:11px;border-radius:7px">${n[0].toUpperCase()}</span><div class="tx"><div class="l">${n}</div><div class="d">${d}</div></div>${on?ic('check','ico acc'):''}</div>`).join('')}</div>
  ${SEC('build-server')}<div class="rows"><div class="row" data-close><span class="wsav" style="width:22px;height:22px;font-size:11px;border-radius:7px">I</span><div class="tx"><div class="l">infra</div><div class="d">/srv/infra · main</div></div></div></div>
  ${SEC('mac-mini · asleep')}<div class="rows"><div class="row dis"><span class="wsav" style="width:22px;height:22px;font-size:11px;border-radius:7px">S</span><div class="tx"><div class="l">site</div><div class="d">Wakes when you start a thread</div></div></div></div>
  ${SEC('Work in')}<div class="seg2"><span class="on">New worktree</span><span>Current branch</span></div><div style="height:6px"></div></div>`;
SH.attach=()=>`<div class="shh"><b>Attach</b><button class="ib" data-close aria-label="Close">${ic('x')}</button></div>
  <div class="photos"><i></i><i></i><i></i><i></i><i></i><i></i><i></i><i></i></div>
  <div class="rows">${ROW({i:'camera',l:'Take photo'})}${ROW({i:'image',l:'Photo library'})}${ROW({i:'file',l:'Files'})}${ROW({i:'paste',l:'Paste from clipboard'})}</div><div style="height:6px"></div>`;
SH.thread=()=>`<div class="shh"><div style="flex:1;min-width:0"><b style="display:block">UI polish · tokens</b><small>winfer · Sonnet 5.5 · High · Autopilot</small></div><button class="ib" data-close aria-label="Close">${ic('x')}</button></div>
  <div class="scroll"><div class="rows">${ROW({i:'diff',l:'Changes',v:'<span class="add">+218</span> <span class="del">−34</span>',go:'files'})}${ROW({i:'pr',l:'Pull request #412',v:'<span class="warnc">Checks running</span>',chev:1})}</div>
  ${SEC('Tools')}<div class="rows">${ROW({i:'globe',l:'Browser',v:'3 tabs',go:'browser'})}${ROW({i:'term',l:'Terminal',v:'2',go:'terminal'})}${ROW({i:'folder',l:'Files',go:'files'})}${ROW({i:'smartphone',l:'Devices',v:'Live',go:'devices'})}${ROW({i:'activity',l:'In the background',v:'2 running',sheet:'bg'})}</div>
  <div class="rows" style="margin-top:10px">${ROW({i:'copy',l:'Copy link to thread'})}${ROW({i:'archive',l:'Archive'})}${ROW({i:'stop',l:'Stop agent',cls:'dang'})}</div><div style="height:6px"></div></div>`;
SH.bg=()=>`<div class="shh"><b>In the background</b><small>2 running</small><button class="ib" data-close aria-label="Close">${ic('x')}</button></div>
  <div class="rows">${[['term','pnpm wrangler dev','Shell · 3m 24s'],['agent','Explore the Durable Object docs','Sub-agent · 2m 54s']].map(([i,l,d])=>`<div class="row">${ic(i)}<div class="tx"><div class="l mono" style="font-size:13px">${l}</div><div class="d">${d}</div></div><button class="btn sm line">Stop</button></div>`).join('')}
  <div class="row">${ic('check','ico okc')}<div class="tx"><div class="l mono" style="font-size:13px;color:var(--muted)">cargo test -p winfer-app</div><div class="d">Finished · 764 passed · 1m ago</div></div></div></div><div style="height:6px"></div>`;
SH.usage=()=>{const L=(lb,used,rs,bad)=>{const left=100-used;return `<div class="lim ${bad?'bad':left<40?'low':''}"><span class="lb">${lb}</span><div class="ubar"><i style="width:${left}%"></i></div><span class="lv">${bad?'Limit':left+'% left'}</span><span class="lr">${rs}</span></div>`;};
  const A=(n,on,l,mail)=>`<div class="acct ${on?'on':''}"><span class="anum">${n}</span><div class="ab">${l}<div class="amail">${mail}</div></div></div>`;
  return `<div class="shh"><b>Usage</b><button class="btn sm ghost" data-go="usage">Cost & tokens</button><button class="ib" data-close aria-label="Close">${ic('x')}</button></div>
  <div class="scroll"><div class="uprov"><div class="uph">${ic('p-claude','ico s')}<b>Claude</b><small>3 accounts</small></div>
   ${A(1,1,L('5h',66,'11:40')+L('Week',39,'Mon'),'ricky@example.dev')}${A(2,0,L('5h',12,'13:05')+L('Week',8,'Thu'),'work@example.com')}${A(3,0,L('5h',100,'10:52',1)+L('Week',60,'Sat'),'side@example.dev')}</div>
   <div class="uprov"><div class="uph">${ic('p-codex','ico s')}<b>Codex</b><small>Pro</small></div>${A(1,1,L('5h',0,'in 3h')+L('Week',22,'Fri'),'dev@example.dev')}</div>
   <div class="uprov"><div class="uph">${ic('p-agy','ico s')}<b>Gemini</b><small>Antigravity</small></div>${A(1,1,L('5h',18,'14:10')+L('Week',53,'Sun'),'ricky@example.dev')}</div>
   <div class="rows" style="border-top:1px solid var(--line)">${ROW({i:'refresh',l:'Auto-switch accounts',d:'Move to the next account when one hits a limit',c:T(true)})}</div></div>`;};
SH.filter=()=>`<div class="shh"><b>Show</b><button class="ib" data-close aria-label="Close">${ic('x')}</button></div>
  ${SEC('Projects')}<div class="rows noic">${['All projects','winfer','api','relay','docs','infra','site'].map((p,k)=>`<div class="row" data-close><div class="tx"><div class="l">${p}</div></div>${k===0?ic('check','ico acc'):''}</div>`).join('')}</div>
  ${SEC('Group by')}<div class="seg2"><span class="on">Status</span><span>Project</span><span>Machine</span></div><div style="height:8px"></div>`;
