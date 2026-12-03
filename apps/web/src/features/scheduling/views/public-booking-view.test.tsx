import { cleanup, render, screen } from '@solidjs/testing-library';
import { afterEach, expect, it } from 'vitest';
import type { PublicProfile } from '../core/types';
import type { BookingSource } from '../primitives/booking-flow';
import { PublicBookingView } from './public-booking-view';

const profile: PublicProfile = {
  id: 'team',
  name: 'Amalgament',
  description: 'Meet the team.',
  eventTypes: [],
};

function renderPage(embedded?: boolean) {
  render(() => (
    <PublicBookingView
      profile={profile}
      source={{} as BookingSource}
      onEvent={() => {}}
      onReceipt={() => {}}
      embedded={embedded}
    />
  ));
}

afterEach(cleanup);

it('carries the Amalgament name when it is the whole page', () => {
  renderPage();

  expect(
    screen.getByRole('link', { name: /Amalgament\s*Scheduling/ })
  ).toBeTruthy();
  expect(screen.getByText('Scheduling by Amalgament')).toBeTruthy();
});

it('leaves the Amalgament name to the page that embeds it', () => {
  renderPage(true);

  expect(screen.getByRole('heading', { name: 'Amalgament' })).toBeTruthy();
  expect(screen.queryByRole('link')).toBeNull();
  expect(screen.queryByText('Scheduling by Amalgament')).toBeNull();
});
