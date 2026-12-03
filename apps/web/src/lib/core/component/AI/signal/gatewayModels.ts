/**
 * The gateway models chat may offer, read once from the backend
 * (`GET /chat/models`). While the backend's gateway route is on, chat pickers
 * list these instead of the app's own models; while it is off the list is
 * empty and the pickers are unchanged. A failed read is treated as off.
 */
import {
  type ChatModelsResponse,
  chatModelsClient,
  type GatewayChatModel,
} from '@service-cognition/chat-models';
import { createResource, createRoot } from 'solid-js';
import type { TModel } from '../constant/model';

export type { GatewayChatModel };

let read: (() => GatewayChatModel[] | undefined) | undefined;

/** The gateway models chat may offer, in picker order; empty when off. */
export function gatewayChatModels(): readonly GatewayChatModel[] {
  if (!read) {
    read = createRoot(() => {
      const [models] = createResource(async () => {
        const result = await chatModelsClient.list();
        return result.isOk() ? modelsOf(result.value) : [];
      });
      return () => models();
    });
  }
  return read() ?? [];
}

/** The well-formed entries of a `/chat/models` response. */
export function modelsOf(response: ChatModelsResponse): GatewayChatModel[] {
  return (response.models ?? []).filter(
    (model) =>
      typeof model.id === 'string' &&
      model.id.startsWith('vercel/') &&
      typeof model.name === 'string' &&
      typeof model.vendor === 'string'
  );
}

/** A chat picker option for a gateway model. */
export type GatewayModelOption = {
  id: TModel;
  label: string;
  group: string;
  available: boolean;
};

/**
 * Picker options for the gateway models, under their vendor headings, in
 * the backend's order. `available` is whether the user may pick any model.
 */
export function gatewayModelOptions(
  models: readonly GatewayChatModel[],
  available: boolean
): GatewayModelOption[] {
  return models.map((model) => ({
    id: model.id,
    label: model.name,
    group: model.vendor,
    available,
  }));
}

/**
 * The model chat starts on while the gateway is on: its Claude Haiku 4.5
 * (the standard model) when offered, else the first offered model.
 */
export function gatewayDefaultModel(
  models: readonly GatewayChatModel[]
): TModel | undefined {
  return (
    models.find((model) => model.id === 'vercel/anthropic/claude-haiku-4.5')
      ?.id ?? models[0]?.id
  );
}
