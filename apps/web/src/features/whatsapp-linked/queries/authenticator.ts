/** A deep link that opens this pairing in Macro desktop, by id only. */
export function desktopPairingUrl(pairingId: string): string {
  return `macro:///external?whatsappPairing=${encodeURIComponent(pairingId)}`;
}
