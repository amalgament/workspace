import { brand } from '@core/constant/brand';
import ArrowUpIcon from '@icon/system/regular/arrow-up.svg';
import CaretDownIcon from '@icon/system/regular/caret-down.svg';
import { For, type JSX, Match, Show, Switch } from 'solid-js';

function EvidenceLink(props: { href: string; children: JSX.Element }) {
  return (
    <a
      href={props.href}
      target="_blank"
      rel="noreferrer"
      class="rounded-sm text-ink-muted underline decoration-ink-extra-muted underline-offset-4 hover:text-ink focus-visible:outline-1 focus-visible:outline-offset-4 focus-visible:outline-ink"
    >
      {props.children}
    </a>
  );
}

type TrustQuestion = { title: string; answer: JSX.Element };

const GOOGLE_QUESTIONS: TrustQuestion[] = [
  {
    title: 'Why does Google ask for these permissions?',
    answer: (
      <>
        Gmail access lets {brand().name} read, send, organize, and move messages
        to trash. Contacts help suggest recipients; mail settings support your
        signature and filters. When you connect Calendar, its permissions let{' '}
        {brand().name} show your calendars and create or update events. Google
        shows the exact permissions before you approve.
      </>
    ),
  },
  {
    title: `Does ${brand().name} get my Google password?`,
    answer: (
      <>
        No. You sign in and approve access on Google. Google gives{' '}
        {brand().name} authorization for the permissions you approve; your
        Google password stays with Google.
      </>
    ),
  },
  {
    title: 'How do I revoke access?',
    answer: (
      <>
        You can disconnect in {brand().name}’s Settings or revoke access from
        your Google account. Revoking access and deleting data already stored in{' '}
        {brand().name} are separate actions. You can request account and data
        deletion as described in our{' '}
        <EvidenceLink href={brand().links.privacy}>Privacy Policy</EvidenceLink>
        .
      </>
    ),
  },
];

/** Microsoft sign-in is identity-only; Outlook access is its own consent. */
const MICROSOFT_QUESTIONS: TrustQuestion[] = [
  {
    title: `What does Microsoft sign-in share with ${brand().name}?`,
    answer: (
      <>
        Only your identity: your name, email address, and Microsoft account ID.
        Microsoft may describe this as signing you in, viewing your basic
        profile, and keeping that access. Sign-in alone doesn’t give{' '}
        {brand().name} your mail or calendar.
      </>
    ),
  },
  {
    title: 'Why does Outlook ask for more permissions?',
    answer: (
      <>
        After you sign in, {brand().name} asks Microsoft separately for Outlook
        access. Mail access lets {brand().name} read, send, and organize
        messages; contacts help suggest recipients; mailbox settings support
        your inbox rules and time zone; calendar access lets {brand().name} show
        your calendars and create or update events. Microsoft shows the exact
        permissions before you approve, and you can skip this step and connect
        later in Settings.
      </>
    ),
  },
  {
    title: `What if my organization needs an admin to approve ${brand().name}?`,
    answer: (
      <>
        Some work and school accounts let only an administrator approve apps. If
        that stops Microsoft sign-in, continue with your email instead. If it
        stops the Outlook connection, skip it for now; your {brand().name}{' '}
        account still works, and you can connect once an admin approves.
      </>
    ),
  },
];

const SECURITY_QUESTIONS: TrustQuestion[] = [
  {
    title: 'What happens when I use an agent?',
    answer: (
      <>
        When you use an agent, information needed for your request is processed
        by its model provider. {brand().name} stores the workspace content
        needed to provide the service.
      </>
    ),
  },
  {
    title: 'Where can I read the data policies?',
    answer: (
      <>
        Our{' '}
        <EvidenceLink href={brand().links.privacy}>Privacy Policy</EvidenceLink>{' '}
        and{' '}
        <EvidenceLink href={brand().links.terms}>
          Terms of Service
        </EvidenceLink>{' '}
        describe how your data is handled.
      </>
    ),
  },
];

/**
 * Optional reading about data handling and Google permissions. Compliance,
 * certification, and model-provider retention claims were removed with the
 * white-label: add them back only once the operator of this deployment holds
 * them. Policy links come from `brand().links`.
 */
