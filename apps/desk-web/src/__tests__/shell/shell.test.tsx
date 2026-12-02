// @vitest-environment jsdom
import { act, fireEvent } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { groups, names, route } from '../../routes';
import { resetBook, setEnv } from '../../theme/book';
import { setTheme } from '../../theme/theme';
import { createMock } from '../../mocks';
import { $, navigate, renderApp, useMock } from '../helpers/app';

const click = async (el: Element) => act(async () => void fireEvent.click(el));

beforeEach(() => {
  localStorage.clear();
  resetBook();
  setTheme('light');
});
afterEach(() => {
  resetBook();
  setTheme('light');
  document.body.className = '';
});

const MOCK_ORDER = ['desk', 'opportunities', 'room', 'orders', 'receipts', 'mandates', 'guard', 'models', 'studio', 'strategies', 'lab', 'performance', 'providers', 'brokers', 'golive', 'settings', 'audit'];

describe('routes', () => {
  test('17 routes in the mock order, three groups', () => {
    expect(groups.map(([g]) => g)).toEqual(['Trading', 'Agents & research', 'Administration']);
    expect(groups.flatMap(([, items]) => items)).toEqual(MOCK_ORDER);
    expect(Object.keys(names).sort()).toEqual([...MOCK_ORDER].sort());
    expect(names.orders).toBe('Positions & orders');
  });

  test('unknown hash falls back to the desk', () => {
    location.hash = '#nope';
    expect(route()).toBe('desk');
    location.hash = '#audit';
    expect(route()).toBe('audit');
  });
});

describe('rail and top bar', () => {
  test('nav renders 17 links in order with aria-current on the active one', async () => {
    await renderApp('orders');
    const links = [...document.querySelectorAll('#nav nav a.navlink')];
    expect(links.map((a) => a.getAttribute('href'))).toEqual(MOCK_ORDER.map((k) => '#' + k));
    expect(links.map((a) => a.querySelector('.navlabel')!.textContent)).toEqual(MOCK_ORDER.map((k) => names[k as keyof typeof names]));
    expect(links.filter((a) => a.hasAttribute('aria-current')).map((a) => a.getAttribute('href'))).toEqual(['#orders']);
    expect([...document.querySelectorAll('#nav .navgroup')].map((g) => g.textContent)).toEqual(['Trading', 'Agents & research', 'Administration']);
    expect($('#nav a.brand').getAttribute('aria-label')).toBe('Ennead AI home');
    expect($('#nav').className).toBe('rail');
  });

  test('top bar: crumb, command button, topstats', async () => {
    await renderApp('lab');
    expect($('#crumb').textContent).toBe('Evaluation lab');
    expect($('button.cmd').textContent).toBe('Ask the deskCtrl K');
    // the seeded run R-1042 is awaiting approval: the crew mark and the count come from its snapshot (one agent working)
    await vi.waitFor(() => expect($('#topstats a.crew').getAttribute('aria-label')).toBe('Agent crew: 1 working. Open Agent Room'));
    expect($('#topstats a.crew').textContent).toBe('1 working');
    expect(document.querySelectorAll('#topstats .mark i.act')).toHaveLength(1);
    // the clock chip is the server clock (10:10 ET at the seeded run's clock)
    expect([...document.querySelectorAll('#topstats .chip')].map((c) => c.textContent)).toContain('10:10 ET');
    expect([...document.querySelectorAll('.envsw button')].map((b) => b.textContent)).toEqual(['Paper', 'Live']);
    expect($('#quicknav button').getAttribute('aria-current')).toBe('page');
  });

  test('chrome ids and landmarks exist once', async () => {
    await renderApp('desk');
    for (const id of ['#main', '#dialog', '#dialogBody', '#toast', '#announce', '#quicknav', '#livestrip', '#topstats']) expect(document.querySelectorAll(id)).toHaveLength(1);
    expect($('a.skip').textContent).toBe('Skip to content');
    expect($('#announce').getAttribute('aria-live')).toBe('polite');
    expect($('#main').getAttribute('tabindex')).toBe('-1');
  });

  test('quick nav: four links and More', async () => {
    await renderApp('desk');
    expect([...document.querySelectorAll('#quicknav a')].map((a) => a.textContent)).toEqual(['Desk', 'Ideas', 'Agents1', 'Positions']);
    // the mock seed has one proposal waiting: badge, rail count and the decisions chip agree
    expect($('#quicknav .badge').textContent).toBe('1');
    expect($('#nav a[href="#room"] .count').getAttribute('aria-label')).toBe('1 waiting');
    expect($('#topstats a.chip.attn').textContent).toBe('1 decision waiting');
    // v8: the chip is hidden on phones
    expect($('#topstats a.chip.attn').className).toBe('chip attn hide-sm');
    expect($('#quicknav a[aria-current=page]').getAttribute('href')).toBe('#desk');
    expect($('#quicknav button').hasAttribute('aria-current')).toBe(false);
  });
});

