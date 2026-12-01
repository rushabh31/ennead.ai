// @vitest-environment jsdom
import { createElement } from 'react';
import { act, render } from '@testing-library/react';
import { go, route } from '../routes';
import { screens } from '../screens';
import { closeDialog, DialogHost, openDialog } from '../shell/dialog';
import { clockAt, moneyStr } from '../ui/format';
import { Table } from '../ui/primitives';
import { prototypeDialogText, prototypeMainText } from './prototype';

test('shared helpers', () => {
  expect(moneyStr('25884.60')).toBe('$25,884.60');
  expect(clockAt(2)).toBe('10:02');
  location.hash = 'nope';
  expect(route()).toBe('desk');
  go('room');
  expect(route()).toBe('room');
  expect(Object.keys(screens)).toHaveLength(17);
});

test('table cells carry data-label and class, no wrapper div', () => {
  const { container } = render(createElement(Table, { headers: ['A', ''], rows: [['x', 'y']], numCols: [0] }));
  expect(container.querySelector('tbody')!.innerHTML).toBe(
    '<tr><td data-label="A" class="num">x</td><td data-label="Action" class="">y</td></tr>',
  );
});

test('dialog host renders the body into the shell dialog', () => {
  document.body.innerHTML =
    '<dialog id="dialog"><h2 id="dialogTitle"></h2><div id="dialogBody"></div></dialog><div id="host"></div>';
  render(createElement(DialogHost), { container: document.querySelector<HTMLElement>('#host')! });
  act(() => openDialog('Title', 'Body'));
  expect(document.querySelector('#dialog')!.textContent).toBe('TitleBody');
  act(() => closeDialog());
  expect(document.querySelector('#dialogBody')!.textContent).toBe('');
});

test('the prototype renders in jsdom', async () => {
  expect(await prototypeMainText('desk')).toContain('Desk overview');
  expect(await prototypeMainText('room')).toContain('Agent Room');
  expect(await prototypeDialogText('search')).not.toBe('');
});
