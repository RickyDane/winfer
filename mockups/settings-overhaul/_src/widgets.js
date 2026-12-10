/* ===== visual widgets: QR, usage chart, spark ===== */
function qr(seed=11,n=29){
  let s=seed; const r=()=>(s=(s*16807)%2147483647)/2147483647;
  const on=(x,y)=>{
    const f=(fx,fy)=>x>=fx&&x<fx+7&&y>=fy&&y<fy+7;
    for(const [fx,fy] of [[0,0],[n-7,0],[0,n-7]]) if(f(fx,fy)){const dx=x-fx,dy=y-fy; return dx===0||dy===0||dx===6||dy===6||(dx>=2&&dx<=4&&dy>=2&&dy<=4);}
    if((x<8&&y<8)||(x>n-9&&y<8)||(x<8&&y>n-9)) return false;
    if(x===6||y===6) return (x+y)%2===0;
    return r()>.52;
  };
  let p=''; for(let y=0;y<n;y++)for(let x=0;x<n;x++) if(on(x,y)) p+=`M${x},${y}h1v1h-1z`;
  return `<div class="qr"><svg viewBox="-1 -1 ${n+2} ${n+2}" shape-rendering="crispEdges"><path d="${p}" fill="#111"/></svg></div>`;
}
const UC={claude:'var(--c-claude)',codex:'var(--c-codex)',agy:'var(--c-agy)'};
function usageChart(days=14){
  let s=7; const r=()=>(s=(s*16807)%2147483647)/2147483647;
  const d=[]; for(let i=days-1;i>=0;i--){const dt=new Date(2026,11,9-i); const we=dt.getDay()===0||dt.getDay()===6;
    d.push({lab:String(dt.getDate()),claude:(we?.8:1.8)+r()*1.6,codex:i<4?0:r()*.7,agy:.2+r()*.5});}
  const W=640,H=150,L=34,n=d.length,max=Math.max(...d.map(x=>x.claude+x.codex+x.agy))*1.12,step=(W-L)/n,bw=Math.min(22,step*.56);
  let g=''; [.25,.5,.75,1].forEach(f=>g+=`<line x1="${L}" x2="${W}" y1="${H-f*H}" y2="${H-f*H}" ${f===1?'stroke-dasharray="2 3"':''}/><text x="0" y="${H-f*H+3}">${(f*max).toFixed(1)}M</text>`);
  let b=''; d.forEach((x,i)=>{let yy=H; const cx=L+i*step+(step-bw)/2;
    ['claude','codex','agy'].forEach(p=>{const h=x[p]/max*H; if(h>.6){b+=`<rect x="${cx.toFixed(1)}" y="${(yy-h).toFixed(1)}" width="${bw.toFixed(1)}" height="${h.toFixed(1)}" rx="2" fill="${UC[p]}" opacity="${i===n-1?1:.82}"/>`; yy-=h+1.5;}});
    if(i%2===0||i===n-1) b+=`<text x="${(cx+bw/2).toFixed(1)}" y="${H+14}" text-anchor="middle">${i===n-1?'Today':x.lab}</text>`;});
  return `<svg class="uchart" viewBox="0 -4 ${W} ${H+20}">${g}<line x1="${L}" x2="${W}" y1="${H}" y2="${H}"/>${b}</svg>`;
}
const lim=(lab,used,val,reset,cls='')=>`<div class="lim ${cls}"><span>${lab}</span><div class="ubar ${cls}"><i style="width:${used}%"></i></div><span class="lv">${val}</span><span class="lr">${reset}</span></div>`;
