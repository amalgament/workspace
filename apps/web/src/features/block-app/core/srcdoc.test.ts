import { describe, expect, it, vi } from 'vitest';
import { scriptHashSource, sha256 } from './sha256';
import {
  APP_KIT_CSS,
  APP_SANDBOX,
  APP_THEME_TOKENS,
  appDocument,
  appPolicy,
  DATE_HELPERS,
  hostAppTheme,
  PAGE_HELPERS,
  SDK_PRELUDE,
  themeCss,
  WRAPPER_CSP,
  wrapperDocument,
  wrapperPolicy,
} from './srcdoc';

describe('the app frame document', () => {
  it('never grants the frame its host origin, popups or top navigation', () => {
    const tokens = APP_SANDBOX.split(' ');
    expect(tokens).toEqual(['allow-scripts', 'allow-forms']);
  });

  it('forbids every network request', () => {
    const policy = appPolicy(["'sha256-x'"]);
    expect(policy).toContain("default-src 'none'");
    expect(policy).toContain("connect-src 'none'");
    expect(policy).toContain("form-action 'none'");
    expect(policy).toContain("frame-src 'none'");
    expect(policy).toContain("webrtc 'block'");
    expect(policy).not.toMatch(/https?:/);
  });

  it('runs only the prelude and the app script, by hash', () => {
    const html = appDocument({
      html: '<p onclick="steal()">hi</p>',
      css: '',
      js: 'const a = 1;\r\nconst b = 2;',
    });
    const policy = /content="(default-src[^"]*)"/.exec(html)?.[1] ?? '';
    const scriptSrc = policy
      .split('; ')
      .find((directive) => directive.startsWith('script-src'));
    expect(scriptSrc).not.toContain('unsafe');
    const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].map(
      (found) => found[1] ?? ''
    );
    expect(scripts).toHaveLength(2);
    // Each script's text, as the parser will see it, matches a listed hash.
    for (const script of scripts) {
      expect(script).not.toContain('\r');
      expect(scriptSrc).toContain(scriptHashSource(script));
    }
    // The app's code runs only where the prelude defined `workspace`.
    expect(scripts[1]).toMatch(
      /^if \(!Object\.getOwnPropertyDescriptor\(window, 'workspace'\)\) throw/
    );
  });

  it('hashes as SHA-256 does', () => {
    const hex = (bytes: Uint8Array) =>
      [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');
    expect(hex(sha256(new TextEncoder().encode('abc')))).toBe(
      'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
    );
    expect(hex(sha256(new Uint8Array(0)))).toBe(
      'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
    );
    expect(hex(sha256(new TextEncoder().encode('a'.repeat(1000))))).toBe(
      '41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3'
    );
  });

  it('applies the policy before any app markup or script', () => {
    const html = appDocument({
      html: '<meta http-equiv="Content-Security-Policy" content="default-src *">',
      css: '',
      js: '',
    });
    const policy = html.indexOf('Content-Security-Policy');
    expect(policy).toBeGreaterThan(-1);
    expect(policy).toBeLessThan(html.indexOf('<script>'));
    expect(policy).toBeLessThan(html.indexOf('<body>'));
  });

  it('keeps app code inside its own element', () => {
    const html = appDocument({
      html: '<p>hi</p>',
      css: 'p { color: red } </style><b id="escaped">x</b>',
      js: 'const end = "</script><img src=x>";',
    });
    expect(html).not.toContain('</style><b id="escaped">');
    expect(html).toContain('<\\/style><b id="escaped">');
    expect(html).toContain('<\\/script><img src=x>');
    expect(html.match(/<\/script>/g)).toHaveLength(2);
  });

  it('wraps the app in a frame that lets it navigate nowhere', () => {
    expect(WRAPPER_CSP).toContain("frame-src 'none'");
    expect(WRAPPER_CSP).toContain("child-src 'none'");
    expect(WRAPPER_CSP).not.toMatch(/https?:/);
    const html = wrapperDocument({
      html: '<p>hi</p>',
      css: '',
      js: 'const end = "</script><b id=\\"out\\">";',
    });
    // The app's document travels as an escaped string, never as markup.
    expect(html.match(/<script>/g)).toHaveLength(1);
    expect(html.match(/<\/script>/g)).toHaveLength(1);
    expect(html.indexOf('Content-Security-Policy')).toBeLessThan(
      html.indexOf('<script>')
    );
  });
});

