/** Device names on the session bars: they already said yes, so a hint is
 *  enough. At most 5 characters, the full name goes in the tooltip. */
export function barName(name: string) {
  const chars = [...name.trim()];
  return chars.length > 5 ? `${chars.slice(0, 5).join("").trimEnd()}…` : chars.join("");
}
