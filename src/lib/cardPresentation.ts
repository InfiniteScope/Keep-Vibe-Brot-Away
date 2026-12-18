import type { Card, InsightType, RiskLevel } from "./types";

const badge = (label: string, className: Card["type"]) => ({ label, className });
type Badge = ReturnType<typeof badge>;

const kinds = {
  review: badge("审查", "review"), tips: badge("知识", "tips"), awareness: badge("项目提问", "awareness"),
} satisfies Record<Card["type"], Badge>;

const insights = {
  risk: badge("风险", "review"), decision: badge("待确认", "awareness"), "test-gap": badge("测试缺口", "review"),
  explain: badge("本轮变更", "tips"), question: badge("问题", "awareness"),
} satisfies Record<InsightType, Badge>;

const severity: Record<RiskLevel, string> = { info: "信息", P2: "注意", P1: "重要", P0: "紧急" };
const owns = (table: object, key: string) => Object.prototype.hasOwnProperty.call(table, key);

export function cardKindPresentation({ review, insight, type }: Card): Badge {
  if (review) return badge("项目变化", "tips");
  const pick = (map: Record<string, Badge>, id: string) => owns(map, id) ? map[id] : kinds.tips;
  return insight ? pick(insights, insight.type) : pick(kinds, type);
}

export function cardRiskLevel(card: Card): RiskLevel {
  const level = card.insight?.riskLevel ?? card.severity;
  return owns(severity, level) ? level : "info";
}
export const cardSeverityLabel = (card: Card) => severity[cardRiskLevel(card)];
export const cardSeverityClass = (card: Card) => `sev-${cardRiskLevel(card).toLowerCase()}` as `sev-${Lowercase<RiskLevel>}`;
export const cardDisplayText = (card: Card) => card.insight?.conclusion ?? card.text;
export const cardShowsReferenceFiles = (card: Card) =>
  card.refFiles.length > 0 && !card.insight?.evidence.some(e => e.kind === "file");
