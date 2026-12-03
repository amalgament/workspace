/**
 * App-facing entry for the `app` block. It reads the block id once and hands
 * it, with the production bridge and how to ask AI for a change, to the
 * app view (FE-34).
 */
import { openChatWithInput } from '@app/features/chat/ChatWithAgentButton';
import { t } from '@app/lib/i18n';
import { SplitHeaderLeft } from '@components/app/split-layout/components/SplitHeader';
import { BlockItemSplitLabel } from '@components/app/split-layout/components/SplitLabel';
import { useBlockId } from '@core/block';
import { chatAttachmentMentionToMarkdown } from '@core/component/AI/util/chatAttachmentMention';
import { fireAndForget } from '@core/util/fireAndForget';
import { useAppQuery } from '@queries/storage/apps';
import { createHostPrompts } from './core/host-prompts';
import type { AppManifest } from './core/manifest';
import { productionHandlers } from './queries/bridge-handlers';
import { AppView } from './views/app-view';

export default function AppBlock() {
  const appId = useBlockId();
  const query = useAppQuery(() => appId);
  const name = () =>
    (query.isSuccess ? query.data.name : undefined) ?? t('apps.untitled');
  // Saves and prints the app asks for wait here for the person's answer.
  const prompts = createHostPrompts();
  const imageHosts = () =>
    (query.isSuccess
      ? (query.data.manifest as AppManifest | undefined)?.imageHosts
      : undefined) ?? [];
  const askAi = (app: { id: string; name: string }) => {
    const mention = chatAttachmentMentionToMarkdown({
      documentId: app.id,
      documentName: app.name,
      blockName: 'app',
    });
    fireAndForget(
      openChatWithInput(`${mention} ${t('apps.askAiPrompt')}`, {
        instructions: t('apps.askAiInstructions', {
          id: app.id,
          name: app.name,
        }),
      }),
      'app-ask-ai'
    );
  };
  return (
    <>
      <SplitHeaderLeft>
        <BlockItemSplitLabel name={name} />
      </SplitHeaderLeft>
      <AppView
        appId={appId}
        handlers={productionHandlers(appId, { prompts, imageHosts })}
        prompts={prompts}
        onAskAi={askAi}
      />
    </>
  );
}
