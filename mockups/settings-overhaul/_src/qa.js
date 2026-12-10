async (page) => {
  // config via globalThis to allow reuse
  const C = { sizes:[['1120',1152,792],['900',932,672],['small',720,540]], themes:['light','dark'], tall:false };
  const ids=['general','theme','browser','agents','winfer-code','home','accounts','ai','voice','jarvis','plugins','skills','usage','mobile','connect','data','updates','diagnostics'];
  const out=[];
  for (const [sz,w,h] of C.sizes) for (const th of C.themes) {
    await page.setViewportSize({width:w,height:h});
    for (const id of ids) {
      await page.goto(`http://127.0.0.1:8792/v1-b.html?theme=${th}&mw=${w-32}&mh=${h-32}&nomock=1#${id}`); await page.waitForTimeout(50);
      const ntabs = await page.evaluate(()=>document.querySelectorAll('.page:not([hidden]) > [data-tabs] > .utabs > span').length) || 1;
      for (let t=0;t<ntabs;t++){
        if (ntabs>1) await page.evaluate(i=>document.querySelectorAll('.page:not([hidden]) > [data-tabs] > .utabs > span')[i].click(), t);
        const res = await page.evaluate(() => {
          const pg=document.querySelector('.page:not([hidden])'); const o=[];
          const vis=el=>{const r=el.getBoundingClientRect(); if(!r.width||!r.height) return false; let p=el; while(p&&p!==pg){ if(p.classList&&p.classList.contains('tpane')&&!p.classList.contains('on')) return false; p=p.parentElement;} return true;};
          // clipped text
          pg.querySelectorAll('*').forEach(el=>{ if(!vis(el)) return; const cs=getComputedStyle(el); if(el.scrollWidth>el.clientWidth+1 && /hidden|clip/.test(cs.overflowX) && el.textContent.trim() && !el.matches('.ubar,.ubar *,svg,svg *,.sk,.lvl,.thms,.tp,.tp *,.pv,.pv *')) o.push('CLIP '+(el.className&&el.className.baseVal===undefined?el.className:el.tagName)+': '+el.textContent.trim().slice(0,30)); });
          // label vs control overlap / control wrapped under label
          pg.querySelectorAll('.row').forEach(r=>{ if(!vis(r)) return; const a=r.querySelector(':scope>.tx'), b=r.querySelector(':scope>.ctl'); if(!a||!b) return; const A=a.getBoundingClientRect(), B=b.getBoundingClientRect(); if(B.left<A.right-1&&B.top<A.bottom-1&&B.bottom>A.top+1) o.push('OVERLAP row '+r.dataset.l); if(B.top>=A.bottom-2&&!r.classList.contains('stack')) o.push('STACKED row '+r.dataset.l); if(r.getBoundingClientRect().height>110&&!r.classList.contains('stack')) o.push('TALL row '+r.dataset.l+' '+Math.round(r.getBoundingClientRect().height)); });
          // icons centred in tiles
          pg.querySelectorAll('.tile,.auto,.star,.btn.i').forEach(t=>{ if(!vis(t)) return; const s=t.querySelector(':scope>svg'); if(!s) return; const T=t.getBoundingClientRect(), S=s.getBoundingClientRect(); if(Math.abs((T.left+T.right)/2-(S.left+S.right)/2)>1.5||Math.abs((T.top+T.bottom)/2-(S.top+S.bottom)/2)>1.5) o.push('OFFCENTER '+t.className); });
          // anything past the scroll container's right edge
          const R=document.querySelector('.scroll').getBoundingClientRect(); pg.querySelectorAll('*').forEach(el=>{ if(!vis(el)) return; const b=el.getBoundingClientRect(); if(b.right>R.right+1) o.push('OUT '+(el.getAttribute('class')||el.tagName)); });
          // sections / blocks overlapping the next one (e.g. a collapsed table spilling)
          const ss=[...pg.querySelectorAll('.sect')].filter(vis); for(let i=1;i<ss.length;i++){ const a=ss[i-1].getBoundingClientRect(), b=ss[i].getBoundingClientRect(); if(b.top<a.bottom-1) o.push('SECT-OVERLAP '+(ss[i].querySelector('h2')?.textContent||i)); }
          pg.querySelectorAll('.sect>.main>*').forEach(el=>{ if(!vis(el)) return; [...el.querySelectorAll('table,.cards,.picks,.acct,.orow,.lacc')].forEach(t=>{ const r=t.getBoundingClientRect(), p=el.getBoundingClientRect(); if(r.bottom>p.bottom+1||r.right>p.right+1) o.push('SPILL '+t.className); }); });
          // text clipped by fixed-height boxes (lines overlapping)
          pg.querySelectorAll('table').forEach(t=>{ if(vis(t)&&t.getBoundingClientRect().width<200) o.push('TABLE-NARROW'); });
          return [...new Set(o)];
        });
        if(res.length) out.push(`${sz}/${th}/${id}#${t}: `+res.slice(0,8).join(' | '));
      }
    }
  }
  await page.setViewportSize({width:1152,height:792});
  return out.join('\n')||'clean';
}