describe('v8 shell: phone brand and the Ask button', () => {
  test('#mbrand is the first child of header.top, once', async () => {
    await renderApp('desk');
    expect(document.querySelectorAll('#mbrand')).toHaveLength(1);
    const brand = $('#mbrand');
    expect($('header.top').firstElementChild).toBe(brand);
    expect(brand.tagName).toBe('A');
    expect(brand.className).toBe('mbrand');
    expect(brand.getAttribute('href')).toBe('#desk');
    expect(brand.getAttribute('aria-label')).toBe('Ennead home');
    // Ennead_10 brand: the animated nine-dot logo and the wordmark (mock brandHTML)
    expect(brand.querySelector('svg.logo')!.getAttribute('viewBox')).toBe('0 0 30 30');
    expect(brand.querySelectorAll('svg.logo circle.lg-dot')).toHaveLength(8);
    expect(brand.querySelectorAll('svg.logo circle.lg-mid')).toHaveLength(1);
    expect(brand.querySelectorAll('svg.logo circle.lg-ring')).toHaveLength(1);
    expect(brand.querySelector('circle.lg-mid')!.getAttribute('style')).toContain('fill: var(--accent)');
    expect(brand.querySelector(':scope > b')!.outerHTML).toBe('<b class="wordmark">Ennead<span class="ai">AI</span></b>');
    // the rest of the top bar keeps the v8 order
    expect([...$('header.top').children].map((c) => c.className)).toEqual(['mbrand', 'crumb', 'cmd', 'topright']);
  });

  test('.fab sits after #quicknav, outside .shell, with the v8 markup', async () => {
    await renderApp('desk');
    expect(document.querySelectorAll('.fab')).toHaveLength(1);
    const fab = $('.fab');
    expect(fab.closest('.shell')).toBeNull();
    expect($('#quicknav').nextElementSibling).toBe(fab);
    expect(fab.nextElementSibling).toBe($('#dialog'));
    expect(fab.outerHTML).toBe(
      '<button type="button" class="fab" data-do="search" aria-label="Ask the desk"><span class="ico" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="M4 5h16v11H10l-5 4v-4H4z M8.5 10.5h.01 M12 10.5h.01 M15.5 10.5h.01"></path></svg></span><span class="lbl">Ask the desk</span></button>',
    );
  });

  test('the .cmd button keeps the v8 markup', async () => {
    await renderApp('desk');
    expect($('button.cmd').outerHTML).toBe(
      '<button type="button" class="cmd" data-do="search"><span class="ico" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="M15 15l6 6 M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0"></path></svg></span>Ask the desk<kbd>Ctrl K</kbd></button>',
    );
  });
});

describe('theme', () => {
  test('toggle flips data-theme, label and persists', async () => {
    await renderApp('desk');
    expect(document.documentElement.dataset.theme).toBe('light');
    const t = () => $('button[data-do=theme]');
    expect(t().getAttribute('aria-label')).toBe('Switch to dark theme');
    await click(t());
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(t().getAttribute('aria-label')).toBe('Switch to light theme');
    expect(localStorage.getItem('ennead-theme')).toBe('dark');
    await click(t());
    expect(document.documentElement.dataset.theme).toBe('light');
  });

  test('the workspace preference wins over the first-paint cache, and a toggle is saved to it', async () => {
    const mock = useMock(createMock({ engine: 'ennead', theme: 'dark' }));
    localStorage.setItem('ennead-theme', 'light');
    await renderApp('desk', mock);
    await vi.waitFor(() => expect(document.documentElement.dataset.theme).toBe('dark'));
    await click($('button[data-do=theme]'));
    await vi.waitFor(() => expect(mock.world!.preferences.theme).toBe('light'));
  });
});

