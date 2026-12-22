/** Makes invisible characters visible, so that text the agent wrote cannot hide or reorder what the user is about to allow. */
export function visibleText(text: string): string {
  return text.replace(
    /[\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g,
    (c) => `\\u{${c.charCodeAt(0).toString(16)}}`,
  );
}
