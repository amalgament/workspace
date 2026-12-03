import { t } from '@app/lib/i18n';
import { ComposerSettingMenu } from '@core/component/AI/component/input/ComposerSettingMenu';
import { toast } from '@core/component/Toast/Toast';
import { fireAndForget } from '@core/util/fireAndForget';
import ShieldCheck from '@icon/system/regular/shield-check.svg';
import {
  useAskFirstQuery,
  useSetAskFirstMutation,
} from '@queries/agents/ask-first';

const ASK = 'ask';
const DONT_ASK = 'dont-ask';

/**
 * Ask first beside the composer's model and effort: whether the AI asks before
 * it creates, changes or sends anything in this person's own messages. The
 * same choice as Settings. Reads never ask; deletes always do.
 */
export function AskFirstSelector(props: {
  /** The saved choice; `undefined` while it loads. */
  value: boolean | undefined;
  disabled?: boolean;
  onChange: (askFirst: boolean) => void;
  onCloseAutoFocus?: (event: Event) => void;
}) {
  const choices = () => [
    {
      value: ASK,
      name: t('agentAskFirst.askFirst'),
      description: t('agentAskFirst.askFirstDescription'),
    },
    {
      value: DONT_ASK,
      name: t('agentAskFirst.dontAsk'),
      description: t('agentAskFirst.dontAskDescription'),
    },
  ];
  // Until the choice loads, show the default: asking.
  const value = () => (props.value === false ? DONT_ASK : ASK);
  const current = () =>
    choices().find((choice) => choice.value === value()) ?? choices()[0];
  return (
    <ComposerSettingMenu
      title={t('agentAskFirst.title')}
      triggerLabel={t('agentAskFirst.menuValue', { value: current().name })}
      icon={<ShieldCheck class="size-4" />}
      choices={choices()}
      value={value()}
      disabled={props.disabled || props.value === undefined}
      onSelect={(choice) => {
        const askFirst = choice.value === ASK;
        if (askFirst !== props.value) props.onChange(askFirst);
      }}
      onCloseAutoFocus={props.onCloseAutoFocus}
    />
  );
}

/** {@link AskFirstSelector} over the person's saved choice. */
export function AskFirstControl(props: {
  disabled?: boolean;
  onCloseAutoFocus?: (event: Event) => void;
}) {
  const askFirst = useAskFirstQuery();
  const setAskFirst = useSetAskFirstMutation();
  const save = async (value: boolean) => {
    try {
      await setAskFirst.mutateAsync(value);
    } catch {
      toast.failure(t('agentAskFirst.saveFailed'));
    }
  };
  return (
    <AskFirstSelector
      value={askFirst.isSuccess ? askFirst.data.askFirst : undefined}
      disabled={props.disabled}
      onChange={(value) => fireAndForget(save(value), 'ask-first')}
      onCloseAutoFocus={props.onCloseAutoFocus}
    />
  );
}