describe('new research run on the locked live book', () => {
  test('the Agent Room action toasts and goes to Live access', async () => {
    const { mock } = await renderApp('desk');
    await click($('button[data-do=env][data-arg=live]'));
    await navigate(mock, 'room');
    await click($('#main button[data-do=newRun]'));
    expect($('#toast').textContent).toBe('Live trading is locked. Finish live access setup first.');
    expect(location.hash).toBe('#golive');
  });
});

describe('mock server world', () => {
  test('survives a reload through sessionStorage', async () => {
    sessionStorage.clear();
    const first = createMock({ engine: 'ennead', persist: 'w' });
    await first.fetch('/v1/accounts/00000000-0000-4000-8000-000000000002/pause', { method: 'POST', body: '{}' }).catch(() => undefined);
    first.world!.guards.paper.daily_loss = false;
    first.world!.save();
    first.dispose();
    const second = createMock({ engine: 'ennead', persist: 'w' });
    expect(second.world!.guards.paper.daily_loss).toBe(false);
    second.dispose();
    sessionStorage.clear();
    const fresh = createMock({ engine: 'ennead', persist: 'w' });
    expect(fresh.world!.guards.paper.daily_loss).toBe(true);
    fresh.dispose();
  });
});

describe('book: Paper / Live', () => {
  test('live adds is-live, the strip and the locked banner; paper removes them', async () => {
    await renderApp('desk');
    expect(document.body.classList.contains('is-live')).toBe(false);
    expect($('#livestrip').innerHTML).toBe('');
    expect(document.querySelector('.attn-item')).toBeNull();
    await click($('.envsw button.lv'));
    expect(document.body.classList.contains('is-live')).toBe(true);
    expect($('.envsw button.lv').getAttribute('aria-pressed')).toBe('true');
    expect($('#livestrip .livestrip b').textContent).toBe('LIVE');
    expect($('#main .attn-item b').textContent).toBe('Live trading is locked');
    expect($('#main .attn-item a').getAttribute('href')).toBe('#golive');
    expect($('#toast').textContent).toBe('Live book · same screens, same controls');
    await navigate((await import('../../mocks')).createMock(), 'golive');
    expect(document.querySelector('#main .attn-item')).toBeNull();
    await click($('.envsw button[data-arg=paper]'));
    expect(document.body.classList.contains('is-live')).toBe(false);
    expect($('#livestrip').innerHTML).toBe('');
    expect(document.querySelector('#main .attn-item')).toBeNull();
  });

  test('live stays locked: setEnv never arms anything', async () => {
    const { useBook } = await import('../../theme/book');
    let book!: ReturnType<typeof useBook>;
    const { renderHook } = await import('@testing-library/react');
    renderHook(() => (book = useBook()));
    act(() => setEnv('live'));
    expect(book.env).toBe('live');
    expect(book.liveArmed).toBe(false);
  });
});

describe('routing', () => {
  test('hash change sets title, crumb, focus and aria-current; unknown hash shows desk', async () => {
    const scroll = vi.spyOn(window, 'scrollTo').mockImplementation(() => {});
    const { mock } = await renderApp('desk');
    await navigate(mock, 'mandates');
    expect(document.title).toBe('Mandates · Ennead AI');
    expect($('#crumb').textContent).toBe('Mandates');
    expect(document.activeElement).toBe($('#main'));
    expect(scroll).toHaveBeenCalledWith(0, 0);
    expect($('#nav a[aria-current=page]').getAttribute('href')).toBe('#mandates');
    await navigate(mock, 'nope');
    expect(document.title).toBe('Desk · Ennead AI');
    expect($('#crumb').textContent).toBe('Desk');
    await navigate(mock, 'guard');
    expect($('#main h1').textContent).toBe('Safety controls');
    await navigate(mock, 'models');
    expect($('#main h1').textContent).toBe('The mind behind each agent');
    await navigate(mock, 'golive');
    expect($('#main h1').textContent).toBe('Live access');
    scroll.mockRestore();
  });
});

describe('More', () => {
  test('More lists every screen under its group; following a link closes it', async () => {
    await renderApp('orders');
    await click($('#quicknav button[data-do=more]'));
    expect($('#dialogTitle').textContent).toBe('All screens');
    expect([...document.querySelectorAll('#dialogBody .eyebrow')].map((e) => e.textContent)).toEqual(['Trading', 'Agents & research', 'Administration']);
    expect(document.querySelectorAll('#dialogBody a.palitem')).toHaveLength(17);
    await click($('#dialogBody a[href="#audit"]'));
    expect($('#dialog').hasAttribute('open')).toBe(false);
  });
});
