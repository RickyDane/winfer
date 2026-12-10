/* ===== helpers ===== */
const ic=(id,cls='ico')=>`<svg class="${cls}"><use href="#${id}"/></svg>`;
const PV={claude:'p-claude',codex:'p-codex',agy:'p-agy',winfer:'p-winfer'};
const spin=()=>`<svg class="sti run" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" class="t"/><path d="M8 2a6 6 0 0 1 6 6" class="a"/></svg>`;
const esig=n=>`<span class="esig">`+[4,6,8,11,14].map((h,i)=>`<i class="${i<n?'f':''}" style="height:${h}px"></i>`).join('')+`</span>`;
const EFF=['None','Minimal','Low','Medium','High','Max'];
const T=(on=true)=>`<span class="toggle ${on?'':'off'}" data-tg></span>`;
const pr=p=>p?`<span class="prl ${p.k}" title="Pull request #${p.n}">${ic(p.k==='merged'?'merge':'pr')}#${p.n}</span>`:'';

const SBAR=(light)=>`<div class="sbar"${light?' style="color:#fff"':''}><span>9:41</span><span class="isl"></span><span class="rt">
<svg viewBox="0 0 18 12" width="18"><rect x="0" y="8" width="3" height="4" rx="1" fill="currentColor"/><rect x="5" y="5.5" width="3" height="6.5" rx="1" fill="currentColor"/><rect x="10" y="3" width="3" height="9" rx="1" fill="currentColor"/><rect x="15" y="0" width="3" height="12" rx="1" fill="currentColor"/></svg>
<svg viewBox="0 0 16 12" width="16"><path d="M8 11.5 5.6 9a3.4 3.4 0 0 1 4.8 0zM3.4 6.8a6.5 6.5 0 0 1 9.2 0l-1.4 1.4a4.5 4.5 0 0 0-6.4 0zM1.2 4.6a9.6 9.6 0 0 1 13.6 0l-1.4 1.4a7.6 7.6 0 0 0-10.8 0z" fill="currentColor"/></svg>
<svg viewBox="0 0 27 12" width="27"><rect x=".5" y=".5" width="23" height="11" rx="3.5" fill="none" stroke="currentColor" opacity=".4"/><rect x="2" y="2" width="17" height="8" rx="2" fill="currentColor"/><path d="M25 4v4a2 2 0 0 0 0-4z" fill="currentColor" opacity=".45"/></svg></span></div>`;

const NAV=a=>`<nav class="nav">`+[['start','Start','plus'],['threads','Threads','msg'],['overview','Overview','grid'],['settings','Settings','gear']].map(([id,l,i])=>
  `<button class="${a===id?'on':''}" data-go="${id}">${ic(i)}${l}${id==='threads'?'<span class="nb">2</span>':''}</button>`).join('')+`</nav>`;

const HDR=o=>`<div class="hdr ${o.cls||''}">${o.back?`<button class="ib fg" data-go="${o.back}" aria-label="Back">${ic('back')}</button>`:'<span style="width:10px"></span>'}
  <div class="ttl"><b>${o.t}</b>${o.s?`<small>${o.s}</small>`:''}</div>${o.r||''}</div>`;
const LT=(t,r='')=>`<div class="lt"><h1>${t}</h1>${r}</div>`;
const ROW=o=>`<div class="row ${o.cls||''}" ${o.go?`data-go="${o.go}"`:''} ${o.sheet?`data-sheet="${o.sheet}"`:''}>${o.i?ic(o.i):''}<div class="tx"><div class="l">${o.l}</div>${o.d?`<div class="d">${o.d}</div>`:''}</div>${o.v!==undefined?`<span class="v">${o.v}</span>`:''}${o.c||''}${o.go||o.sheet||o.chev?ic('right','ico chv'):''}</div>`;
const SEC=(t,n,cls='')=>`<div class="sec ${cls}">${t}${n!==undefined?`<span class="n">${n}</span>`:''}</div>`;

