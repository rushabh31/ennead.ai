// @vitest-environment jsdom
/**
 * Ask the desk in the app against the mock server: the three entry points, focus, the thread, ordering and the
 * write-free actions. Value-independent on purpose (the mock world's fixture moves with A's slice); exact copy is
 * asserted in ask-answer.test.tsx.
 */
import { act, fireEvent } from '@testing-library/react';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { closeDialog } from '../../shell/dialog';
import { resetAskLog } from '../../shell/ask/log';
import { resetBook } from '../../theme/book';
import { setTheme } from '../../theme/theme';
import { $, renderApp, settled } from '../helpers/app';
import type { Mock } from '../../mocks';

const click = async (el: Element) => act(async () => void fireEvent.click(el));
const isOpen = () => $('#dialog').hasAttribute('open');

async function submit(mock: Mock, q: string) {
  await act(async () => {
    $<HTMLInputElement>('#askInput').value = q;
    fireEvent.submit($('#askForm'));
  });
  await settled(mock);
}
const thread = () => [...document.querySelectorAll('#askThread > div')].map((d) => d.className);

beforeEach(() => {
  localStorage.clear();
  resetBook();
  setTheme('light');
  resetAskLog();
});

describe('Ask the desk: entry points and focus', () => {
  test('.cmd reads "Ask the desk", opens Ask with the input focused, and gets focus back on close', async () => {
    await renderApp('desk');
    expect($('button.cmd').textContent).toBe('Ask the deskCtrl K');
    await click($('button.cmd'));
    expect(isOpen()).toBe(true);
    expect($('#dialogTitle').textContent).toBe('Ask the desk');
    expect(document.activeElement).toBe($('#askInput'));
    await act(async () => {
      closeDialog();
      $('#dialog').dispatchEvent(new Event('close'));
    });
    expect(document.activeElement).toBe($('button.cmd'));
  });

  test('the FAB opens Ask and focus returns to the FAB', async () => {
    await renderApp('orders');
    await click($('.fab'));
    expect(isOpen()).toBe(true);
    expect(document.activeElement).toBe($('#askInput'));
    await act(async () => {
      closeDialog();
      $('#dialog').dispatchEvent(new Event('close'));
    });
    expect(document.activeElement).toBe($('.fab'));
  });

  test.each([{ ctrlKey: true }, { metaKey: true }])('%o + K opens Ask; ignored while a dialog is open', async (mod) => {
    await renderApp('desk');
    await act(async () => void fireEvent.keyDown(document, { key: 'k', ...mod }));
    expect($('#dialogTitle').textContent).toBe('Ask the desk');
    expect(document.activeElement).toBe($('#askInput'));
    await click($('#quicknav button[data-do=more]'));
    expect($('#dialogTitle').textContent).toBe('All screens');
    await act(async () => void fireEvent.keyDown(document, { key: 'k', ...mod }));
    expect($('#dialogTitle').textContent).toBe('All screens');
  });

  test('the dialog body has the reference skeleton', async () => {
    await renderApp('desk');
    await click($('button.cmd'));
    const body = $('#dialogBody');
    expect([...body.children].map((c) => c.tagName.toLowerCase() + '.' + c.className)).toEqual(['p.dim', 'div.askthread', 'div.chips', 'form.askform']);
    expect($('#askThread').getAttribute('aria-live')).toBe('polite');
    expect([...document.querySelectorAll('#dialogBody .chips button.chipbtn')].map((b) => b.getAttribute('data-arg'))).toHaveLength(8);
    const input = $<HTMLInputElement>('#askInput');
    expect(input.hasAttribute('type')).toBe(false);
    expect(input.getAttribute('placeholder')).toBe('Ask about this trade, or type a screen name');
    expect($('#askForm label.sr').getAttribute('for')).toBe('askInput');
    expect($('#askForm button[type=submit]').className).toBe('btn primary');
  });
});

describe('Ask the desk: the thread', () => {
  test('a chip adds the question, then an answer; the thread survives reopening', async () => {
    const { mock } = await renderApp('desk');
    await click($('button.cmd'));
    await click($('#dialogBody button[data-arg="What needs me?"]'));
    await settled(mock);
    await vi.waitFor(() => expect(thread()).toEqual(['askq', 'aska']));
    expect($('#askThread .askq').textContent).toBe('What needs me?');
    expect($('#askThread .aska .who').textContent).toBe('Coordinator');
    await act(async () => closeDialog());
    await click($('button.cmd'));
    expect(thread()).toEqual(['askq', 'aska']);
  });

  test('two quick questions answer in order; the log keeps the last 12 entries', async () => {
    const { mock } = await renderApp('desk');
    await click($('button.cmd'));
    await act(async () => {
      for (const q of ['perf', 'li']) {
        $<HTMLInputElement>('#askInput').value = q;
        fireEvent.submit($('#askForm'));
      }
    });
    await settled(mock);
    await vi.waitFor(() => expect(thread()).toHaveLength(4));
    const texts = [...document.querySelectorAll('#askThread > div')].map((d) => (d.classList.contains('askq') ? d.textContent : d.querySelector('.body p')?.textContent));
    expect(texts[0]).toBe('perf');
    expect(texts[1]).toBe('Here you go:');
    expect(texts[2]).toBe('li');
    expect(texts[3]).toMatch(/^I can answer from this run’s recorded evidence/);
    for (let i = 0; i < 6; i++) await submit(mock, 'audit');
    await vi.waitFor(() => expect(thread()).toHaveLength(12));
    expect($('#askThread .askq').textContent).toBe('audit');
    expect($<HTMLInputElement>('#askInput').value).toBe('');
  });

  test('typing "approve it" offers no approve control', async () => {
    const { mock } = await renderApp('desk');
    await click($('button.cmd'));
    await submit(mock, 'approve it');
    await vi.waitFor(() => expect(thread()).toEqual(['askq', 'aska']));
    expect($('#askThread .aska .body p').textContent).toBe('I cannot approve or decline for you. That decision is always yours.');
    for (const el of document.querySelectorAll('#askThread [data-do]')) expect(el.getAttribute('data-do')).not.toMatch(/approve|decline/);
  });

  test('Pause all entries only pauses', async () => {
    const { mock } = await renderApp('desk');
    await click($('button.cmd'));
    await submit(mock, 'pause');
    await vi.waitFor(() => expect(document.querySelector('#askThread [data-do=guardPause]')).not.toBeNull());
    const before = mock.calls.length;
    await click($('#askThread [data-do=guardPause]'));
    await settled(mock);
    const writes = mock.calls.slice(before).filter((c) => c.method !== 'GET');
    expect(writes.map((c) => c.operation)).toEqual(['pauseAccount']);
    expect(writes.some((c) => /resume|approve|decline|executeFlatten/i.test(c.operation))).toBe(false);
  });
});
