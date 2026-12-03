export function markdownToLoroSnapshot(
  markdown: string
): Promise<Uint8Array | undefined>;

export function markdownReplacementUpdate(
  base: Uint8Array,
  markdown: string
): Promise<Uint8Array>;