describe('the workspace look in the app frame', () => {
  const dark = {
    light: false,
    tokens: {
      '--amg-bg': 'rgb(22, 22, 24)',
      '--amg-ink': 'rgb(237, 237, 239)',
    },
  };

  it('puts the kit and theme before the app styles, so the app wins', () => {
    const html = appDocument(
      { html: '<p>hi</p>', css: 'p { color: red }', js: '' },
      dark
    );
    const kit = html.indexOf(':where(button');
    const theme = html.indexOf('--amg-bg: rgb(22, 22, 24);');
    const own = html.indexOf('p { color: red }');
    expect(kit).toBeGreaterThan(-1);
    expect(theme).toBeGreaterThan(kit);
    expect(own).toBeGreaterThan(theme);
    expect(html).toContain('color-scheme: dark;');
  });

  it('styles plain controls with no specificity', () => {
    for (const selector of [
      'button',
      'input',
      'select',
      'textarea',
      'table',
      '.amg-card',
    ]) {
      expect(APP_KIT_CSS).toContain(selector);
    }
    // Every rule outside :root and the media query is wrapped in :where().
    const rules = APP_KIT_CSS.split('\n').filter(
      (line) => line && !line.startsWith(':root') && !line.startsWith('@media')
    );
    for (const rule of rules) expect(rule.startsWith(':where(')).toBe(true);
    expect(APP_KIT_CSS).not.toMatch(/https?:|url\(|@import/);
  });

  it('keeps hidden elements hidden whatever display an app sets', () => {
    // An app's own `#dialog { display: flex }` once beat `hidden`, so a
    // closed dialog covered the screen and swallowed every click.
    expect(APP_KIT_CSS).toContain(
      ':where([hidden]) { display: none !important; }'
    );
  });

  it('follows light mode', () => {
    expect(themeCss({ light: true, tokens: {} })).toContain(
      'color-scheme: light;'
    );
  });

  it('keeps a hostile token value out of the stylesheet', () => {
    const css = themeCss({
      light: false,
      tokens: {
        '--amg-bg': 'red; } body { display: none',
        '--amg-ink': '</style><script>x()</script>',
        '--amg-panel': 'url(https://evil.example/x) @import',
        '--not-a-token': 'blue',
        '--amg-accent': 'oklch(0.7 0.12 250)',
      },
    });
    expect(css).not.toContain('display: none');
    expect(css).not.toContain('<');
    expect(css).not.toContain('evil');
    expect(css).not.toContain('--not-a-token');
    expect(css).toContain('--amg-accent: oklch(0.7 0.12 250);');
  });

  it('reads the host tokens and theme', () => {
    const host: Record<string, string> = {
      '--color-accent': ' rgb(1, 2, 3) ',
      '--color-ink': 'red; } x {',
    };
    const computed = vi.spyOn(window, 'getComputedStyle').mockReturnValue({
      getPropertyValue: (name: string) => host[name] ?? '',
    } as unknown as CSSStyleDeclaration);
    const root = document.createElement('div');
    root.dataset.themeLight = 'true';
    const theme = hostAppTheme(root);
    computed.mockRestore();
    expect(theme.light).toBe(true);
    expect(theme.tokens['--amg-accent']).toBe('rgb(1, 2, 3)');
    expect(theme.tokens['--amg-ink']).toBeUndefined();
    for (const name of Object.keys(theme.tokens)) {
      expect(name in APP_THEME_TOKENS).toBe(true);
    }
  });

  it('keeps the frame policy and scripts unchanged by the theme', () => {
    const source = { html: '', css: '', js: 'const a = 1;' };
    const plain = appDocument(source);
    const themed = appDocument(source, dark);
    const policy = (html: string) =>
      /content="(default-src[^"]*)"/.exec(html)?.[1];
    expect(policy(themed)).toBe(policy(plain));
    expect(themed.match(/<script>/g)).toHaveLength(2);
    const wrapper = wrapperDocument({ html: '', css: '', js: '' }, dark);
    expect(wrapper).toContain('background: rgb(22, 22, 24);');
    expect(wrapper).not.toContain('background: white');
  });
});

