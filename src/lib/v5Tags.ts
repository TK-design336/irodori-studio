/** Scoped delivery tags supported by Irodori-TTS v5. */
export const V5_SCOPED_TAGS = [
  { name: "whisper", label: "whisper" },
  { name: "emphasis", label: "emphasis" },
  { name: "soft", label: "soft" },
  { name: "fast", label: "fast" },
  { name: "slow", label: "slow" },
  { name: "stress", label: "stress" },
  { name: "forceful", label: "forceful" },
] as const;

export type V5ScopedTagName = (typeof V5_SCOPED_TAGS)[number]["name"];

/** Frequent free-form tag suggestions (English wording matches upstream docs). */
export const V5_FREEFORM_TAG_SUGGESTIONS = [
  "soft breathy giggle",
  "gentle, breathy",
  "calm, matter-of-fact",
  "playful, teasing",
  "alarmed, urgent shouting",
  "breathy sigh",
  "quick gasp",
  "drawn-out, realizing",
  "shy, hesitant",
] as const;

export function wrapWithScopedTag(
  text: string,
  tag: V5ScopedTagName,
  selectionStart: number,
  selectionEnd: number,
): { next: string; caret: number } {
  const open = `<${tag}>`;
  const close = `</${tag}>`;
  const start = Math.max(0, Math.min(selectionStart, text.length));
  const end = Math.max(start, Math.min(selectionEnd, text.length));
  const selected = text.slice(start, end);
  const next = text.slice(0, start) + open + selected + close + text.slice(end);
  const caret = selected
    ? start + open.length + selected.length + close.length
    : start + open.length;
  return { next, caret };
}

export function insertFreeformTag(
  text: string,
  body: string,
  selectionStart: number,
  selectionEnd: number,
): { next: string; caret: number } {
  const inner = body.trim() || "…";
  const tag = `[${inner}]`;
  const start = Math.max(0, Math.min(selectionStart, text.length));
  const end = Math.max(start, Math.min(selectionEnd, text.length));
  const next = text.slice(0, start) + tag + text.slice(end);
  const caret = start + tag.length;
  return { next, caret };
}
