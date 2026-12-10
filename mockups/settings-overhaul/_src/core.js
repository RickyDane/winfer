/* ===== shared helpers: icons, controls, rows, state ===== */
const ic=(id,cls='ico')=>`<svg class="${cls}"><use href="#${id}"/></svg>`;
const esc=s=>String(s).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
/* controls carry their default in data-def; the row turns "changed" when value != default */
const T=(on,def=on)=>`<span class="toggle ${on?'':'off'}" data-c="t" data-v="${on?1:0}" data-def="${def?1:0}" role="switch" tabindex="0"></span>`;
const SEG=(opts,on,def=on)=>`<span class="segc" data-c="s" data-v="${on}" data-def="${def}">`+opts.map((o,i)=>{const [lab,icn]=Array.isArray(o)?o:[o];return `<span data-i="${i}" class="${i===on?'on':''}">${icn?ic(icn,'ico xs'):''}${lab}</span>`}).join('')+`</span>`;
const SEL=(v,o={})=>`<span class="select" ${o.w?`style="min-width:${o.w}px"`:''}>${o.icon?ic(o.icon,'ico s'):''}<span class="v">${v}</span>${ic('chev','ico xs')}</span>`;
const STEP=(v,unit,step=1,min=0,max=99,def=v)=>`<span class="stepper" data-c="n" data-v="${v}" data-def="${def}" data-step="${step}" data-min="${min}" data-max="${max}" data-u="${unit}"><span data-d="-1">−</span><b>${fmtN(v,step)}${unit}</b><span data-d="1">+</span></span>`;
const fmtN=(v,step)=>step<1?(+v).toFixed(1):String(v);
const INP=(ph,val='',o={})=>`<label class="inp ${o.mono?'mono':''}" ${o.w?`style="width:${o.w}px"`:''}>${o.icon?ic(o.icon,'ico s'):''}<input ${o.pw?'type="password"':''} placeholder="${esc(ph)}" value="${esc(val)}" spellcheck="false">${o.after||''}</label>`;
const BTN=(l,k='line',o={})=>`<button class="btn ${k}" ${o.dis?'disabled':''}>${o.icon?ic(o.icon,'ico s'):''}${l}</button>`;
const TAG=(l,k='')=>`<span class="tag ${k}">${l}</span>`;
const CB=(on)=>`<span class="cbx ${on?'on':''}" data-c="cb"></span>`;
/* provider tiles */
const PROV={claude:['p-claude','Claude Code'],codex:['p-codex','Codex'],agy:['p-agy','Antigravity'],winfer:['p-winfer','WinferCode']};
const ptile=(p,size)=>PROV[p]?`<span class="tile" ${size?`style="width:${size}px;height:${size}px"`:''}>${ic(PROV[p][0])}</span>`:`<span class="tile lt" ${size?`style="width:${size}px;height:${size}px"`:''}>${p}</span>`;

/* row: {l,d,c,hint,ch(changed),dis,why,stack,full,kw,id} */
let RID=0;
function R(o){
  const id=o.id||('r'+(++RID));
  const cls=['row',o.stack?'stack':'',o.dis?'dis':'',o.nolab?'nolab':''].join(' ');
  const rst=o.c&&!o.stack?`<button class="rst" title="Back to the default">${ic('undo','ico xs')}Reset</button>`:'';
  return `<div class="${cls}" id="${id}" data-l="${esc(o.l)}" data-kw="${esc(o.kw||'')}"${o.dep?` data-dep="${o.dep}" data-why="${esc(o.why||'')}"`:''}>
    <div class="tx"><div class="lab"><span class="t">${o.l}</span>${o.badge||''}</div>${o.d?`<div class="desc">${o.d}</div>`:''}${o.hint?`<div class="hint">${o.hint}</div>`:''}${o.dis&&o.why?`<div class="why">${ic('lock','ico xs')}${o.why}</div>`:''}</div>
    ${o.c!==undefined?`<div class="ctl">${rst}${o.c}</div>`:''}${o.full?`<div class="full">${o.full}</div>`:''}
  </div>`;
}
/* section: {t,d,r(right meta),rows:[R...],blk:[html] ,wide} */
const S=(t,d,rows,o={})=>({t,d,rows,...o});

