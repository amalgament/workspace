import {
  type ChannelTabId,
  DEFAULT_CHANNEL_TAB,
} from '@channel/Channel/channel-tabs';

export function getCallJoinTab(): ChannelTabId {
  return 'call';
}

export function getCallLeaveTab(): ChannelTabId {
  return DEFAULT_CHANNEL_TAB;
}
