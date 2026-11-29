export type PriorityTier = 1 | 2 | 3;

export const TIER_LABELS: Record<PriorityTier, string> = {
  1: "High",
  2: "Medium",
  3: "Low",
};

export const TIER_COLORS: Record<PriorityTier, string> = {
  1: "#E15A5F", // red   high
  2: "#5C86D6", // blue  medium
  3: "#4E9E74", // green low
};

export const TIER_VALUES: PriorityTier[] = [1, 2, 3];

/**
 * The next tier when the already-selected priority is pressed again.
 * High walks down to Low, Low to Medium, Medium back to High, so repeated
 * presses on the same pill cycle through all three instead of doing nothing.
 */
export function cyclePriority(tier: PriorityTier): PriorityTier {
  if (tier === 1) return 3;
  if (tier === 3) return 2;
  return 1;
}

export function normalizePriority(p?: number | null): PriorityTier {
  if (!p) return 2;
  if (p <= 1) return 1;
  if (p === 2) return 2;
  return 3;
}
