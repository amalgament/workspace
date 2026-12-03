/**
 * Client for `GET /chat/models` on the document cognition service: the
 * gateway models chat may offer, in picker order. Empty while the backend's
 * gateway route is off. Hand-written mirror of the harness's
 * `cognition::api::chat_models`; replace with the generated schema on the
 * next client regeneration.
 */
import type { GatewayModelId } from '@core/component/AI/constant/model';
import { SERVER_HOSTS } from '@core/constant/servers';
import { fetchWithToken } from '@core/util/fetchWithToken';

/** One gateway model chat may offer. */
export type GatewayChatModel = {
  /** The id to send as the chat message's model. */
  id: GatewayModelId;
  /** The model's name. */
  name: string;
  /** The vendor heading it is listed under. */
  vendor: string;
};

export type ChatModelsResponse = { models: GatewayChatModel[] };

const dcsHost: string = SERVER_HOSTS['cognition-service'];

export const chatModelsClient = {
  /** The gateway models chat may offer; empty while the gateway is off. */
  async list() {
    return await fetchWithToken<ChatModelsResponse>(`${dcsHost}/chat/models`, {
      method: 'GET',
    });
  },
};
