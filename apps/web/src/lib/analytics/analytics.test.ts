import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest';

const mocks = vi.hoisted(() => ({
  touch: false,
  distinctId: 'anon-id',
  identified: false,
  capture: vi.fn(),
  identify: vi.fn(),
  init: vi.fn(),
  group: vi.fn(),
  resetGroups: vi.fn(),
  groups: {} as Record<string, string>,
  unregister: vi.fn(),
  reset: vi.fn(),
  setPersonProperties: vi.fn(),
  setPersonPropertiesForFlags: vi.fn(),
  gtag: vi.fn(),
  fbq: vi.fn(),
}));

vi.mock('@core/mobile/isTouchDevice', () => ({
  isTouchDevice: () => mocks.touch,
}));
vi.mock('@core/constant/featureFlags', () => ({
  DEV_MODE_ENV: false,
  LOCAL_ONLY: false,
  PROD_MODE_ENV: true,
}));
vi.mock('posthog-js', () => ({
  PostHog: class {
    capture = mocks.capture;
    identify = mocks.identify;
    get_distinct_id = () => mocks.distinctId;
    _isIdentified = () => mocks.identified;
    init = mocks.init;
    group = mocks.group;
    resetGroups = mocks.resetGroups;
    getGroups = () => mocks.groups;
    unregister = mocks.unregister;
    reset = mocks.reset;
    setPersonProperties = mocks.setPersonProperties;
    setPersonPropertiesForFlags = mocks.setPersonPropertiesForFlags;
  },
}));

// The first import transforms the whole analytics graph, which can take
// longer than a test's timeout on a cold runner; later imports after
// `vi.resetModules()` reuse the transform.
beforeAll(async () => {
  await import('./analytics');
}, 60_000);

beforeEach(() => {
  vi.resetModules();
  vi.clearAllMocks();
  vi.stubEnv('DEV', false);
  vi.stubEnv('VITE_POSTHOG_API_KEY', '');
  vi.stubGlobal('gtag', mocks.gtag);
  vi.stubGlobal('fbq', mocks.fbq);
  mocks.touch = false;
  mocks.groups = {};
  mocks.distinctId = 'anon-id';
  mocks.identified = false;
  localStorage.clear();
  mocks.identify.mockImplementation((id: string) => {
    // PostHog drops identify() when this browser is already identified as
    // someone else. Callers have to merge instead of switching.
    if (mocks.identified && mocks.distinctId !== id) return;
    mocks.distinctId = id;
    mocks.identified = true;
  });
});

const HOST = 'https://us.i.posthog.com';

/** The build values that start PostHog. */
function startPosthog() {
  vi.stubEnv('VITE_POSTHOG_ENABLED', 'true');
  vi.stubEnv('VITE_POSTHOG_API_KEY', 'test-key');
  vi.stubEnv('VITE_POSTHOG_HOST', HOST);
}

async function useNodeCrypto() {
  const { webcrypto } = await import('node:crypto');
  vi.stubGlobal('crypto', webcrypto);
}

/** Lets the identify hash (Web Crypto) finish. */
async function settleIdentify() {
  for (let i = 0; i < 5; i += 1) {
    await new Promise((resolve) => setTimeout(resolve));
  }
}

