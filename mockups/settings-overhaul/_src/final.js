async (page) => {
  const P='/Users/rickyperlick/Coding/winfer/.playwright-mcp/';
  const ids=['general','theme','browser','agents','winfer-code','home','accounts','ai','voice','jarvis','plugins','skills','usage','mobile','connect','data','updates','diagnostics'];
  const name={'theme':'appearance','winfer-code':'winfercode','ai':'smart-features','data':'backup'};
  for (const [sz,w,h] of [['1120',1120,760],['900',900,640]]) for (const th of ['light','dark']) for (const id of ids) {
    await page.setViewportSize({width:1200,height:850});
    await page.goto(`http://127.0.0.1:8792/v1-b.html?theme=${th}&mw=${w}&mh=${h}&nomock=1&f=${sz}${th}${id}#${id}`); await page.waitForTimeout(120);
    await page.locator('.modal').screenshot({path:`${P}b-${name[id]||id}-${th}-${sz}.png`, scale:'css'});
  }
  return 'ok';
}
