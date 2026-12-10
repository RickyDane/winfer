/* ===== Direction A ===== */
(function(){
const col=document.getElementById('col'), nav=document.getElementById('navlist'), q=document.getElementById('q'), scroll=document.getElementById('scroll'), mini=document.getElementById('mini');
const sectA=sec=>{
  if(sec.bare) return `<section class="sect bare">${sectBody(sec)}</section>`;
  return `<section class="sect" data-t="${esc(sec.t)}"><div class="sh">${sec.icon?ic(sec.icon,'ico'):''}<h2>${sec.t}</h2>${sec.r?`<span class="r">${sec.r}</span>`:''}</div>${sec.d?`<p class="sp2">${sec.d}</p>`:''}${sectBody(sec)}</section>`;
};
col.innerHTML=PAGES.map(p=>`<div class="page" data-id="${p.id}" hidden>
  <header class="phead"><div class="tx"><div class="crumb">${p.g}</div><h1>${p.t}</h1><p>${p.d}</p></div><div class="acts">${p.acts||''}<button class="btn line resetp" hidden>${ic('undo','ico s')}Reset page <span class="tag acc n">0</span></button></div></header>
  ${pageBody(p,sectA)}</div>`).join('')+`<div class="page res" data-id="__res" hidden></div>`;
nav.innerHTML=GROUPS.map(g=>`<div class="grp">${g}</div>`+PAGES.filter(p=>p.g===g).map(p=>`<div class="it" data-id="${p.id}" tabindex="-1">${ic(p.ic,'ico')}<span class="t">${p.t}</span><span class="r"></span></div>`).join('')).join('');
const pages=[...col.querySelectorAll('.page[data-id]:not(.res)')], items=[...nav.querySelectorAll('.it')];
let cur='general';

function show(id,flash){
  cur=id; q.value=''; items.forEach(it=>it.classList.remove('dim'));
  pages.forEach(p=>p.hidden=p.dataset.id!==id);
  col.querySelector('.res').hidden=true;
  items.forEach(i=>i.classList.toggle('on',i.dataset.id===id));
  document.getElementById('minicrumb').textContent=PAGE[id].g; document.getElementById('minititle').textContent=PAGE[id].t;
  scroll.scrollTop=0; mini.classList.remove('show');
  if(flash){ const r=col.querySelector(`.page[data-id="${id}"] #${flash}`); if(r){ const tp=r.closest('.tpane'); if(tp&&!tp.classList.contains('on')){ const box=tp.parentElement; const i=[...box.querySelectorAll(':scope>.tpane')].indexOf(tp); box.querySelectorAll(':scope>.utabs>span').forEach((x,j)=>x.classList.toggle('on',j===i)); box.querySelectorAll(':scope>.tpane').forEach((x,j)=>x.classList.toggle('on',j===i)); }
    r.scrollIntoView({block:'center'}); r.classList.remove('flash'); void r.offsetWidth; r.classList.add('flash'); } }
  counts();
  try{history.replaceState(null,'','#'+id)}catch(e){}
}
function counts(){
  pages.forEach(p=>{
    const n=p.querySelectorAll('.row.changed').length;
    const b=p.querySelector('.resetp'); b.hidden=!n; b.querySelector('.n').textContent=n;
    const it=nav.querySelector(`.it[data-id="${p.dataset.id}"] .r`);
    const extra={agents:'<span class="cnt">2</span>',plugins:'<span class="cnt">1</span>'}[p.dataset.id]||'';
    if(!q.value) it.innerHTML=(n?'<span class="chg" title="Changed settings"></span>':'')+extra;
  });
}
wireControls(col,()=>{ applyDeps(col); counts(); });
wireExtras(col,id=>show(id));
col.addEventListener('click',e=>{ const rp=e.target.closest('.resetp'); if(rp){ const pg=rp.closest('.page'); pg.querySelectorAll('.row.changed').forEach(r=>r.querySelector('.rst').click()); pg.querySelectorAll('.thm[data-def]').forEach(t=>t.click()); counts(); } });
nav.addEventListener('click',e=>{ const it=e.target.closest('.it'); if(it){ if(q.value){ const id=it.dataset.id; clearSearch(); show(id);} else show(it.dataset.id);} });
scroll.addEventListener('scroll',()=>mini.classList.toggle('show',scroll.scrollTop>96&&!col.querySelector('.res:not([hidden])')));

/* ---- search: filters the nav (match counts, dims the rest) and lists matching rows with live controls ---- */
let kb=-1;
function rowText(r){ return (r.dataset.l+' '+(r.querySelector('.desc')?.textContent||'')+' '+r.dataset.kw); }
function search(){
  const ws=words(q.value), res=col.querySelector('.res');
  if(!ws.length){ clearSearch(); return; }
  const groups=[];
  pages.forEach(p=>{ const P=PAGE[p.dataset.id]; const rows=[...p.querySelectorAll('.row')].filter(r=>matches(rowText(r)+' '+P.t,ws)); groups.push([P,rows]); });
  items.forEach(it=>{ const g=groups.find(x=>x[0].id===it.dataset.id); const n=g[1].length; it.classList.toggle('dim',!n); it.querySelector('.r').innerHTML=n?`<span class="hits">${n}</span>`:''; });
  const hit=groups.filter(g=>g[1].length), total=hit.reduce((t,g)=>t+g[1].length,0);
  pages.forEach(p=>p.hidden=true); res.hidden=false; items.forEach(i=>i.classList.remove('on')); mini.classList.remove('show');
  res.innerHTML=`<header class="phead"><div class="tx"><div class="crumb">Search</div><h1>Results for “${esc(q.value)}”</h1><p>${total?`${total} setting${total>1?'s':''} on ${hit.length} page${hit.length>1?'s':''}. Change them right here.`:'&nbsp;'}</p></div><div class="acts"><span class="meta"><kbd>↑</kbd><kbd>↓</kbd> move <kbd>↵</kbd> open <kbd>esc</kbd> clear</span></div></header>`+
    (total?hit.map(([P,rows])=>`<div class="rg"><h3>${ic(P.ic,'ico')}${P.t}<span class="sec">· ${P.g}</span><span class="go" data-open="${P.id}">Open page ›</span></h3><div class="rows">${rows.map(r=>{const c=r.cloneNode(true); c.dataset.src=r.id; c.removeAttribute('id'); c.classList.remove('flash'); const t=c.querySelector('.lab .t'); if(t) t.innerHTML=hl(t.textContent,ws); const d=c.querySelector('.desc'); if(d) d.innerHTML=hl(d.textContent,ws); if(c.classList.contains('nolab')){c.classList.remove('nolab');} return c.outerHTML;}).join('')}</div></div>`).join('')
    :`<div class="empty" style="padding-top:80px"><span class="tile">${ic('search','ico')}</span><b>No settings match “${esc(q.value)}”</b>Try “theme”, “model” or “approve”.</div>`);
  kb=-1; scroll.scrollTop=0;
}
function clearSearch(){ q.value=''; items.forEach(it=>it.classList.remove('dim')); col.querySelector('.res').hidden=true; pages.forEach(p=>p.hidden=p.dataset.id!==cur); items.forEach(i=>i.classList.toggle('on',i.dataset.id===cur)); counts(); }
q.addEventListener('input',search);
const resEl=col.querySelector('.res');
resEl.addEventListener('click',e=>{ const o=e.target.closest('[data-open]'); if(o){ const id=o.dataset.open; q.value=''; show(id); counts(); return; }
  // mirror a change back to the real row
  const r=e.target.closest('.row[data-src]'); if(r) setTimeout(()=>{ const src=document.getElementById(r.dataset.src); if(!src) return; const a=r.querySelectorAll('[data-def]'), b=src.querySelectorAll('[data-def]'); a.forEach((el,i)=>b[i]&&setCtl(b[i],el.dataset.v)); refreshRow(src); applyDeps(col); counts(); },0); });
document.addEventListener('keydown',e=>{
  if((e.metaKey||e.ctrlKey)&&e.key.toLowerCase()==='f'){ e.preventDefault(); q.focus(); q.select(); return; }
  if(e.key==='Escape'){ if(q.value){ clearSearch(); show(cur);} else q.blur(); return; }
  const inRes=!resEl.hidden, rows=[...resEl.querySelectorAll('.row')];
  if(inRes&&(e.key==='ArrowDown'||e.key==='ArrowUp')&&rows.length){ e.preventDefault(); kb=Math.max(0,Math.min(rows.length-1,kb+(e.key==='ArrowDown'?1:-1))); rows.forEach((r,i)=>r.classList.toggle('kb',i===kb)); rows[kb].scrollIntoView({block:'nearest'}); return; }
  if(inRes&&e.key==='Enter'&&kb>=0){ const r=rows[kb], src=document.getElementById(r.dataset.src), pid=src.closest('.page').dataset.id; q.value=''; q.blur(); show(pid,src.id); counts(); return; }
  if(document.activeElement.matches('input,textarea')) return;
  if(e.key==='ArrowDown'||e.key==='ArrowUp'){ e.preventDefault(); const i=PAGES.findIndex(p=>p.id===cur); const n=PAGES[(i+(e.key==='ArrowDown'?1:-1)+PAGES.length)%PAGES.length]; show(n.id); nav.querySelector('.it.on').scrollIntoView({block:'nearest'}); }
});
initRows(col); applyDeps(col); counts();
show((location.hash.slice(1)&&PAGE[location.hash.slice(1)])?location.hash.slice(1):'general');
addEventListener('hashchange',()=>{const h=location.hash.slice(1); if(PAGE[h]&&h!==cur) show(h);});
mockBar('A · Two-pane, typographic','Direction B','v1-b.html'+location.search);
const qs=new URLSearchParams(location.search).get('q'); if(qs){ q.value=qs; search(); }
})();
