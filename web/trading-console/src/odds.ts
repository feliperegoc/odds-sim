/** Formats decimal odds for display. The real console arrives in phase 9. */
export function formatOdds(odds: number): string {
  if (!Number.isFinite(odds) || odds < 1) {
    throw new RangeError(`invalid odds: ${odds}`);
  }
  return odds.toFixed(2);
}
