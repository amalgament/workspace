import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';
import { CustomConnectionsSettingsSection } from './custom-connections-settings-section';

afterEach(() => {
  cleanup();
});

it('turns off members adding custom connections', () => {
  const onChange = vi.fn();
  render(() => (
    <CustomConnectionsSettingsSection
      membersMayCreate={true}
      pending={false}
      onChange={onChange}
    />
  ));
  expect(screen.getByText('Members can add custom connections')).toBeTruthy();
  const toggle = screen.getByRole('switch');
  expect((toggle as HTMLInputElement).checked).toBe(true);
  fireEvent.click(toggle);
  expect(onChange).toHaveBeenCalledWith(false);
});

it('turns it back on, and waits while a change is saving', () => {
  const onChange = vi.fn();
  render(() => (
    <CustomConnectionsSettingsSection
      membersMayCreate={false}
      pending={true}
      onChange={onChange}
    />
  ));
  const toggle = screen.getByRole('switch') as HTMLInputElement;
  expect(toggle.checked).toBe(false);
  expect(toggle.disabled).toBe(true);
});

it('asks to turn it on when it is off', () => {
  const onChange = vi.fn();
  render(() => (
    <CustomConnectionsSettingsSection
      membersMayCreate={false}
      pending={false}
      onChange={onChange}
    />
  ));
  fireEvent.click(screen.getByRole('switch'));
  expect(onChange).toHaveBeenCalledWith(true);
});