export function OnboardingTrustDetails(props: {
  topic: 'security' | 'google';
  /**
   * The step also offers Microsoft: adds what Microsoft sign-in asks for and
   * the Outlook consent that follows it.
   */
  microsoft?: boolean;
  /** Fine print shown under the policy links, such as sign-up terms. */
  legal?: JSX.Element;
}) {
  const google = () => props.topic === 'google';
  const microsoft = () => google() && props.microsoft === true;
  const questions = () => {
    if (!google()) return SECURITY_QUESTIONS;
    return microsoft()
      ? [...GOOGLE_QUESTIONS, ...MICROSOFT_QUESTIONS]
      : GOOGLE_QUESTIONS;
  };

  return (
    <section class="mx-auto w-full max-w-[608px] px-6 pb-20 pt-20 font-[Inter_Variable] text-sm leading-7 text-ink-muted sm:pb-28 sm:pt-24 sm:text-[15px]">
      <div class="mb-10 h-px w-12 bg-edge" aria-hidden="true" />
      <p class="mb-4 text-xs text-ink-extra-muted">
        <Switch fallback="Security & privacy">
          <Match when={microsoft()}>
            Google or Microsoft account connection
          </Match>
          <Match when={google()}>Google account connection</Match>
        </Switch>
      </p>
      <h2
        tabindex="-1"
        class="mb-7 text-2xl font-medium leading-8 tracking-tight text-ink outline-none sm:text-[28px] sm:leading-9"
      >
        {google() ? 'Email and calendar permissions' : 'Data protection'}
      </h2>
      <div class="space-y-5">
        <Show
          when={google()}
          fallback={
            <>
              <p>
                {brand().name} stores your workspace content to provide the
                service.
              </p>
              <p>The FAQs below link to our data policies.</p>
            </>
          }
        >
          <p>
            {brand().name} requests Google account access to read, send, and
            organize email and manage connected calendars. Google lists the
            permissions before you approve the connection.
          </p>
          <p>
            {brand().name}’s email agents show you the draft and ask for your
            approval before sending.
          </p>
          <p>
            You sign in through Google. {brand().name} does not receive your
            Google password. Your {brand().name} sign-in stays the same; adding
            a personal account is optional. You can disconnect in {brand().name}
            ’s Settings or revoke access from your Google account.
          </p>
        </Show>
      </div>
      <Show when={microsoft()}>
        <h3 class="mb-3 mt-12 text-base font-medium text-ink">
          Continuing with Microsoft
        </h3>
        <div class="space-y-5">
          <p>
            Signing in with Microsoft asks only for your identity: your name,
            email address, and Microsoft account ID. It doesn’t give{' '}
            {brand().name} your mail or calendar.
          </p>
          <p>
            Outlook mail and calendar access is a separate Microsoft consent
            that follows sign-in. Microsoft lists those permissions before you
            approve, and you can skip it and connect later.
          </p>
          <p>
            {brand().name} does not receive your Microsoft password. You can
            disconnect Outlook in {brand().name}’s Settings or remove{' '}
            {brand().name}’s access from your Microsoft account.
          </p>
        </div>
      </Show>
      <h3 class="mb-3 mt-12 text-base font-medium text-ink">
        Frequently asked questions
      </h3>
      <div class="border-t border-edge-muted">
        <For each={questions()}>
          {(question) => (
            <details class="group border-b border-edge-muted">
              <summary class="flex list-none items-start justify-between gap-5 rounded-sm py-5 text-sm font-medium leading-6 text-ink-muted hover:text-ink focus-visible:outline-1 focus-visible:outline-offset-4 focus-visible:outline-ink [&::-webkit-details-marker]:hidden">
                {question.title}
                <CaretDownIcon
                  class="mt-1 size-4 shrink-0 text-ink-extra-muted transition-transform group-open:rotate-180 motion-reduce:transition-none"
                  aria-hidden="true"
                />
              </summary>
              <p class="pb-6 pr-6 font-normal">{question.answer}</p>
            </details>
          )}
        </For>
      </div>
      <p class="mt-8 text-xs leading-6 text-ink-extra-muted">
        More detail in our{' '}
        <EvidenceLink href={brand().links.privacy}>Privacy Policy</EvidenceLink>
        .
      </p>
      <Show when={props.legal}>
        <p class="mt-3 text-xs leading-6 text-ink-extra-muted">{props.legal}</p>
      </Show>
      <button
        type="button"
        class="mt-10 inline-flex items-center gap-2 rounded-sm py-2 text-sm text-ink-muted hover:text-ink focus-visible:outline-1 focus-visible:outline-offset-4 focus-visible:outline-ink"
        onClick={(event) => {
          const scroller = event.currentTarget.closest(
            '[data-onboarding-scroll]'
          );
          scroller
            ?.querySelector<HTMLElement>('h1')
            ?.focus({ preventScroll: true });
          scroller?.scrollTo({
            top: 0,
            behavior: window.matchMedia('(prefers-reduced-motion: reduce)')
              .matches
              ? 'instant'
              : 'smooth',
          });
        }}
      >
        Back to setup <ArrowUpIcon class="size-4" aria-hidden="true" />
      </button>
    </section>
  );
}
