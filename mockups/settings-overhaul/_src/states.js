async (page) => {
  const P='/Users/rickyperlick/Coding/winfer/.playwright-mcp/'; await page.setViewportSize({width:1200,height:850});
  const go=async (th,w,h,id)=>{ await page.goto(`http://127.0.0.1:8792/v1-b.html?theme=${th}&mw=${w}&mh=${h}&nomock=1&s=${Math.random()}#${id}`); await page.waitForTimeout(120); };
  const shot=async n=>page.locator('.modal').screenshot({path:P+n,scale:'css'});
  // search popover at 900 and small
  await go('light',900,640,'general'); await page.focus('#q'); await page.keyboard.type('model'); await page.keyboard.press('ArrowDown'); await page.waitForTimeout(80); await shot('b-search-light-900.png');
  await go('dark',688,508,'general'); await page.focus('#q'); await page.keyboard.type('a'); await page.waitForTimeout(80); await shot('b-search-dark-small.png');
  await go('light',900,640,'general'); await page.focus('#q'); await page.keyboard.type('zzzq'); await page.waitForTimeout(80); await shot('b-search-empty-light-900.png');
  // hover + focus states
  await go('light',900,640,'winfer-code'); 
  await page.locator('.page:not([hidden]) .sub').first().hover({force:true}).catch(()=>{}); await page.waitForTimeout(60); await shot('b-hover-light-900.png');
  await page.locator('.page:not([hidden]) [data-c="t"]').first().focus(); await page.keyboard.press('Tab'); await page.waitForTimeout(60); await shot('b-focus-light-900.png');
  // scrolled state
  await go('dark',1120,760,'voice'); await page.evaluate(()=>{document.querySelector('.scroll').scrollTop=600}); await page.waitForTimeout(100); await shot('b-voice-scrolled-dark-1120.png');
  return 'ok';
}
