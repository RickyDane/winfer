/* ===== Direction B ===== */
(function(){
const CAT_IC={'Workspace':'grid','Agents':'bot','AI & voice':'spark','Extensions':'puzzle','System':'monitor'};
const wrap=document.getElementById('wrap'), cats=document.getElementById('cats'), subs=document.getElementById('subs'), scroll=document.getElementById('scroll'), q=document.getElementById('q'), qs=document.getElementById('qs'), hitsEl=document.getElementById('hits'), modal=document.querySelector('.modal');
const sectB=sec=>{
  if(sec.bare) return `<section class="sect bare"><div class="main">${sectBody(sec)}</div></section>`;
  const short=sec.d&&sec.d.length<=60;
  return `<section class="sect"><div class="sh">${sec.icon?ic(sec.icon,'ico'):''}<h2>${sec.t}</h2>${short?`<span class="sd">${sec.d}</span>`:''}${sec.r?`<div class="r">${sec.r}</div>`:''}</div>${sec.d&&!short?`<p class="sd2">${sec.d}</p>`:''}<div class="main">${sectBody(sec)}</div></section>`;
};
wrap.innerHTML=PAGES.map(p=>`<div class="page" data-id="${p.id}" hidden><header class="phead"><div class="tx"><h1>${p.t}</h1><p>${p.d}</p></div><div class="acts">${p.acts||''}<button class="btn line resetp" hidden>${ic('undo','ico s')}Reset page <span class="tag acc n">0</span></button></div></header>${pageBody(p,sectB)}</div>`).join('');
cats.innerHTML=GROUPS.map((g,i)=>`<div class="cat" data-g="${g}">${ic(CAT_IC[g],'ico')}<span class="t">${g}</span><span class="chg" hidden></span><kbd>⌘${i+1}</kbd></div>`).join('');
const pages=[...wrap.querySelectorAll('.page')];
let cur='general';
const last={}; // last page per category
function show(id,flash){
  const P=PAGE[id]; cur=id; last[P.g]=id; qs.classList.remove('open');
  pages.forEach(p=>p.hidden=p.dataset.id!==id);
  cats.querySelectorAll('.cat').forEach(c=>c.classList.toggle('on',c.dataset.g===P.g));
  subs.innerHTML=PAGES.filter(p=>p.g===P.g).map(p=>`<div class="sub ${p.id===id?'on':''}" data-id="${p.id}">${ic(p.ic,'ico')}${p.t}<span class="r"></span></div>`).join('')+`<span class="rest"><kbd>⌘1–5</kbd> categories <kbd>⌘[</kbd> <kbd>⌘]</kbd> pages</span>`;
  scroll.scrollTop=0; counts();
  if(flash){ const r=wrap.querySelector(`#${flash}`); if(r){ const tp=r.closest('.tpane'); if(tp&&!tp.classList.contains('on')){ const box=tp.parentElement, i=[...box.querySelectorAll(':scope>.tpane')].indexOf(tp); box.querySelectorAll(':scope>.utabs>span').forEach((x,j)=>x.classList.toggle('on',j===i)); box.querySelectorAll(':scope>.tpane').forEach((x,j)=>x.classList.toggle('on',j===i)); }
    r.scrollIntoView({block:'center'}); r.classList.remove('flash'); void r.offsetWidth; r.classList.add('flash'); } }
  try{history.replaceState(null,'','#'+id)}catch(e){}
}
function counts(){
  const byG={};
  pages.forEach(p=>{ const n=p.querySelectorAll('.row.changed').length; const b=p.querySelector('.resetp'); b.hidden=!n; b.querySelector('.n').textContent=n;
    const g=PAGE[p.dataset.id].g; byG[g]=(byG[g]||0)+n;
    const s=subs.querySelector(`.sub[data-id="${p.dataset.id}"] .r`); if(s) s.innerHTML=(n?'<span class="chg"></span>':'')+({agents:'<span class="cnt">2</span>',plugins:'<span class="cnt">1</span>'}[p.dataset.id]||''); });
  cats.querySelectorAll('.cat').forEach(c=>c.querySelector('.chg').hidden=!byG[c.dataset.g]);
}
cats.addEventListener('click',e=>{ const c=e.target.closest('.cat'); if(c) show(last[c.dataset.g]||PAGES.find(p=>p.g===c.dataset.g).id); });
subs.addEventListener('click',e=>{ const s=e.target.closest('.sub'); if(s) show(s.dataset.id); });
wireControls(wrap,()=>{ applyDeps(wrap); counts(); });
wireExtras(wrap,id=>show(id));
wrap.addEventListener('click',e=>{ const rp=e.target.closest('.resetp'); if(rp){ const pg=rp.closest('.page'); pg.querySelectorAll('.row.changed').forEach(r=>r.querySelector('.rst').click()); pg.querySelectorAll('.thm[data-def]').forEach(t=>t.click()); counts(); } });
scroll.addEventListener('scroll',()=>scroll.classList.toggle('sc',scroll.scrollTop>4));

/* ---- search: a command-palette style popover over every page ---- */
let hits=[], sel=0;
function curVal(r){
  const t=r.querySelector('.ctl [data-c="t"]'); if(t) return t.dataset.v=='1'?'On':'Off';
  const s=r.querySelector('.ctl .segc span.on'); if(s) return s.textContent;
  const se=r.querySelector('.ctl .select .v'); if(se) return se.textContent;
  const n=r.querySelector('.ctl .stepper b'); if(n) return n.textContent;
  const i=r.querySelector('.ctl input'); if(i&&i.type!=='password'&&i.value) return i.value;
  return '';
}
function search(){
  const ws=words(q.value); qs.classList.toggle('open',!!ws.length); if(!ws.length) return;
  hits=[];
  PAGES.forEach(P=>{ if(matches(P.t+' '+P.g,ws)) hits.push({P,page:true});
    wrap.querySelectorAll(`.page[data-id="${P.id}"] .row`).forEach(r=>{ if(matches(r.dataset.l+' '+(r.querySelector('.desc')?.textContent||'')+' '+r.dataset.kw,ws)) hits.push({P,r}); }); });
  sel=0; let html='', lastP=null;
  hits.slice(0,60).forEach((h,i)=>{ if(h.P!==lastP){ html+=`<div class="gh">${h.P.g} › ${h.P.t}</div>`; lastP=h.P; }
    html+=h.page?`<div class="hit" data-i="${i}">${ic(h.P.ic,'ico')}<div class="bd"><b>${hl(h.P.t,ws)}</b><small>${h.P.d}</small></div><span class="cur">Page</span></div>`
      :`<div class="hit" data-i="${i}">${ic('right','ico s')}<div class="bd"><b>${hl(h.r.dataset.l,ws)}</b><small>${hl(h.r.querySelector('.desc')?.textContent||h.r.closest('.sect')?.querySelector('h2')?.textContent||'',ws)}</small></div><span class="cur">${esc(curVal(h.r))}</span></div>`; });
  hitsEl.innerHTML=html||`<div class="none"><b>No settings match “${esc(q.value)}”</b>Try “theme”, “model” or “approve”.</div>`;
  document.getElementById('hitn').textContent=hits.length?`${hits.length} result${hits.length>1?'s':''}`:'';
  mark();
}
function mark(){ hitsEl.querySelectorAll('.hit').forEach(h=>h.classList.toggle('on',+h.dataset.i===sel)); hitsEl.querySelector('.hit.on')?.scrollIntoView({block:'nearest'}); }
function open(i){ const h=hits[i]; if(!h) return; q.value=''; qs.classList.remove('open'); q.blur(); show(h.P.id,h.r&&h.r.id); }
q.addEventListener('input',search);
q.addEventListener('focus',()=>{ if(q.value) search(); });
hitsEl.addEventListener('mousemove',e=>{ const h=e.target.closest('.hit'); if(h&&+h.dataset.i!==sel){ sel=+h.dataset.i; mark(); } });
hitsEl.addEventListener('mousedown',e=>{ const h=e.target.closest('.hit'); if(h){ e.preventDefault(); open(+h.dataset.i); } });
document.addEventListener('mousedown',e=>{ if(!qs.contains(e.target)) qs.classList.remove('open'); });
document.addEventListener('keydown',e=>{
  if(e.key==='Meta') modal.classList.add('kh');
  if((e.metaKey||e.ctrlKey)&&e.key.toLowerCase()==='f'){ e.preventDefault(); q.focus(); q.select(); return; }
  if((e.metaKey||e.ctrlKey)&&/^[1-5]$/.test(e.key)){ e.preventDefault(); const g=GROUPS[+e.key-1]; show(last[g]||PAGES.find(p=>p.g===g).id); return; }
  if((e.metaKey||e.ctrlKey)&&(e.key===']'||e.key==='[')){ e.preventDefault(); const sib=PAGES.filter(p=>p.g===PAGE[cur].g), i=sib.findIndex(p=>p.id===cur); show(sib[(i+(e.key===']'?1:-1)+sib.length)%sib.length].id); return; }
  if(qs.classList.contains('open')){
    if(e.key==='ArrowDown'||e.key==='ArrowUp'){ e.preventDefault(); sel=Math.max(0,Math.min(Math.min(hits.length,60)-1,sel+(e.key==='ArrowDown'?1:-1))); mark(); }
    else if(e.key==='Enter'){ e.preventDefault(); open(sel); }
    else if(e.key==='Escape'){ qs.classList.remove('open'); q.value=''; q.blur(); }
  }
});
document.addEventListener('keyup',e=>{ if(e.key==='Meta') modal.classList.remove('kh'); });
window.addEventListener('blur',()=>modal.classList.remove('kh'));
initRows(wrap); applyDeps(wrap);
show((location.hash.slice(1)&&PAGE[location.hash.slice(1)])?location.hash.slice(1):'general');
addEventListener('hashchange',()=>{const h=location.hash.slice(1); if(PAGE[h]&&h!==cur) show(h);});
mockBar('B · Categories + sub-nav','Direction A','v1-a.html'+location.search);
const qq=new URLSearchParams(location.search).get('q'); if(qq){ q.value=qq; q.focus(); search(); }
})();