/* ===== demo data ===== */
const THREADS=[
 {id:'migr',sec:'need',ws:'api',t:'Database migrations',pv:'claude',tm:'3m',need:1,s:`Asks: reversible or forward-only? <span style="color:var(--subtle)">· 2 of 3</span>`,go:'thread-question',k:'q'},
 {id:'relay',sec:'need',ws:'relay',t:'Deploy relay worker',pv:'codex',tm:'5m',pr:{n:415,k:'draft'},need:1,s:'Wants to run <code>npx wrangler deploy</code>',go:'thread-approval',k:'ap'},
 {id:'ui',sec:'work',ws:'winfer',t:'UI polish · tokens',pv:'claude',tm:'4m',pr:{n:412,k:'run'},s:'Editing <code>ui/sidebar.rs</code> · 3 sub-threads',go:'thread'},
 {id:'flaky',sec:'work',ws:'winfer',t:'Fix flaky upload test',pv:'claude',tm:'now',s:'Setting up worktree',go:'thread-new'},
 {id:'bench',sec:'work',ws:'infra',m:'build-server',t:'Nightly benchmarks',pv:'agy',tm:'12m',s:'Running <code>cargo bench</code>',go:'thread'},
 {id:'login',sec:'ready',ws:'api',t:'Fix login redirect',pv:'codex',tm:'18m',pr:{n:409,k:'ok'},s:'Checks passed · <span class="add">+42</span> <span class="del">−8</span>',go:'thread-done'},
 {id:'readme',sec:'ready',ws:'docs',t:'Update README install steps',pv:'claude',tm:'32m',pr:{n:411,k:'bad'},s:'<span class="badc">2 checks failing</span>',go:'thread-done'},
 {id:'cache',sec:'ready',ws:'winfer',t:'Plan the offline cache',pv:'agy',tm:'1h',s:'Plan ready · 6 steps',go:'thread-done'},
 {id:'notes',sec:'ready',ws:'site',m:'mac-mini',t:'Release notes',pv:'codex',tm:'1h',s:'<span class="badc">Stopped · changelog script exited 1</span>',go:'thread-error'},
];
const SECS=[['need','Needs you'],['work','Working'],['ready','Ready']];
const stIcon=t=>t.sec==='work'?spin():t.sec==='need'?'<span class="dot warn"></span>':'';
function TROW(t,o={}){
  const L=t.k==='ap'?`<button class="ap">${ic('check')}Allow</button>`:`<button class="rd">${ic('check')}Read</button>`;
  const R=t.sec==='work'?`<button class="ar">${ic('archive')}Archive</button><button class="st">${ic('stop')}Stop</button>`:`<button class="ar">${ic('pin')}Pin</button><button class="dn">${ic('archive')}Archive</button>`;
  const acts=o.acts&&t.k==='ap'?`<div class="acts"><button class="btn sm line" data-noop>Deny</button><button class="btn sm pri" data-go="thread">Allow</button></div>`:'';
  return `<div class="tr ${o.dim?'dim':''}" data-swipe><div class="bk"><div class="L">${L}</div><div class="R">${R}</div></div>
  <div class="fg" data-go="${t.go}" ${o.tx?`style="transform:translateX(${o.tx}px)"`:''}>
    <div class="r1"><span class="wsav">${t.ws[0].toUpperCase()}</span><span class="ws">${t.ws}${t.m?` <i>· ${t.m}</i>`:''}</span>${pr(t.pr)}<span class="tm">${t.tm}</span></div>
    <div class="r2"><span class="t">${o.hl?t.t.replace(o.hl,`<span class="hlq">${o.hl}</span>`):t.t}</span>${ic(PV[t.pv],'ico pv')}</div>
    <div class="r3"><span class="s ${t.sec==='need'?'need':''}">${stIcon(t)}<span class="ell">${t.s}</span></span></div>${acts}
  </div></div>`;
}
function TLIST(o={}){
  return SECS.map(([k,l])=>{const ts=THREADS.filter(t=>t.sec===k&&(!o.only||o.only.includes(t.id)));
    if(!ts.length) return '';
    return SEC(l,ts.length,k==='need'?'need':'')+`<div class="trs">`+ts.map(t=>TROW(t,{acts:o.acts,dim:o.dim,tx:(o.tx||{})[t.id]})).join('')+`</div>`;}).join('')
   +(o.done!==false?`<div class="row" style="margin-top:6px" data-noop>${ic('archive')}<div class="tx"><div class="l" style="color:var(--muted)">Done</div></div><span class="v">14</span>${ic('right','ico chv')}</div>`:'');
}

/* model state for the composer chip and the sheet */
const MODELS={
  fav:[['claude','Opus 5.5','Smartest, for hard and big work','200k'],['claude','Sonnet 5.5','Balanced everyday default','1M'],['codex','GPT 6.1 Sol','Big changes, careful','400k'],['agy','Gemini 4 Neon','Large reads and research','2M']],
  claude:[['claude','Opus 5.5','Smartest, for hard and big work','200k'],['claude','Sonnet 5.5','Balanced everyday default','1M'],['claude','Haiku 5','Fastest and cheapest','200k']],
  codex:[['codex','GPT 6.1 Sol','Big changes, careful','400k'],['codex','GPT 6.1 Sol fast','Sol, quicker answers','400k'],['codex','GPT 5.6 Terra','Small to medium work','400k'],['codex','GPT 6 Luna','Fast, mechanical work','200k']],
  agy:[['agy','Gemini 4 Neon','Large reads and research','2M'],['agy','Gemini 4 Hydrogen','Quick and mechanical','1M']]};
const ACCT={claude:['1','34% left','ricky@example.dev'],codex:['1','100% left','dev@example.dev'],agy:['1','82% left','ricky@example.dev']};
const ST={screen:'start',sheet:null,tab:'claude',model:['claude','Sonnet 5.5'],eff:4,ultra:false,mode:'m-yolo',qstep:1,qsel:[0,null,null],theme:'dark'};
const MODECHIP=()=>`<span class="chip ic" data-sheet="mode" aria-label="Mode">${ic(ST.mode,'ico s')}</span>`;
const MODELCHIP=()=>`<span class="chip" data-sheet="model">${ic(PV[ST.model[0]],'ico s')}<span>${ST.model[1]}</span><span class="eff">· ${EFF[ST.eff]}</span>${ST.ultra?ic('spark','ico xs'):''}</span>`;
function COMPOSER(o={}){
  const send=o.stop?`<button class="send stop" aria-label="Stop" data-noop>${ic('stop','ico s')}</button>`:`<button class="send ${o.ready?'':'off'}" aria-label="Send" ${o.sendGo?`data-go="${o.sendGo}"`:''}>${ic('up')}</button>`;
  return `<div class="cwrap ${o.nav?'nav-above':''}">${o.above||''}<div class="composer">${o.top||''}${o.att||''}
    <textarea class="in" rows="1" placeholder="${o.ph||'Message the thread…'}">${o.val||''}</textarea>
    <div class="tools"><span class="chip ic" data-sheet="attach" aria-label="Attach">${ic('plus','ico s')}</span>${MODECHIP()}${MODELCHIP()}<span class="sp"></span>
    <button class="chip ic" aria-label="Dictate" data-noop style="color:var(--muted)">${ic('mic','ico s')}</button>${send}</div></div></div>`;
}
