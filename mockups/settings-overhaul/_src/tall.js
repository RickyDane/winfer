async (page) => {
  const P='/Users/rickyperlick/Coding/winfer/.playwright-mcp/';
  const ids=['general','theme','browser','agents','winfer-code','home','accounts','ai','voice','jarvis','plugins','skills','usage','mobile','connect','data','updates','diagnostics'];
  const jobs=[['light',900],['dark',1120]];
  for (const [th,w] of jobs) {
    await page.setViewportSize({width:w+32,height:2600});
    for (const id of ids) {
      await page.setViewportSize({width:1200,height:2650}); await page.goto(`http://127.0.0.1:8792/v1-b.html?theme=${th}&mw=${w}&mh=2560&nomock=1#${id}`); await page.waitForTimeout(100);
      
      const n = await page.evaluate(()=>document.querySelectorAll('.page:not([hidden]) > [data-tabs] > .utabs > span').length) || 1;
      for (let t=0;t<n;t++){
        if(n>1) await page.evaluate(i=>document.querySelectorAll('.page:not([hidden]) > [data-tabs] > .utabs > span')[i].click(), t); await page.waitForTimeout(60);
        const hgt = await page.evaluate(()=>{const s=document.querySelector('.scroll'); return s.getBoundingClientRect().top + s.scrollHeight + 10;});
        await page.locator('.modal').screenshot({path:`${P}tall-${th}-${w}-${id}-${t}.png`, scale:'css', animations:'disabled'});
      }
    }
  }
  await page.setViewportSize({width:1152,height:792});
  return 'ok';
}
