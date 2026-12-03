/**
 * Entry for the `worker` block: an app that runs on its own. It reads the
 * block id once and hands it, with how to ask AI for a change or a fix, to
 * the worker view. People see it as an app, never as a "worker".
 */
import { openChatWithInput } from '@app/features/chat/ChatWithAgentButton';
import { t } from '@app/lib/i18n';
import { SplitHeaderLeft } from '@components/app/split-layout/components/SplitHeader';
import { BlockItemSplitLabel } from '@components/app/split-layout/components/SplitLabel';
import { useBlockId } from '@core/block';
import { chatAttachmentMentionToMarkdown } from '@core/component/AI/util/chatAttachmentMention';
import { fireAndForget } from '@core/util/fireAndForget';
import { useWorkerQuery } from '@queries/workers/workers';
import type { WorkerRun } from '@service-agent-harness/workers';
import { useSearchParams } from '@solidjs/router';
import { WorkerView } from './views/worker-view';

export default function WorkerBlock() {
  const workerId = useBlockId();
  // A run's link (`?worker_version=N`) opens that version's code.
  const [searchParams] = useSearchParams();
  const focusedVersion = (() => {
    const raw = searchParams.worker_version;
    const parsed = Number(Array.isArray(raw) ? raw[0] : raw);
    return Number.isInteger(parsed) && parsed > 0 ? parsed : undefined;
  })();
  const query = useWorkerQuery(() => workerId);
  const name = () =>
    (query.isSuccess ? query.data.name : undefined) ?? t('workers.untitled');
  const mention = (worker: { id: string; name: string }) =>
    chatAttachmentMentionToMarkdown({
      documentId: worker.id,
      documentName: worker.name,
      blockName: 'worker',
    });
  const askAi = (worker: { id: string; name: string }) => {
    fireAndForget(
      openChatWithInput(`${mention(worker)} ${t('workers.askAiPrompt')}`, {
        instructions: t('workers.askAiInstructions', {
          id: worker.id,
          name: worker.name,
        }),
      }),
      'worker-ask-ai'
    );
  };
  const askAiFix = (worker: { id: string; name: string }, run: WorkerRun) => {
    fireAndForget(
      openChatWithInput(`${mention(worker)} ${t('workers.askAiFixPrompt')}`, {
        instructions: t('workers.askAiFixInstructions', {
          id: worker.id,
          name: worker.name,
          runId: run.id,
        }),
      }),
      'worker-ask-ai-fix'
    );
  };
  return (
    <>
      <SplitHeaderLeft>
        <BlockItemSplitLabel name={name} />
      </SplitHeaderLeft>
      <WorkerView
        workerId={workerId}
        focusedVersion={focusedVersion}
        onAskAi={askAi}
        onAskAiFix={askAiFix}
      />
    </>
  );
}