afterEach(() => {
  document.head.replaceChildren();
  document.cookie =
    'macro_mobile_email_attribution=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/';
  window.history.replaceState({}, '', '/');
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function hasMetaPixel() {
  return document.head.innerHTML.includes('connect.facebook.net');
}

describe('Meta pixel', () => {
  it('loads no Google or Meta tag and sends nothing without the opt-in', async () => {
    const { analytics } = await import('./analytics');
    expect(hasMetaPixel()).toBe(false);
    expect(document.head.innerHTML).not.toContain('googletagmanager');

    analytics.trackMeta('Lead', {}, { eventID: 'test-lead' });
    analytics.track('test_custom_event', {}, ['meta-pixel', 'ga']);
    analytics.identify('test-user', { os: 'macOS' });
    analytics.pageView('Inbox');

    expect(mocks.fbq).not.toHaveBeenCalled();
    expect(mocks.gtag).not.toHaveBeenCalled();
  });

  it.each([false, true])(
    'keeps Meta initialization and tracking on web when opted in (touch: %s)',
    async (touch) => {
      mocks.touch = touch;
      vi.stubEnv('VITE_ENABLE_AD_TRACKING', 'true');
      const { analytics } = await import('./analytics');
      expect(hasMetaPixel()).toBe(true);

      analytics.trackMeta('Lead', {}, { eventID: 'test-lead' });
      analytics.track('test_custom_event', {}, ['meta-pixel']);
      analytics.identify('test-user', {});
      analytics.pageView('Inbox');

      expect(mocks.fbq).toHaveBeenCalledWith(
        'track',
        'Lead',
        expect.objectContaining({
          macro_device: touch ? 'mobile-web' : 'desktop-web',
        }),
        { eventID: 'test-lead' }
      );
      expect(mocks.fbq).toHaveBeenCalledWith(
        'trackCustom',
        'test_custom_event',
        expect.any(Object),
        undefined
      );
      expect(mocks.fbq).toHaveBeenCalledWith(
        'init',
        expect.any(String),
        expect.objectContaining({ external_id: 'test-user' })
      );
      expect(mocks.fbq).toHaveBeenCalledWith(
        'track',
        'PageView',
        expect.objectContaining({ content_name: 'Inbox' })
      );
    }
  );
});

describe('PostHog flag environment', () => {
  it('sends the build environment with flag requests from load and after reset', async () => {
    startPosthog();
    const { analytics } = await import('./analytics');
    const { loaded } = mocks.init.mock.calls[0][1];

    // posthog-js calls `loaded` before its first `/flags` request.
    loaded({ setPersonPropertiesForFlags: mocks.setPersonPropertiesForFlags });
    expect(mocks.setPersonPropertiesForFlags).toHaveBeenLastCalledWith(
      { environment: 'prod' },
      false
    );

    mocks.setPersonPropertiesForFlags.mockClear();
    analytics.reset();
    expect(mocks.reset).toHaveBeenCalled();
    expect(mocks.setPersonPropertiesForFlags).toHaveBeenCalledWith(
      { environment: 'prod' },
      false
    );
    expect(mocks.reset.mock.invocationCallOrder[0]).toBeLessThan(
      mocks.setPersonPropertiesForFlags.mock.invocationCallOrder[0]
    );
  });
});

describe('PostHog exception frames', () => {
  it('overwrites persisted document identity on automatic events, including after reset', async () => {
    startPosthog();
    const { analytics } = await import('./analytics');
    const { frontendInstanceId } = await import(
      '@app/observability/frontend-instance'
    );
    const beforeSend = mocks.init.mock.calls[0][1].before_send;
    for (const event of ['$pageview', '$exception']) {
      analytics.reset();
      expect(
        beforeSend({
          event,
          properties: { frontend_instance_id: 'old-document' },
        }).properties.frontend_instance_id
      ).toBe(frontendInstanceId);
    }
  });
  async function beforeSendException(value: string, filenames: string[]) {
    startPosthog();
    await import('./analytics');
    const beforeSend = mocks.init.mock.calls[0][1].before_send;
    return beforeSend({
      event: '$exception',
      properties: {
        $exception_values: [value],
        $exception_list: [
          {
            type: 'Error',
            value,
            stacktrace: {
              type: 'raw',
              frames: filenames.map((filename) => ({
                platform: 'web:javascript',
                filename,
                lineno: 27,
                colno: 40048,
              })),
            },
          },
        ],
      },
    });
  }

  async function sendException(filenames: string[]) {
    const event = await beforeSendException('boom', filenames);
    return event.properties.$exception_list[0].stacktrace.frames.map(
      (frame: { filename: string }) => frame.filename
    );
  }

  it('drops the ResizeObserver loop warning, which browsers report with a trailing period', async () => {
    expect(
      await beforeSendException(
        'ResizeObserver loop completed with undelivered notifications.',
        ['https://macro.com/app/app-gifhAVYj.js']
      )
    ).toBeNull();
  });

  it('drops errors thrown by browser extensions', async () => {
    expect(
      await beforeSendException(
        "Cannot read properties of undefined (reading 'M_ID')",
        [
          'https://macro.com/app/app-gifhAVYj.js',
          'chrome-extension://eppiocemhmnlbhjplcgkofciiegomcon/content.js',
        ]
      )
    ).toBeNull();
  });

  it('keeps app errors that only pass through an extension frame', async () => {
    expect(
      await beforeSendException('boom', [
        'chrome-extension://eppiocemhmnlbhjplcgkofciiegomcon/content.js',
        'https://macro.com/app/app-gifhAVYj.js',
      ])
    ).not.toBeNull();
  });

  it('leaves web frames untouched', async () => {
    expect(
      await sendException(['https://macro.com/app/app-gifhAVYj.js'])
    ).toEqual(['https://macro.com/app/app-gifhAVYj.js']);
  });
});

describe('interface language', () => {
  beforeEach(startPosthog);

  it('records the language once, and again when it changes', async () => {
    const { analytics } = await import('./analytics');

    analytics.setInterfaceLanguage('de');
    analytics.setInterfaceLanguage('de');
    analytics.setInterfaceLanguage('ja');

    expect(mocks.setPersonProperties.mock.calls).toEqual([
      [{ interface_language: 'de' }],
      [{ interface_language: 'ja' }],
    ]);
  });

  it('records the same language again after logout resets PostHog', async () => {
    const { analytics } = await import('./analytics');

    analytics.setInterfaceLanguage('de');
    analytics.reset();
    analytics.setInterfaceLanguage('de');

    expect(mocks.reset).toHaveBeenCalledTimes(1);
    expect(mocks.setPersonProperties).toHaveBeenCalledTimes(2);
  });
});

describe('PostHog team group', () => {
  const team = {
    id: '00000000-0000-0000-0000-000000000001',
    name: 'Acme',
    enterprise: false,
  };

  beforeEach(startPosthog);

  it('groups events by team id and plan, never its name', async () => {
    const { analytics } = await import('./analytics');

    analytics.setTeamGroup(team);
    analytics.setTeamGroup(team);
    analytics.setTeamGroup({ ...team, name: 'Acme Inc' });
    analytics.setTeamGroup({ ...team, enterprise: true });

    expect(mocks.group.mock.calls).toEqual([
      ['team', team.id, { enterprise: false }],
      ['team', team.id, { enterprise: true }],
    ]);
  });

  it('sets the group again after logout resets PostHog', async () => {
    const { analytics } = await import('./analytics');

    analytics.setTeamGroup(team);
    analytics.reset();
    analytics.setTeamGroup(team);

    expect(mocks.reset).toHaveBeenCalledTimes(1);
    expect(mocks.group).toHaveBeenCalledTimes(2);
  });

  it('clears the team group only when one is set', async () => {
    const { analytics } = await import('./analytics');

    analytics.clearTeamGroup();
    expect(mocks.resetGroups).not.toHaveBeenCalled();

    mocks.groups = { team: team.id };
    analytics.clearTeamGroup();
    expect(mocks.resetGroups).toHaveBeenCalledTimes(1);
  });
});

describe('PostHog start', () => {
  it('stays off unless the build switch is on, even with a key and host', async () => {
    vi.stubEnv('VITE_POSTHOG_API_KEY', 'test-key');
    vi.stubEnv('VITE_POSTHOG_HOST', HOST);
    const { analytics } = await import('./analytics');

    expect(mocks.init).not.toHaveBeenCalled();
    expect(analytics.posthogStarted).toBe(false);
    analytics.track('open_view', { viewId: 'home' });
    analytics.pageView('home');
    expect(mocks.capture).not.toHaveBeenCalled();
  });

  it('does not load PostHog for a visit with Global Privacy Control on', async () => {
    startPosthog();
    vi.stubGlobal('navigator', { ...navigator, globalPrivacyControl: true });
    const { analytics } = await import('./analytics');

    expect(mocks.init).not.toHaveBeenCalled();
    expect(analytics.posthogStarted).toBe(false);
    analytics.identify('macro|person@example.com', { os: 'macOS' });
    analytics.track('open_view', { viewId: 'home' });
    await settleIdentify();
    expect(mocks.identify).not.toHaveBeenCalled();
    expect(mocks.capture).not.toHaveBeenCalled();
  });

  it.each([
    'https://macro-prox.macroverse.workers.dev/i/ph',
    'https://ph.macro.com',
    '',
  ])('refuses the host %j', async (host) => {
    startPosthog();
    vi.stubEnv('VITE_POSTHOG_HOST', host);
    const { analytics } = await import('./analytics');

    expect(mocks.init).not.toHaveBeenCalled();
    expect(analytics.posthogStarted).toBe(false);
  });

  it('keeps everything in memory and masks replay and autocapture', async () => {
    startPosthog();
    const { analytics } = await import('./analytics');
    const [key, config] = mocks.init.mock.calls[0];

    expect(analytics.posthogStarted).toBe(true);
    expect(key).toBe('test-key');
    expect(config).toMatchObject({
      api_host: HOST,
      ui_host: 'https://us.posthog.com',
      persistence: 'memory',
      mask_all_text: true,
      mask_all_element_attributes: true,
      session_recording: {
        maskAllInputs: true,
        maskTextSelector: '*',
        blockSelector: '[data-analytics-private]',
      },
      disable_surveys: true,
    });
    expect(config.prepare_external_dependency_script).toBeUndefined();
  });
});

describe('PostHog identity', () => {
  beforeEach(async () => {
    startPosthog();
    await useNodeCrypto();
  });

  it('identifies with an opaque id and no email, and stores nothing', async () => {
    const { analytics } = await import('./analytics');
    analytics.identify('macro|person@example.com', { os: 'macOS' });
    await settleIdentify();

    expect(mocks.identify).toHaveBeenCalledTimes(1);
    const [distinctId, properties] = mocks.identify.mock.calls[0];
    expect(distinctId).toMatch(/^u_[0-9a-f]{32}$/);
    expect(JSON.stringify(mocks.identify.mock.calls)).not.toMatch(
      /person|example|@|macro\|/
    );
    expect(properties).toEqual({ os: 'macOS' });
    // No email merge: nothing else is captured, nothing is kept in storage.
    expect(mocks.capture).not.toHaveBeenCalled();
    expect(localStorage.length).toBe(0);
  });

  it('gives an account the same id on every load', async () => {
    const { opaqueAnalyticsId } = await import('./posthog-privacy');
    const first = await opaqueAnalyticsId('macro|person@example.com');
    expect(await opaqueAnalyticsId('macro|person@example.com')).toBe(first);
    expect(await opaqueAnalyticsId('macro|other@example.com')).not.toBe(first);
  });

  it('does not identify an account that signed out while its id was hashed', async () => {
    const { analytics } = await import('./analytics');
    analytics.identify('macro|person@example.com', {});
    analytics.reset();
    await settleIdentify();

    expect(mocks.identify).not.toHaveBeenCalled();
  });
});

describe('PostHog before_send', () => {
  async function beforeSend() {
    startPosthog();
    await import('./analytics');
    return mocks.init.mock.calls[0][1].before_send;
  }

  it('drops personal and money properties and scrubs URLs', async () => {
    window.history.replaceState({}, '', '/app/md/doc-1');
    const send = await beforeSend();
    const event = send({
      event: 'upload_file',
      properties: {
        token: 'test-key',
        distinct_id: 'u_1',
        fileName: 'Q3 plan for Jane.pdf',
        fileType: 'pdf',
        amountCents: 500,
        viewId: 'macro|jane@example.com',
        $current_url:
          'https://console.amalgament.com/app/search?q=jane&utm_source=ad#x',
      },
      $set: { email: 'jane@example.com', interface_language: 'en' },
    });

    expect(event.properties).toMatchObject({
      token: 'test-key',
      distinct_id: 'u_1',
      fileType: 'pdf',
      viewId: 'macro|[email]',
      $current_url: 'https://console.amalgament.com/app/search?utm_source=ad',
    });
    expect(event.properties.fileName).toBeUndefined();
    expect(event.properties.amountCents).toBeUndefined();
    expect(event.$set).toEqual({ interface_language: 'en' });
  });

  it('sends only the page view from billing and usage pages', async () => {
    window.history.replaceState({}, '', '/app/settings/billing');
    const send = await beforeSend();

    expect(send({ event: '$pageview', properties: {} })).not.toBeNull();
    expect(send({ event: '$autocapture', properties: {} })).toBeNull();
    expect(send({ event: '$snapshot', properties: {} })).toBeNull();
    expect(send({ event: '$exception', properties: {} })).toBeNull();
  });
});

describe('mobile email signup attribution', () => {
  beforeEach(async () => {
    startPosthog();
    await useNodeCrypto();
  });

  it('copies the desktop link parameters onto the person and does not apply them again', async () => {
    window.history.replaceState(
      {},
      '',
      '/app/signup?signup_flow=mobile_email&utm_source=facebook&utm_campaign=spring'
    );
    const { rememberMobileEmailAttribution } = await import(
      './signupAttribution'
    );
    rememberMobileEmailAttribution();
    window.history.replaceState({}, '', '/app/onboarding');

    const { analytics } = await import('./analytics');
    analytics.identify('user-id', {});
    await settleIdentify();

    expect(mocks.setPersonProperties).toHaveBeenCalledWith(
      {
        signup_flow: 'mobile_email',
        utm_source: 'facebook',
        utm_campaign: 'spring',
      },
      {
        $initial_signup_flow: 'mobile_email',
        $initial_utm_source: 'facebook',
        $initial_utm_campaign: 'spring',
      }
    );
    expect(mocks.setPersonProperties).toHaveBeenCalledTimes(1);

    analytics.identify('other-user', {});
    await settleIdentify();
    expect(mocks.setPersonProperties).toHaveBeenCalledTimes(1);
  });

  it('keeps the desktop link parameters when applying them fails', async () => {
    window.history.replaceState(
      {},
      '',
      '/app/signup?signup_flow=mobile_email&utm_source=facebook'
    );
    const { rememberMobileEmailAttribution, mobileEmailPersonProperties } =
      await import('./signupAttribution');
    rememberMobileEmailAttribution();
    window.history.replaceState({}, '', '/app/onboarding');
    mocks.setPersonProperties.mockImplementationOnce(() => {
      throw new Error('posthog down');
    });
    vi.spyOn(console, 'error').mockImplementation(() => {});

    const { analytics } = await import('./analytics');
    analytics.identify('user-id', {});
    await settleIdentify();

    expect(mobileEmailPersonProperties()?.set.utm_source).toBe('facebook');
  });
});
