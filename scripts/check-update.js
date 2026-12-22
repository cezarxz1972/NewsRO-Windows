// Drives the installed app the way a person would: Setări › Caută actualizări › Instalează.
const { chromium } = require('playwright-core');

(async () => {
  let browser;
  for (let i = 0; !browser; i++) {
    browser = await chromium.connectOverCDP('http://127.0.0.1:9222').catch((e) => { if (i > 30) throw e; });
    if (!browser) await new Promise((r) => setTimeout(r, 1000));
  }
  const page = browser.contexts()[0].pages()[0];
  await page.waitForTimeout(5000);
  await page.click('[data-view="settings"]');
  await page.waitForSelector('#update-check, #update-install');
  if (await page.$('#update-check')) await page.click('#update-check');
  await page.waitForSelector('#update-install');
  await page.screenshot({ path: 'dist/settings.png' });
  await page.click('#update-install');
  // The installer closes the app; a message about failure means it stayed.
  const failed = await page.waitForSelector('text=Actualizarea nu a reușit', { timeout: 60000 }).then(() => true, () => false);
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
