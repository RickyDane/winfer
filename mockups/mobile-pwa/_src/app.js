/* ===== app: render, switcher, in-frame navigation, interactions ===== */
const qs=new URLSearchParams(location.search);
const scr=document.getElementById('scr');
if(qs.get('bare')) document.body.classList.add('bare');
function setTheme(t){ST.theme=t;document.documentElement.classList.toggle('light',t==='light');
  document.querySelectorAll('[data-theme]').forEach(e=>e.classList.toggle('on',e.dataset.theme===t));}
setTheme(qs.get('theme')==='light'?'light':'dark');

function render(){
  const d=S[ST.screen]||S.start, base=d.base?S[d.base]:d;
  let h=(d.dark||base.dark?SBAR(true):SBAR())+`<div class="view">${base.v()}</div><span class="hind"></span>`;
  if(d.banner) h+=`<div class="banner" data-go="thread-approval">${ic('p-codex','ico lg')}<div class="tx"><b>Deploy relay worker needs you</b><small>Codex wants to run npx wrangler deploy</small></div><button class="btn sm soft" data-go="thread-approval">Open</button></div>`;
  const sh=ST.sheet||d.sheet;
  if(sh&&SH[sh]) h+=`<div class="scrim" data-close></div><div class="sheet"><span class="grab"></span>${SH[sh]()}</div>`;
  scr.innerHTML=h;
  scr.querySelectorAll('[data-bottom]').forEach(s=>s.scrollTop=s.scrollHeight);
  document.querySelectorAll('.swi').forEach(e=>e.classList.toggle('on',e.dataset.s===ST.screen));
  document.title='winfer · mobile PWA v1 · '+(d.t||'');
}
function go(id){ if(!S[id]) return; ST.screen=id; ST.sheet=null; if(id==='thread-question'&&ST.qstep>2){ST.qstep=1;ST.qsel=[0,null,null];}
  history.replaceState(null,'',location.pathname+location.search+'#'+id); render(); }
function openSheet(n){ ST.sheet=n; render(); }
function closeSheet(){ const d=S[ST.screen]; if(d.sheet){ go(d.base); return; } ST.sheet=null; render(); }

/* switcher */
const groups={}; Object.entries(S).forEach(([id,d])=>(groups[d.g]=groups[d.g]||[]).push([id,d]));
document.getElementById('swl').innerHTML=Object.entries(groups).map(([g,items])=>`<div class="swg">${g}</div>`+items.map(([id,d])=>`<div class="swi" data-s="${id}"><span class="ell">${d.t}</span><code>${id}</code></div>`).join('')).join('');
document.getElementById('swl').addEventListener('click',e=>{const i=e.target.closest('.swi'); if(i) go(i.dataset.s);});
document.querySelectorAll('[data-theme]').forEach(b=>b.onclick=()=>{setTheme(b.dataset.theme);
  const u=new URL(location.href); u.searchParams.set('theme',ST.theme); history.replaceState(null,'',u);});
window.addEventListener('hashchange',()=>{const id=location.hash.slice(1); if(id!==ST.screen&&S[id]){ST.screen=id;ST.sheet=null;render();}});
document.addEventListener('keydown',e=>{ if(e.target.matches('input,textarea')) return;
  if(e.key==='t') document.querySelector(`[data-theme="${ST.theme==='dark'?'light':'dark'}"]`).click();
  if(e.key==='ArrowDown'||e.key==='ArrowUp'){const ids=Object.keys(S),i=ids.indexOf(ST.screen); go(ids[(i+(e.key==='ArrowDown'?1:-1)+ids.length)%ids.length]); e.preventDefault();}
  if(e.key==='Escape'&&(ST.sheet||S[ST.screen].sheet)) closeSheet(); });

/* in-frame clicks */
let swiped=false;
scr.addEventListener('click',e=>{
  if(swiped){swiped=false;return;}
  const t=e.target;
  const tg=t.closest('[data-tg]'); if(tg){tg.classList.toggle('off'); if(tg.closest('[data-ultra]')) {ST.ultra=!tg.classList.contains('off'); render();} return;}
  const ul=t.closest('[data-ultra]'); if(ul){ST.ultra=!ST.ultra; render(); return;}
  const seg=t.closest('[data-seg]>span,.seg2>span'); if(seg){seg.parentElement.querySelectorAll(':scope>span').forEach(x=>x.classList.toggle('on',x===seg));
    if(seg.parentElement.matches('[data-seg]')){const k=[...seg.parentElement.children].indexOf(seg); if(k>0) setTheme(k===2?'light':'dark');} return;}
  const tab=t.closest('[data-tab]'); if(tab){ST.tab=tab.dataset.tab; render(); return;}
  const md=t.closest('[data-model]'); if(md){ST.model=md.dataset.model.split('|'); render(); return;}
  const ef=t.closest('[data-eff]'); if(ef){ST.eff=+ef.dataset.eff; render(); return;}
  const mo=t.closest('[data-mode]'); if(mo){ST.mode=mo.dataset.mode; closeSheet(); return;}
  const qo=t.closest('[data-qo]'); if(qo){ST.qsel[ST.qstep]=+qo.dataset.qo; render(); return;}
  if(t.closest('[data-qnext]')||t.closest('[data-qskip]')){ if(ST.qstep>=2){ST.qstep=3; go('thread-answered'); return;} ST.qstep++; render(); return;}
  if(t.closest('[data-qback]')){ if(ST.qstep>0) ST.qstep--; render(); return;}
  const x=t.closest('[data-x]'); if(x){ const open=x.classList.toggle('open'); x.querySelector('use').setAttribute('href',open?'#chev':'#right');
    const nx=x.nextElementSibling; if(nx&&nx.classList.contains('xl')) nx.style.display=open?'':'none'; return;}
  if(t.closest('[data-noop]')) return;
  const c=t.closest('[data-close]'); if(c){ closeSheet(); return;}
  const s=t.closest('[data-sheet]'); if(s){ openSheet(s.dataset.sheet); return;}
  const g=t.closest('[data-go]'); if(g){ go(g.dataset.go); return;}
});
/* real swipe on thread rows */
let drag=null;
scr.addEventListener('pointerdown',e=>{const fg=e.target.closest('.tr .fg'); if(!fg||e.target.closest('button')) return;
  const m=/translateX\((-?\d+)px\)/.exec(fg.style.transform||''); drag={fg,x:e.clientX,y:e.clientY,base:m?+m[1]:0,dx:0,on:false};});
scr.addEventListener('pointermove',e=>{if(!drag) return; const dx=e.clientX-drag.x, dy=e.clientY-drag.y;
  if(!drag.on){ if(Math.abs(dx)>8&&Math.abs(dx)>Math.abs(dy)){drag.on=true; drag.fg.parentElement.classList.add('drag');} else return; }
  drag.dx=dx; const v=Math.max(-170,Math.min(100,drag.base+dx)); drag.fg.style.transform=`translateX(${v}px)`;});
const endDrag=()=>{if(!drag) return; const {fg,on,base,dx}=drag; drag=null; fg.parentElement.classList.remove('drag'); if(!on) return; swiped=true;
  const v=base+dx; fg.style.transform=`translateX(${v<-70?-152:v>50?76:0}px)`; setTimeout(()=>swiped=false,50);};
scr.addEventListener('pointerup',endDrag); scr.addEventListener('pointercancel',endDrag);

/* start */
const id0=location.hash.slice(1); ST.screen=S[id0]?id0:'start'; render();
