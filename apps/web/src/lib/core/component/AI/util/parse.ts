import {
  DEFAULT_MODEL,
  isGatewayModel,
  Model,
  type TModel,
} from '../constant/model';

export const parseModel = (
  value: string | null | undefined
): TModel | undefined => {
  if (!value) return undefined;
  const values = Object.values(Model) as string[];
  if (values.includes(value)) return value as TModel;
  // A gateway id stays; the picker replaces it if the gateway stops offering it.
  if (isGatewayModel(value)) return value;
  return undefined;
};

/** The selected model for a saved chat: draft, supported server model, default. */
export function resolveChatInputModel(
  serverModel: string | null | undefined,
  draftModel?: TModel
): TModel {
  return draftModel ?? parseModel(serverModel) ?? DEFAULT_MODEL;
}
