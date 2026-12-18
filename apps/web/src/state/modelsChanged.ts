/**
 * The chat keeps the provider's model list for the whole session. Settings announce a change
 * (a new provider, a removed one, or detecting again) so the list follows without a reload.
 */
export const MODELS_CHANGED_EVENT = "uggla:models-changed";

export function announceModelsChanged(): void {
  window.dispatchEvent(new Event(MODELS_CHANGED_EVENT));
}