/* ===== interactive state ===== */
function rowChanged(row){
  return [...row.querySelectorAll('[data-def]')].some(el=>String(el.dataset.v)!==String(el.dataset.def));
}
function setCtl(el,v){
  el.dataset.v=v;
  if(el.dataset.c==='t') el.classList.toggle('off',v=='0');
  if(el.dataset.c==='s') el.querySelectorAll(':scope>span').forEach((s,i)=>s.classList.toggle('on',i==v));
  if(el.dataset.c==='n'){const st=+el.dataset.step; el.querySelector('b').textContent=fmtN(v,st)+el.dataset.u;}
}
function refreshRow(row){ if(row) row.classList.toggle('changed',rowChanged(row)); }
function wireControls(root,onChange){
  root.addEventListener('click',e=>{
    const t=e.target;
    const tg=t.closest('[data-c="t"]'); if(tg){ setCtl(tg,tg.dataset.v=='1'?0:1); after(tg); return; }
    const sg=t.closest('[data-c="s"]>span'); if(sg){ const p=sg.parentElement; setCtl(p,+sg.dataset.i); after(p); return; }
    const sp=t.closest('[data-c="n"]>span'); if(sp){ const p=sp.parentElement, st=+p.dataset.step; let v=+p.dataset.v+(+sp.dataset.d)*st; v=Math.max(+p.dataset.min,Math.min(+p.dataset.max,v)); v=+v.toFixed(2); setCtl(p,v); after(p); return; }
    const cb=t.closest('[data-c="cb"]'); if(cb){ cb.classList.toggle('on'); return; }
    const rs=t.closest('.rst'); if(rs){ const row=rs.closest('.row'); row.querySelectorAll('[data-def]').forEach(el=>setCtl(el,el.dataset.def)); refreshRow(row); onChange&&onChange(row); return; }
    const tp=t.closest('.pick'); if(tp&&tp.parentElement.dataset.radio!==undefined){ tp.parentElement.querySelectorAll('.pick').forEach(x=>x.classList.toggle('on',x===tp)); return; }
    const th=t.closest('.thm'); if(th){ th.parentElement.querySelectorAll('.thm').forEach(x=>x.classList.toggle('on',x===th)); const row=th.closest('.row'); if(row){row.classList.toggle('changed',th.dataset.def===undefined); onChange&&onChange(row);} return; }
    const ut=t.closest('.utabs>span[data-ti],.srcs>span[data-ti]'); if(ut){ const box=ut.closest('[data-tabs]'); const i=[...ut.parentElement.querySelectorAll(':scope>span[data-ti]')].indexOf(ut); ut.parentElement.querySelectorAll(':scope>span[data-ti]').forEach((x,j)=>x.classList.toggle('on',j===i)); box.querySelectorAll(':scope>.tpane').forEach((x,j)=>x.classList.toggle('on',j===i)); return; }
  });
  root.addEventListener('keydown',e=>{ if((e.key===' '||e.key==='Enter')&&e.target.matches('[data-c="t"]')){e.preventDefault();e.target.click();} });
  function after(el){ const row=el.closest('.row'); refreshRow(row); onChange&&onChange(row,el); }
}

/* ===== search ===== */
function words(q){return q.toLowerCase().split(/\s+/).filter(Boolean);}
/* every query word starts a word of the text (same rule as settings.rs) */
function matches(text,ws){ const t=text.toLowerCase(); return ws.every(w=>new RegExp('(^|[^a-z0-9])'+w.replace(/[.*+?^${}()|[\]\\]/g,'\\$&')).test(t)); }
function hl(s,ws){ let out=s; ws.filter(w=>w.length>1).forEach(w=>{ out=out.replace(new RegExp('(^|[^a-zA-Z0-9>])('+w.replace(/[.*+?^${}()|[\]\\]/g,'\\$&')+')','ig'),'$1<mark>$2</mark>'); }); return out; }

/* ===== theme toggle (mockup chrome) ===== */
function mockBar(name,other,otherHref){
  const el=document.createElement('div'); el.className='mock';
  el.innerHTML=`<b>${name}</b><button data-th="dark" class="on">Dark</button><button data-th="light">Light</button><span style="width:1px;height:14px;background:var(--line-2);margin:0 4px"></span><button data-sz="1120x760" class="on">1120×760</button><button data-sz="900x640">900×640</button><button data-sz="fit">Fit</button><span style="width:1px;height:14px;background:var(--line-2);margin:0 4px"></span><a href="${otherHref}">${other} →</a>`;
  document.body.appendChild(el);
  const setTh=t=>{document.documentElement.classList.toggle('light',t==='light'); el.querySelectorAll('[data-th]').forEach(b=>b.classList.toggle('on',b.dataset.th===t)); try{localStorage.setItem('so-theme',t)}catch(e){}};
  el.querySelectorAll('[data-th]').forEach(b=>b.onclick=()=>setTh(b.dataset.th));
  const th=(new URLSearchParams(location.search).get('theme'))||(()=>{try{return localStorage.getItem('so-theme')}catch(e){}})()||'dark'; setTh(th);
  const m=document.querySelector('.modal');
  const QP=new URLSearchParams(location.search); if(QP.get('mw')) m.style.setProperty('--mw',QP.get('mw')+'px'); if(QP.get('mh')) m.style.setProperty('--mh',QP.get('mh')+'px'); if(QP.get('nomock')){ el.style.display='none'; if(QP.get('mw')&&QP.get('mh')){ m.style.cssText+=`;width:${QP.get('mw')}px;height:${QP.get('mh')}px;max-width:none;max-height:none;min-width:0;min-height:0`; const sc=document.querySelector('.scrim'); sc.style.position='absolute'; sc.style.inset='auto'; sc.style.left='0'; sc.style.top='0'; document.body.style.overflow='visible'; } }
  el.querySelectorAll('[data-sz]').forEach(b=>b.onclick=()=>{ m.style.width='';m.style.height='';
    if(b.dataset.sz==='fit'){m.style.setProperty('--mw','100vw');m.style.setProperty('--mh','100vh');}
    else{const [w,h]=b.dataset.sz.split('x'); m.style.setProperty('--mw',w+'px'); m.style.setProperty('--mh',h+'px');}
    el.querySelectorAll('[data-sz]').forEach(x=>x.classList.toggle('on',x===b)); });
}
function initRows(root){ root.querySelectorAll('.row').forEach(r=>{ if(r.querySelector('.thms')) r.classList.toggle('changed',!!r.querySelector('.thm.on:not([data-def])')); else refreshRow(r); }); }
