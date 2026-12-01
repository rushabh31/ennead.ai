/**
 * Approve the seeded proposal and compare the tape, the inspector and the receipt at bars
 * 11, 12, 13, 20 and 23, both at 4x. The tape is held at each bar: in the prototype by driving its
 * timer with the fake clock and pausing, in the app by a database trigger that pauses the server
 * clock on reaching the bar (as tests/acceptance does). Runs last: it changes the install.
 */
import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { DATABASE_FILE } from './env';
import { isPrototype, open, shot } from './parity';

const BARS = [11, 12, 13, 20, 23];

function holdAtBars(): void {
  const database = process.env.DESK_E2E_DATABASE ?? readFileSync(DATABASE_FILE, 'utf8').trim();
  execFileSync('psql', [
    '-h', 'localhost', '-d', database, '-v', 'ON_ERROR_STOP=1', '-qc',
    `CREATE OR REPLACE FUNCTION desk.test_hold() RETURNS trigger LANGUAGE plpgsql AS
       $$ BEGIN IF NEW.bar IN (${BARS.slice(0, -1).join(',')}) AND OLD.bar < NEW.bar THEN NEW.paused := true; END IF;
          RETURN NEW; END $$;
     DROP TRIGGER IF EXISTS test_hold ON desk.run_clock;
     CREATE TRIGGER test_hold BEFORE UPDATE ON desk.run_clock
       FOR EACH ROW EXECUTE FUNCTION desk.test_hold();`,
  ]);
}

const slider = (page: Page) => page.getByRole('slider', { name: 'Inspect candle' });
const play = (page: Page) => page.locator('.tplay');
const speed = (page: Page) => page.getByRole('button', { name: 'Change playback speed' });

async function setSpeed4(page: Page) {
  for (let i = 0; i < 3 && (await speed(page).textContent()) !== '4×'; i++) {
    const before = (await speed(page).textContent())!;
    await speed(page).click();
    await expect(speed(page)).not.toHaveText(before);
  }
  await expect(speed(page)).toHaveText('4×');
}

/** Leaves the tape paused (or ended) at `bar`. */
async function reach(page: Page, info: TestInfo, bar: number) {
  if (isPrototype(info)) {
    for (let i = 0; i < 40 && Number(await slider(page).getAttribute('max')) < bar; i++)
      await page.clock.runFor(450);
    await expect(slider(page)).toHaveAttribute('max', String(bar));
    if ((await play(page).textContent()) === 'Pause') await play(page).click();
    await page.clock.runFor(5000); // toasts expire
  } else await expect(slider(page)).toHaveAttribute('max', String(bar), { timeout: 30_000 });
  await expect(play(page)).toHaveText(bar === 23 ? 'Replay session' : 'Start stream');
}

test('approval to final receipt', async ({ page }, info) => {
  if (!isPrototype(info)) holdAtBars();
  await open(page, info, 'room');
  await page.getByRole('button', { name: 'Review entry' }).first().click();
  if (isPrototype(info)) await page.clock.pauseAt(new Date('2026-11-20T15:20:00Z'));
  await page.getByRole('button', { name: 'Approve & stream paper trade' }).click();
  await expect(page.locator('#dialog')).not.toHaveAttribute('open', '');

  for (const bar of BARS) {
    if (bar !== BARS[0]) await play(page).click(); // resume
    else await setSpeed4(page);
    await reach(page, info, bar);
    if (bar === 23 && !isPrototype(info)) {
      // plan F.5: the app opens the receipt by itself when the run closes
      await expect(page.locator('#dialog')).toHaveAttribute('open', '');
      await page.getByRole('button', { name: 'Close dialog' }).click();
    }
    // the outcome review is written just after the run closes
    if (bar === 23) await expect(page.locator('.inspectbody h3')).toHaveText('Receipt reconciled');
    await shot(page, info, `flow-tape-${bar}`, page.locator('.tapepanel'));
    await shot(page, info, `flow-inspector-${bar}`, page.locator('.inspectpanel'));
  }

  await page.goto(isPrototype(info) ? info.project.use.baseURL + '#receipts' : '/#receipts');
  await page.getByRole('button', { name: 'Open receipt' }).first().click();
  await expect(page.locator('#dialog')).toContainText('+$26.40');
  await expect(page.locator('body')).not.toContainText('Loading…');
  await shot(page, info, 'flow-receipt-dialog', page.locator('#dialog'));
});
