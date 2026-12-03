import { fireAndForget } from '@core/util/fireAndForget';
import { useItemRawName } from '@queries/preview/preview';
import type { ToolApprovalAnswerDto } from '@service-agent-harness/generated/schemas';
import { createMemo, mapArray } from 'solid-js';
import { useOptionalAgentSession } from '../context/AgentSessionContext';
import type { HeldToolApproval } from '../primitives/create-tool-approval-controller';
import {
  deleteAction,
  deleteNameLines,
  deleteNotice,
  deleteSubject,
} from '../state/delete-approval';
import { sendsOutward } from '../state/outward-approval';
import { describeToolArguments } from '../state/tool-approval-details';
import {
  describeStandingApproval,
  describeToolCall,
  possessive,
} from '../state/tool-approval-wording';
import { ToolApprovalCard } from '../ui/ToolApprovalCard';

/** A held tool call above the composer, said as what the agent wants to do. */
export function ToolApprovalRequest(props: { request: HeldToolApproval }) {
  const session = useOptionalAgentSession();
  const name = (userId: string | null | undefined) =>
    userId ? (session?.displayName(userId) ?? userId) : undefined;
  const approvals = () => session?.toolApprovals;
  const owner = () => name(session?.session()?.ownerId) ?? 'the session owner';
  const server = () => ({
    slug: props.request.serverSlug,
    name: props.request.serverName,
  });
  const whose = () =>
    approvals()?.canApprove(props.request) ? 'your' : possessive(owner());
  // The held call's arguments travel on its transcript part, not on the
  // pending interaction; read them there so the card says what it approves.
  const heldArguments = createMemo((): unknown => {
    const part = session
      ?.messages()
      .filter(
        (message) =>
          message.author.kind === 'agent' && message.turn === props.request.turn
      )
      .flatMap((message) => message.parts)
      .find(
        (candidate) =>
          candidate.kind === 'tool_approval' &&
          candidate.approvalId === props.request.approvalId
      );
    return part?.kind === 'tool_approval' ? part.arguments : undefined;
  });
  // A delete says what it deletes, by name, and whether it can be undone.
  const deleting = createMemo(() =>
    props.request.serverSlug === 'macro'
      ? deleteSubject(props.request.toolName, heldArguments())
      : undefined
  );
  const deletedNames = createMemo(
    mapArray(
      () => {
        const subject = deleting();
        return subject?.itemType ? subject.ids : [];
      },
      (id) => useItemRawName(() => ({ id, type: deleting()?.itemType }))
    )
  );
  const names = () => deletedNames().map((name) => name());
  const action = () => {
    const subject = deleting();
    return subject
      ? deleteAction(subject, names())
      : describeToolCall(server(), props.request.toolName, whose());
  };
  const details = () => {
    const args = heldArguments();
    const subject = deleting();
    if (!subject) {
      return describeToolArguments(server(), props.request.toolName, args);
    }
    // The ids are said by name above; the rest of the call still shows.
    const rest =
      typeof args === 'object' && args !== null && !Array.isArray(args)
        ? Object.fromEntries(
            Object.entries(args).filter(
              ([key]) => !subject.idKeys.includes(key)
            )
          )
        : undefined;
    return [
      ...deleteNameLines(subject, names()),
      ...describeToolArguments(server(), props.request.toolName, rest),
    ];
  };
  const notice = () => {
    const subject = deleting();
    return subject ? deleteNotice(subject) : undefined;
  };
  // Only a person can be remembered, not a bot acting on nobody's behalf.
  // A delete or a call that leaves the workspace is never remembered (the
  // server asks for each one), so its card offers no "Always allow".
  const standing = () =>
    props.request.requestedBy &&
    !(
      props.request.serverSlug === 'macro' && isDelete(props.request.toolName)
    ) &&
    !sendsOutward(props.request.serverSlug, props.request.toolName)
      ? describeStandingApproval(server(), props.request.toolName, whose())
      : undefined;
  const answer = (value: ToolApprovalAnswerDto) =>
    fireAndForget(
      approvals()?.answer(props.request.approvalId, value),
      'agent-interactions'
    );
  return (
    <ToolApprovalCard
      action={action()}
      details={details()}
      notice={notice()}
      standing={standing()}
      requester={name(props.request.requestedBy)}
      ownTurn={
        !!props.request.requestedBy &&
        props.request.requestedBy === session?.session()?.ownerId
      }
      owner={owner()}
      canApprove={approvals()?.canApprove(props.request) === true}
      canCancel={approvals()?.canCancel() === true}
      disabled={approvals()?.answering(props.request.approvalId)}
      onApprove={() => answer('approve')}
      onApproveAlways={() => answer('approve_and_remember')}
      onDeny={() => answer('deny')}
      onCancel={() => answer('cancel')}
    />
  );
}

/**
 * Macro tools that always ask, by name, mirroring `deletes` in
 * `crates/agent_egress/src/domain/approval/deletes.rs`. A deleting
 * `QueryDatabase` still shows "Always allow"; the server approves it once.
 */
function isDelete(toolName: string): boolean {
  return (
    toolName.startsWith('Delete') ||
    toolName.startsWith('Remove') ||
    ['MoveToTrash', 'DropDraft', 'DisconnectConnection'].includes(toolName)
  );
}
