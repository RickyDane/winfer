async (page) => {
  const ids=['general','theme','browser','agents','winfer-code','home','accounts','ai','voice','jarvis','plugins','skills','usage','mobile','connect','data','updates','diagnostics'];
  const sizes=[['L',1240,840],['S',800,560]];
  const out=[];
  for (const [sz,w,h] of sizes) for (const d of ['a','b']) for (const th of ['dark','light']) {
    await page.setViewportSize({width:w,height:h});
    for (const id of ids) {
      await page.goto(`http://127.0.0.1:8792/v1-${d}.html?theme=${th}&p=${id}#${id}`);
      await page.waitForTimeout(60);
      await page.screenshot({path:`/Users/rickyperlick/Coding/winfer/.playwright-mcp/so-${sz}-${d}-${th}-${id}.png`, scale:'css'});
      const bad = await page.evaluate(() => { const sc=document.querySelector('.scroll'); const r=sc.getBoundingClientRect(); const o=[];
        document.querySelectorAll('.page:not([hidden]) *').forEach(el=>{ const b=el.getBoundingClientRect(); if(b.width&&b.right>r.right+1&&getComputedStyle(el).position!=='absolute') o.push((el.tagName+'.'+(el.getAttribute('class')||'')).slice(0,40)); });
        return [...new Set(o)].slice(0,4); });
      if (bad.length) out.push(`${sz}/${d}/${th}/${id}: ${bad.join(', ')}`);
    }
  }
  await page.setViewportSize({width:1240,height:840});
  return out.join('\n') || 'no overflow';
}
