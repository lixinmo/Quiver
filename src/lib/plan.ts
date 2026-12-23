import type { Provider } from "../types";

export type PlanCategory = "paid" | "free" | "unknown";
export type PlanFilter = "all" | PlanCategory;

export function getPlanCategory(
  provider: Provider,
  planType: string | null,
): PlanCategory {
  if (!planType) return "unknown";
  const normalized = planType.trim().toLowerCase();
  if (!normalized || normalized === "google oauth") return "unknown";

  if (provider === "agy") {
    return normalized === "free-tier" ? "free" : "paid";
  }

  return normalized === "free" ? "free" : "paid";
}
