import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { readLimit, WorkerSendLimit } from './worker-send-limit';

afterEach(cleanup);

const LIMIT = { limit: 100, default: 100, ceiling: 500 };

function renderCard(
  props: Partial<{ busy: boolean; failed: boolean; saved: boolean }> = {}
) {
  const onSave = vi.fn();
  render(() => (
    <WorkerSendLimit
      sendLimit={LIMIT}
      busy={props.busy ?? false}
      failed={props.failed ?? false}
      saved={props.saved ?? false}
      onSave={onSave}
    />
  ));
  const input = screen.getByRole('spinbutton') as HTMLInputElement;
  const save = screen.getByRole('button') as HTMLButtonElement;
  return { onSave, input, save };
}

describe('readLimit', () => {
  it('takes whole numbers from 1 to the ceiling only', () => {
    expect(readLimit('250', 500)).toBe(250);
    expect(readLimit(' 1 ', 500)).toBe(1);
    expect(readLimit('500', 500)).toBe(500);
    for (const text of ['0', '501', '2.5', '-3', '', 'ten']) {
      expect(readLimit(text, 500)).toBeNull();
    }
  });
});

describe('WorkerSendLimit', () => {
  it('saves a changed limit and not an unchanged one', () => {
    const { onSave, input, save } = renderCard();
    expect(input.value).toBe('100');
    expect(save.disabled).toBe(true);
    fireEvent.input(input, { target: { value: '250' } });
    expect(save.disabled).toBe(false);
    fireEvent.click(save);
    expect(onSave).toHaveBeenCalledWith(250);
  });

  it('refuses a limit past the ceiling', () => {
    const { onSave, input, save } = renderCard();
    fireEvent.input(input, { target: { value: '900' } });
    expect(save.disabled).toBe(true);
    expect(screen.getByText(/from 1 to 500/)).toBeTruthy();
    fireEvent.submit(input.form as HTMLFormElement);
    expect(onSave).not.toHaveBeenCalled();
  });

  it('says when a save failed', () => {
    renderCard({ failed: true });
    expect(screen.getByText(/could not be saved/)).toBeTruthy();
  });
});