describe('image hosts the manifest declares', () => {
  it('reach both frames as https sources and open nothing else', () => {
    const html = wrapperDocument({ html: '', css: '', js: '' }, undefined, [
      'images.example.com',
      'cdn.example.org',
    ]);
    const policies = [...html.matchAll(/default-src 'none'[^"\\]*/g)].map(
      (found) => found[0]
    );
    expect(policies.length).toBeGreaterThanOrEqual(2);
    for (const policy of policies) {
      expect(policy).toContain(
        'img-src data: blob: https://images.example.com https://cdn.example.org'
      );
    }
    expect(appPolicy(["'sha256-x'"], ['images.example.com'])).toContain(
      "connect-src 'none'"
    );
  });

  it('drops anything that is not a plain host name', () => {
    const policy = appPolicy(
      ["'sha256-x'"],
      [
        'images.example.com',
        "x.com; script-src 'unsafe-inline'",
        '*.example.com',
        'localhost',
        '203.0.113.7',
        'http://a.example.com',
        'a.example.com:8443',
        'Images.Example.com',
      ]
    );
    const images = policy
      .split('; ')
      .find((directive) => directive.startsWith('img-src'));
    expect(images).toBe('img-src data: blob: https://images.example.com');
    // The smuggled directive never reaches the policy: style-src keeps its
    // own 'unsafe-inline', but scripts still run by hash only.
    expect(policy).not.toContain('x.com');
    const scripts = policy
      .split('; ')
      .filter((directive) => directive.startsWith('script-src'));
    expect(scripts).toHaveLength(1);
    expect(scripts[0]).not.toContain('unsafe-inline');
  });

  it('changes nothing when none are declared', () => {
    expect(wrapperPolicy([])).toBe(WRAPPER_CSP);
  });
});

describe('the date helpers in the app frame', () => {
  type Dates = {
    formatDate: (
      value: unknown,
      options?: Intl.DateTimeFormatOptions
    ) => string;
    today: () => string;
  };
  // The prelude evaluates the same text inside the frame.
  const dates = new Function(`return ${DATE_HELPERS};`)() as Dates;

  it('are on the workspace global', () => {
    expect(SDK_PRELUDE).toContain(DATE_HELPERS);
    expect(SDK_PRELUDE).toContain('formatDate: dates.formatDate');
    expect(SDK_PRELUDE).toContain('today: dates.today');
    expect(DATE_HELPERS).not.toContain('\\');
  });

  it('show a calendar day as that day in the viewer zone', () => {
    expect(dates.formatDate('2026-11-01')).toBe(
      new Date(2026, 10, 1).toLocaleDateString()
    );
    expect(dates.formatDate('2026-11-01', { day: 'numeric' })).toBe('1');
  });

  it('show an instant as itself and pass through what is not a date', () => {
    const instant = '2026-11-06T09:30:00Z';
    expect(dates.formatDate(instant)).toBe(new Date(instant).toLocaleString());
    expect(dates.formatDate(null)).toBe('');
    expect(dates.formatDate('')).toBe('');
    expect(dates.formatDate('soon')).toBe('soon');
  });

  it('give today as a calendar day', () => {
    const now = new Date();
    const [year, month, day] = dates.today().split('-').map(Number);
    expect([year, month, day]).toEqual([
      now.getFullYear(),
      now.getMonth() + 1,
      now.getDate(),
    ]);
    expect(dates.today()).toMatch(/^\d{4}-\d{2}-\d{2}$/);
  });
});

describe('the control borders in the app frame', () => {
  it('outline text inputs, selects and textareas with the visible edge', () => {
    const controls = APP_KIT_CSS.split('\n').find((line) =>
      line.startsWith(':where(input:not(')
    );
    expect(controls).toContain('border: 1px solid var(--amg-edge);');
  });
});

describe('the app kit at phone width', () => {
  it('keeps typical layouts inside a narrow frame without specificity', () => {
    for (const rule of [
      ':where(img, video) { max-width: 100%; }',
      ':where(pre) { max-width: 100%; overflow-x: auto; }',
      ':where(th, td) { overflow-wrap: anywhere; }',
      'minmax(min(220px, 100%), 1fr)',
    ]) {
      expect(APP_KIT_CSS).toContain(rule);
    }
    // Existing apps keep their own box model: a global border-box would
    // narrow every fixed-width, padded element already shipped.
    expect(APP_KIT_CSS).not.toContain(':where(*)');
    const body = APP_KIT_CSS.split('\n').find((line) =>
      line.startsWith(':where(body)')
    );
    expect(body).toContain('overflow-wrap: break-word;');
    for (const flex of [
      ':where(.amg-toolbar)',
      ':where(.amg-row)',
      ':where(nav:not(.amg-sidebar), .amg-nav)',
    ]) {
      const line = APP_KIT_CSS.split('\n').find((l) => l.startsWith(flex));
      expect(line).toContain('flex-wrap: wrap;');
    }
    // A nav keeps its links together at the start instead of spreading
    // them across the page.
    const nav = APP_KIT_CSS.split('\n').find((l) =>
      l.startsWith(':where(nav:not(.amg-sidebar), .amg-nav)')
    );
    expect(nav).toContain('justify-content: flex-start;');
    // The kit's sidebar is a nav too; the nav rule comes later, so it must
    // skip the sidebar or it would wrap the sidebar's rows into columns.
    expect(APP_KIT_CSS).not.toContain(':where(nav,');
    expect(APP_KIT_CSS).not.toContain(':where(nav >');
  });
});

describe('the app UI kit', () => {
  const kitRules = APP_KIT_CSS.split('\n').filter((line) =>
    line.includes('.amg-')
  );

  it('offers the documented classes', () => {
    for (const name of [
      'amg-page',
      'amg-section',
      'amg-stack',
      'amg-row',
      'amg-grow',
      'amg-grid',
      'amg-toolbar',
      'amg-nav',
      'amg-card',
      'amg-panel',
      'amg-list',
      'amg-scroll',
      'amg-field',
      'amg-help',
      'amg-input',
      'amg-btn',
      'amg-primary',
      'amg-secondary',
      'amg-accent',
      'amg-ghost',
      'amg-danger',
      'amg-sm',
      'amg-lg',
      'amg-badge',
      'amg-empty',
      'amg-muted',
      'amg-error',
      'amg-app',
      'amg-header',
      'amg-actions',
      'amg-body',
      'amg-sidebar',
      'amg-main',
      'amg-heading',
      'amg-item',
      'amg-meta',
      'amg-selected',
      'amg-table',
      'amg-tabs',
      'amg-tab',
      'amg-modal',
      'amg-modal-actions',
      'amg-empty-art',
      'amg-pill',
      'amg-icon',
      'amg-success',
      'amg-warning',
      'amg-outline',
    ]) {
      expect(kitRules.some((rule) => rule.includes(`.${name}`))).toBe(true);
    }
  });

  it('colors every kit class from the workspace tokens', () => {
    for (const rule of kitRules) {
      expect(rule).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(|hsla?\(/i);
    }
    const card = kitRules.find((rule) => rule.startsWith(':where(.amg-card'));
    expect(card).toContain('var(--amg-edge-muted)');
    const panel = kitRules.find((rule) =>
      rule.startsWith(':where(.amg-panel)')
    );
    expect(panel).toContain('var(--amg-panel)');
  });

  it('lets controls and rows shrink and wrap at phone width', () => {
    const controls = APP_KIT_CSS.split('\n').find((line) =>
      line.startsWith(':where(input:not(')
    );
    expect(controls).toContain('.amg-input');
    expect(controls).toContain('min-width: 0;');
    expect(APP_KIT_CSS).toContain(
      ':where(.amg-page > *, .amg-section > *, .amg-stack > *, .amg-row > *, .amg-toolbar > *, .amg-field > *) { min-width: 0; }'
    );
    const list = kitRules.find((rule) =>
      rule.startsWith(':where(.amg-list > li)')
    );
    expect(list).toContain('flex-wrap: wrap;');
    expect(APP_KIT_CSS).toContain(
      ':where(.amg-scroll) { max-width: 100%; overflow-x: auto; }'
    );
  });
});

describe('site pages in the frame', () => {
  type Pages = {
    page: () => { path: string } & PromiseLike<{ path: string }>;
    navigate: (path: unknown) => Promise<{ path: string }>;
  };
  const pagesIn = (host: EventTarget) =>
    (new Function(`return ${PAGE_HELPERS};`)() as (h: EventTarget) => Pages)(
      host
    );

  it('starts on the home page and announces every move', async () => {
    const host = new EventTarget();
    const seen: string[] = [];
    host.addEventListener('workspace:navigate', (event) =>
      seen.push((event as CustomEvent<{ path: string }>).detail.path)
    );
    const pages = pagesIn(host);
    expect(await pages.page()).toEqual({ path: '/' });
    expect(await pages.navigate('/contact')).toEqual({ path: '/contact' });
    expect(await pages.page()).toEqual({ path: '/contact' });
    expect(seen).toEqual(['/contact']);
  });

  it('answers page() at once, with the new page already set when the event fires', async () => {
    const host = new EventTarget();
    const pages = pagesIn(host);
    // An app reads workspace.page().path without awaiting, as the tool guide shows.
    expect(pages.page().path).toBe('/');
    expect(JSON.stringify(pages.page())).toBe('{"path":"/"}');
    const shown: string[] = [];
    host.addEventListener('workspace:navigate', () =>
      shown.push(pages.page().path)
    );
    await pages.navigate('/contact');
    expect(shown).toEqual(['/contact']);
    expect(pages.page().path).toBe('/contact');
    // Awaiting or chaining it, as the other calls are used, still works.
    expect(await pages.page()).toEqual({ path: '/contact' });
    expect(await pages.page().then((value) => value.path)).toBe('/contact');
    // A refused move leaves the page where it was.
    await expect(pages.navigate('Contact')).rejects.toThrow('page path');
    expect(pages.page().path).toBe('/contact');
  });

  it('gives each app frame its own page, starting at /', async () => {
    const first = pagesIn(new EventTarget());
    const second = pagesIn(new EventTarget());
    await first.navigate('/about');
    expect(first.page().path).toBe('/about');
    expect(second.page().path).toBe('/');
  });

  it('refuses a path that is not a page path', async () => {
    const pages = pagesIn(new EventTarget());
    for (const bad of [
      'contact',
      '/Contact',
      '/contact/',
      'https://x.example',
      3,
    ])
      await expect(pages.navigate(bad)).rejects.toThrow('page path');
    expect(SDK_PRELUDE).toContain(PAGE_HELPERS);
    expect(PAGE_HELPERS).not.toContain('\\');
  });
});
